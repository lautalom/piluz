//! Per-process presence records for `piluz --mcp` sessions (ADR 0013).
//!
//! Each `piluz --mcp` process holds an exclusive OS file lock on `<session_id>.lock` under
//! `<data_dir>/mcp-clients/` and writes `<session_id>.json` atomically beside it. The running
//! desktop app reads the `.json` records and uses `File::try_lock()` on `.lock` to distinguish
//! live sessions from records left behind by a crashed process, without unsafe code.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::{StoreError, private};

const MCP_CLIENTS_DIR: &str = "mcp-clients";
const RECORD_EXT: &str = "json";
const LOCK_EXT: &str = "lock";
const MAX_FIELD_CHARS: usize = 80;
/// An orphan `.lock` without a `.json` is only removed once older than this, so a process
/// between acquiring `.lock` and writing `.json` is never disturbed.
const ORPHAN_LOCK_GRACE: Duration = Duration::from_secs(5);

/// Presence metadata written by one `piluz --mcp` process.
///
/// Never stores message text, Conversation names, or account credentials.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpClientRecord {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol_version: Option<String>,
    pub connected_at_unix_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tool_at_unix_ms: Option<i64>,
    #[serde(default)]
    pub pid: u32,
}

impl McpClientRecord {
    /// Human-readable client label preferring `client_title`, then `client_name`.
    pub fn display_name(&self) -> Option<&str> {
        self.client_title
            .as_deref()
            .filter(|s| !s.is_empty())
            .or(self.client_name.as_deref().filter(|s| !s.is_empty()))
    }
}

/// Sanitizes an external client metadata field: strips control characters, collapses whitespace,
/// and caps length at [`MAX_FIELD_CHARS`].
pub fn sanitize_mcp_field(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if cleaned.is_empty() {
        return None;
    }
    let truncated: String = cleaned.chars().take(MAX_FIELD_CHARS).collect();
    Some(truncated)
}

/// Holds the active presence lock and JSON file for one `piluz --mcp` process.
///
/// Dropping the guard removes both files and releases the OS lock.
pub struct McpPresenceGuard {
    record_path: PathBuf,
    lock_path: PathBuf,
    lock_file: Option<File>,
    record: McpClientRecord,
}

impl McpPresenceGuard {
    /// Creates `<data_dir>/mcp-clients/` (owner-only), acquires an exclusive lock on a unique
    /// `<session_id>.lock`, and writes the initial `<session_id>.json` record.
    pub fn enter(data_dir: &Path, connected_at_unix_ms: i64) -> Result<Self, StoreError> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = data_dir.join(MCP_CLIENTS_DIR);
        private::create_dir_all(&dir)?;
        private::restrict_data_dir(data_dir);
        private::restrict(&dir);

        let pid = std::process::id();
        let (session_id, lock_path, lock_file) = loop {
            let seq = NEXT.fetch_add(1, Ordering::Relaxed);
            let id = format!("{:016x}-{pid}-{seq}", connected_at_unix_ms.max(0));
            let lock_path = dir.join(format!("{id}.{LOCK_EXT}"));
            match create_owner_only_lock(&lock_path) {
                Ok(file) => {
                    file.try_lock().map_err(|err| match err {
                        TryLockError::Error(io) => StoreError::Io(io),
                        TryLockError::WouldBlock => {
                            StoreError::Io(std::io::Error::from(ErrorKind::WouldBlock))
                        }
                    })?;
                    break (id, lock_path, file);
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        };

        let record_path = dir.join(format!("{session_id}.{RECORD_EXT}"));
        let record = McpClientRecord {
            session_id,
            client_name: None,
            client_title: None,
            client_version: None,
            protocol_version: None,
            connected_at_unix_ms,
            last_tool: None,
            last_tool_at_unix_ms: None,
            pid,
        };
        if let Err(err) = private::write_atomic(&record_path, &serde_json::to_vec(&record)?) {
            drop(lock_file);
            let _ = fs::remove_file(&lock_path);
            return Err(err.into());
        }
        Ok(Self {
            record_path,
            lock_path,
            lock_file: Some(lock_file),
            record,
        })
    }

    pub fn record(&self) -> &McpClientRecord {
        &self.record
    }

    /// Updates client metadata (from `initialize` `clientInfo` or stateless `_meta`) and persists
    /// the record if anything changed.
    pub fn set_client_info(
        &mut self,
        name: Option<&str>,
        title: Option<&str>,
        version: Option<&str>,
        protocol_version: Option<&str>,
    ) -> Result<(), StoreError> {
        let mut updated = self.record.clone();
        if let Some(name) = name.and_then(sanitize_mcp_field) {
            updated.client_name = Some(name);
        }
        if let Some(title) = title.and_then(sanitize_mcp_field) {
            updated.client_title = Some(title);
        }
        if let Some(version) = version.and_then(sanitize_mcp_field) {
            updated.client_version = Some(version);
        }
        if let Some(proto) = protocol_version.and_then(sanitize_mcp_field) {
            updated.protocol_version = Some(proto);
        }
        if updated != self.record {
            private::write_atomic(&self.record_path, &serde_json::to_vec(&updated)?)?;
            self.record = updated;
        }
        Ok(())
    }

    /// Records the latest MCP tool call and its timestamp.
    pub fn set_last_tool(&mut self, tool: &str, at_unix_ms: i64) -> Result<(), StoreError> {
        let Some(tool) = sanitize_mcp_field(tool) else {
            return Ok(());
        };
        let mut updated = self.record.clone();
        updated.last_tool = Some(tool);
        updated.last_tool_at_unix_ms = Some(at_unix_ms);
        private::write_atomic(&self.record_path, &serde_json::to_vec(&updated)?)?;
        self.record = updated;
        Ok(())
    }
}

impl Drop for McpPresenceGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.record_path);
        // Drop the handle before removing `.lock` so Windows does not reject deletion.
        drop(self.lock_file.take());
        let _ = fs::remove_file(&self.lock_path);
    }
}

fn create_owner_only_lock(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

/// Lists all currently live `piluz --mcp` sessions under `<data_dir>/mcp-clients/`, cleaning up
/// stale records left behind by crashed processes.
pub fn list_active_mcp_clients(data_dir: &Path) -> Result<Vec<McpClientRecord>, StoreError> {
    let dir = data_dir.join(MCP_CLIENTS_DIR);
    let entries = match fs::read_dir(&dir) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };

    let mut json_paths = Vec::new();
    let mut lock_paths = Vec::new();
    for entry in entries {
        let path = entry?.path();
        match path.extension().and_then(|e| e.to_str()) {
            Some(RECORD_EXT) => json_paths.push(path),
            Some(LOCK_EXT) => lock_paths.push(path),
            _ => {}
        }
    }

    let mut active = Vec::new();
    for json_path in json_paths {
        let lock_path = json_path.with_extension(LOCK_EXT);
        match lock_state(&lock_path) {
            LockState::Live => match fs::read(&json_path) {
                Ok(bytes) => match serde_json::from_slice::<McpClientRecord>(&bytes) {
                    Ok(record) => active.push(record),
                    Err(err) => {
                        tracing::debug!(error = %err, "ignoring unreadable MCP presence record");
                    }
                },
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(err) => {
                    tracing::debug!(error = %err, "could not read MCP presence record");
                }
            },
            LockState::Stale => {
                let _ = fs::remove_file(&json_path);
                let _ = fs::remove_file(&lock_path);
            }
            LockState::Unknown => {}
        }
    }

    for lock_path in lock_paths {
        let json_path = lock_path.with_extension(RECORD_EXT);
        if !json_path.exists()
            && is_older_than(&lock_path, ORPHAN_LOCK_GRACE)
            && matches!(lock_state(&lock_path), LockState::Stale)
        {
            let _ = fs::remove_file(&lock_path);
        }
    }

    active.sort_by(|a, b| {
        a.connected_at_unix_ms
            .cmp(&b.connected_at_unix_ms)
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    Ok(active)
}

enum LockState {
    Live,
    Stale,
    Unknown,
}

fn lock_state(lock_path: &Path) -> LockState {
    let file = match OpenOptions::new().read(true).write(true).open(lock_path) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return LockState::Stale,
        Err(_) => return LockState::Unknown,
    };
    match file.try_lock() {
        Err(TryLockError::WouldBlock) => LockState::Live,
        Ok(()) => {
            drop(file);
            LockState::Stale
        }
        Err(TryLockError::Error(_)) => LockState::Unknown,
    }
}

fn is_older_than(path: &Path, age: Duration) -> bool {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|mtime| SystemTime::now().duration_since(mtime).ok())
        .is_some_and(|elapsed| elapsed >= age)
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn presence_is_listed_while_alive_and_removed_on_drop() -> TestResult {
        let data = tempfile::tempdir()?;
        assert!(list_active_mcp_clients(data.path())?.is_empty());

        let mut guard = McpPresenceGuard::enter(data.path(), 1_700_000_000_000)?;
        guard.set_client_info(
            Some("claude-code"),
            Some("Claude Code"),
            Some("2.1.0"),
            Some("2025-11-25"),
        )?;
        guard.set_last_tool("find_conversations", 1_700_000_005_000)?;

        let active = list_active_mcp_clients(data.path())?;
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].display_name(), Some("Claude Code"));
        assert_eq!(active[0].client_name.as_deref(), Some("claude-code"));
        assert_eq!(active[0].client_version.as_deref(), Some("2.1.0"));
        assert_eq!(active[0].protocol_version.as_deref(), Some("2025-11-25"));
        assert_eq!(active[0].last_tool.as_deref(), Some("find_conversations"));
        assert_eq!(active[0].last_tool_at_unix_ms, Some(1_700_000_005_000));

        drop(guard);
        assert!(list_active_mcp_clients(data.path())?.is_empty());
        Ok(())
    }

    #[test]
    fn multiple_clients_are_sorted_by_connection_time() -> TestResult {
        let data = tempfile::tempdir()?;
        let mut second = McpPresenceGuard::enter(data.path(), 2000)?;
        second.set_client_info(Some("codex"), None, Some("0.5.0"), None)?;
        let mut first = McpPresenceGuard::enter(data.path(), 1000)?;
        first.set_client_info(Some("opencode"), Some("OpenCode"), Some("1.2.3"), None)?;

        let active = list_active_mcp_clients(data.path())?;
        let names: Vec<_> = active.iter().map(McpClientRecord::display_name).collect();
        assert_eq!(names, [Some("OpenCode"), Some("codex")]);
        Ok(())
    }

    #[test]
    fn stale_records_without_a_held_lock_are_detected_and_removed() -> TestResult {
        let data = tempfile::tempdir()?;
        let mut guard = McpPresenceGuard::enter(data.path(), 1000)?;
        guard.set_client_info(Some("crashed-agent"), None, Some("0.1"), None)?;
        // Simulate process crash: release lock handle without removing the `.json` and `.lock`.
        drop(guard.lock_file.take());
        assert!(guard.record_path.exists());
        assert!(guard.lock_path.exists());

        let active = list_active_mcp_clients(data.path())?;
        assert!(active.is_empty());
        assert!(!guard.record_path.exists());
        assert!(!guard.lock_path.exists());
        // Prevent Drop from complaining when already gone.
        let _ = guard;
        Ok(())
    }

    #[test]
    fn control_chars_and_oversized_fields_are_sanitized() {
        assert_eq!(sanitize_mcp_field("  \n\t  "), None);
        assert_eq!(
            sanitize_mcp_field("Claude\n\tCode\x07"),
            Some("Claude Code".to_owned())
        );
        let long = "a".repeat(200);
        assert_eq!(sanitize_mcp_field(&long).map(|s| s.len()), Some(80));
    }

    #[cfg(unix)]
    #[test]
    fn presence_dir_and_files_are_owner_only() -> TestResult {
        use std::os::unix::fs::PermissionsExt;
        let data = tempfile::tempdir()?;
        let guard = McpPresenceGuard::enter(data.path(), 1000)?;
        let mode = |path: &Path| fs::metadata(path).map(|m| m.permissions().mode() & 0o777);
        assert_eq!(mode(&data.path().join(MCP_CLIENTS_DIR))?, 0o700);
        assert_eq!(mode(&guard.record_path)?, 0o600);
        assert_eq!(mode(&guard.lock_path)?, 0o600);
        Ok(())
    }
}
