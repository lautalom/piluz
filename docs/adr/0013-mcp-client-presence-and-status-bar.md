# Track connected `piluz --mcp` sessions and show them in the status bar

Amends the calm-UI status bar rule in [ADR 0009](0009-unified-sidebar-and-calm-ui.md) and builds on [ADR 0011](0011-agent-drafts-over-mcp.md) and [ADR 0012](0012-agents-send-messages.md).

## Problem

Each AI agent spawns its own `piluz --mcp` stdio process, which interacts with the running Piluz desktop app only through files under `<data_dir>`. The app had no way to see which MCP clients were connected, when they started, or what tool they last ran, and users had no in-app way to check connection status or copy client setup commands.

## Decision

### Per-process presence files with held OS locks

Each `piluz --mcp` session opens `<data_dir>/mcp-clients/<session_id>.lock` (`0o700` directory, `0o600` files on Unix) and acquires an exclusive lock with `std::fs::File::try_lock()` (safe Rust, backed by `flock` on Unix and `LockFileEx` on Windows) before writing `<session_id>.json` atomically beside it.

- The `.json` record holds `session_id`, optional `client_name`, `client_title`, `client_version`, `protocol_version`, `connected_at_unix_ms`, optional `last_tool` (tool name only), `last_tool_at_unix_ms`, and `pid`. Message text, Conversation names, arguments, and credentials are never stored.
- Client metadata is captured from `initialize` (`params.clientInfo` and negotiated `protocolVersion`) and from stateless `2026-07-28` requests (`params._meta["io.modelcontextprotocol/clientInfo"]` or `params._meta.clientInfo`).
- On normal exit (`stdin` EOF), `McpPresenceGuard`'s `Drop` deletes `.json`, releases the lock handle, and deletes `.lock`.
- If a `piluz --mcp` process crashes or is killed, the OS releases the `.lock` handle. When `list_active_mcp_clients` scans `<data_dir>/mcp-clients/`, it checks each `.lock` with a shared non-blocking lock (`try_lock_shared()`, so concurrent readers do not mistake an unlocked stale session for a live one), skips pre-handshake records lacking `protocol_version` or client name/title, re-sanitizes text fields on read (dropping control, bidi, and zero-width characters), and deletes stale `.json`/`.lock` pairs plus abandoned `.tmp` files older than 60 seconds.
- Older Piluz releases ignore `<data_dir>/mcp-clients/`, so rollback is safe.

### Always-available quiet MCP indicator in the status bar

Once signed in (outside the login form), the bottom status bar remains mounted with a quiet MCP indicator even when the Zulip connection is healthy and no update waits. Connection trouble and update notices still appear only on exception.

- Hovering or moving keyboard focus (`focus_visible`) to `mcp-indicator` expands per-agent details (name, version, connected time, and last tool used), capped at five rows plus an overflow count so many sessions never spill off small windows.
- Clicking `mcp-indicator`, pressing `Enter` or `Space` on it, or pressing `Cmd/Ctrl+Shift+M` opens `ActiveOverlay::McpPanel` with all live connected agents in a scrollable list, copyable setup commands for every client documented in `README.md` (Claude Code, Codex, opencode, Antigravity, and general stdio) using the running binary path (`current_exe()`, or `$APPIMAGE` when running from its `$APPDIR`), and troubleshooting hints when nothing connects.
- Of three evaluated variants (`PillPopover`, `InlineBarModal`, `StripDrawer`), `PillPopover` is the default because it keeps the status bar 28 pt high without shifting the message pane on hover and anchors setup help beside the indicator without obscuring the conversation. `InlineBarModal` and `StripDrawer` are compiled only under `debug_assertions`, `test`, or `--features scenes` for visual comparison.

## Consequences

- `calm_ui_tests` and `tests` now assert the absence of `status-bar/connection` rather than `status-bar` when healthy or when the signed-out banner explains the error.
- Adding a new MCP tool requires allowing its name in `mcp.rs` if it should appear under last tool used.
