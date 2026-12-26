//! The app-wide unread badge through `rune_shell::taskbar`.
//!
//! At the pinned Rune revision `taskbar::set_badge` draws on the macOS Dock and the web app
//! badge, and reports `Unsupported` everywhere else, so [`RuneTrayController`] treats an
//! unsupported desktop as a no-op instead of an error.

use std::fmt;
use std::sync::{Arc, Mutex};

use rune_shell::taskbar::{self, AppBadge, AppBadgeError};

use crate::notify::APP_IDENTITY_ID;
use crate::{PlatformError, TrayController};

type SetBadgeFn = dyn FnMut(Option<AppBadge>) -> Result<(), AppBadgeError> + Send;

/// [`TrayController`] over Rune's app-wide badge.
pub struct RuneTrayController {
    set_badge: Box<SetBadgeFn>,
    last_count: Option<u32>,
    unsupported: bool,
}

impl RuneTrayController {
    /// The platform badge. Points Linux launcher updates at the `app.piluz.client.desktop`
    /// entry. On macOS, call [`TrayController::set_badge_count`] on the main thread after the
    /// application starts; earlier or off-thread calls are skipped and retried on the next
    /// change.
    pub fn system() -> Self {
        taskbar::set_linux_desktop_id(APP_IDENTITY_ID);
        Self::with_backend(Box::new(taskbar::set_badge))
    }

    fn with_backend(set_badge: Box<SetBadgeFn>) -> Self {
        Self {
            set_badge,
            last_count: None,
            unsupported: false,
        }
    }
}

impl fmt::Debug for RuneTrayController {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RuneTrayController")
            .field("last_count", &self.last_count)
            .field("unsupported", &self.unsupported)
            .finish_non_exhaustive()
    }
}

/// A fixed label for a badge error, safe to log.
fn badge_error_kind(err: AppBadgeError) -> &'static str {
    match err {
        AppBadgeError::Unsupported => "unsupported",
        AppBadgeError::NotMainThread => "not_main_thread",
        AppBadgeError::NoApplication => "no_application",
        _ => "other",
    }
}

impl TrayController for RuneTrayController {
    /// Shows `count` on the badge, or clears it at zero. Repeating the last applied count does
    /// nothing. Backend failures are logged by kind and never returned: a missing badge must not
    /// interrupt the caller.
    fn set_badge_count(&mut self, count: u32) -> Result<(), PlatformError> {
        if self.last_count == Some(count) {
            return Ok(());
        }
        if self.unsupported {
            self.last_count = Some(count);
            return Ok(());
        }
        let badge = (count > 0).then_some(AppBadge::Count(count));
        match (self.set_badge)(badge) {
            Ok(()) => self.last_count = Some(count),
            Err(err) => {
                tracing::debug!(kind = badge_error_kind(err), "app badge not applied");
                if err == AppBadgeError::Unsupported {
                    self.unsupported = true;
                    self.last_count = Some(count);
                }
            }
        }
        Ok(())
    }
}

/// [`TrayController`] that records each badge count change, for headless runs and tests.
/// Repeating the last count records nothing. Clones share the same record.
#[derive(Clone, Default)]
pub struct MemoryTrayController {
    changes: Arc<Mutex<Vec<u32>>>,
}

impl MemoryTrayController {
    pub fn new() -> Self {
        Self::default()
    }

    /// Every recorded count, oldest first.
    pub fn changes(&self) -> Vec<u32> {
        self.changes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The count currently shown, if any was set.
    pub fn current(&self) -> Option<u32> {
        self.changes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last()
            .copied()
    }
}

impl fmt::Debug for MemoryTrayController {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let len = self.changes.lock().map(|c| c.len()).unwrap_or(0);
        f.debug_struct("MemoryTrayController")
            .field("changes", &len)
            .finish()
    }
}

impl TrayController for MemoryTrayController {
    fn set_badge_count(&mut self, count: u32) -> Result<(), PlatformError> {
        let mut changes = self.changes.lock().map_err(|_| PlatformError::Poisoned)?;
        if changes.last() != Some(&count) {
            changes.push(count);
        }
        Ok(())
    }
}

/// The tray controller the app uses: the app-wide badge via Rune.
pub fn default_tray_controller() -> Box<dyn TrayController> {
    Box::new(RuneTrayController::system())
}

#[cfg(test)]
mod tests {
    use super::*;

    type Calls = Arc<Mutex<Vec<Option<AppBadge>>>>;

    fn recording(result: Result<(), AppBadgeError>) -> (RuneTrayController, Calls) {
        let calls: Calls = Arc::default();
        let sink = Arc::clone(&calls);
        let controller = RuneTrayController::with_backend(Box::new(move |badge| {
            sink.lock().unwrap_or_else(|e| e.into_inner()).push(badge);
            result
        }));
        (controller, calls)
    }

    fn calls_of(calls: &Calls) -> Vec<Option<AppBadge>> {
        calls.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    #[test]
    fn rune_tray_skips_repeated_counts() -> Result<(), PlatformError> {
        let (mut tray, calls) = recording(Ok(()));
        for count in [3, 3, 5, 5, 0, 0, 3] {
            tray.set_badge_count(count)?;
        }
        assert_eq!(
            calls_of(&calls),
            vec![
                Some(AppBadge::Count(3)),
                Some(AppBadge::Count(5)),
                None,
                Some(AppBadge::Count(3)),
            ]
        );
        Ok(())
    }

    #[test]
    fn rune_tray_clears_on_first_zero() -> Result<(), PlatformError> {
        let (mut tray, calls) = recording(Ok(()));
        tray.set_badge_count(0)?;
        assert_eq!(calls_of(&calls), vec![None]);
        Ok(())
    }

    #[test]
    fn rune_tray_stops_calling_an_unsupported_backend() -> Result<(), PlatformError> {
        let (mut tray, calls) = recording(Err(AppBadgeError::Unsupported));
        tray.set_badge_count(1)?;
        tray.set_badge_count(2)?;
        tray.set_badge_count(0)?;
        assert_eq!(calls_of(&calls), vec![Some(AppBadge::Count(1))]);
        Ok(())
    }

    /// A backend that returns `results` in order, then succeeds.
    fn scripted(results: Vec<Result<(), AppBadgeError>>) -> (RuneTrayController, Calls) {
        let calls: Calls = Arc::default();
        let sink = Arc::clone(&calls);
        let mut results = results.into_iter();
        let controller = RuneTrayController::with_backend(Box::new(move |badge| {
            sink.lock().unwrap_or_else(|e| e.into_inner()).push(badge);
            results.next().unwrap_or(Ok(()))
        }));
        (controller, calls)
    }

    #[test]
    fn rune_tray_retries_transient_failures() -> Result<(), PlatformError> {
        for err in [AppBadgeError::NotMainThread, AppBadgeError::NoApplication] {
            let (mut tray, calls) = recording(Err(err));
            tray.set_badge_count(4)?;
            tray.set_badge_count(4)?;
            assert_eq!(
                calls_of(&calls),
                vec![Some(AppBadge::Count(4)), Some(AppBadge::Count(4))],
                "{err:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn rune_tray_dedupes_after_a_transient_failure_recovers() -> Result<(), PlatformError> {
        let (mut tray, calls) = scripted(vec![
            Err(AppBadgeError::NoApplication),
            Err(AppBadgeError::NotMainThread),
        ]);
        for _ in 0..4 {
            tray.set_badge_count(6)?;
        }
        tray.set_badge_count(0)?;
        tray.set_badge_count(0)?;
        assert_eq!(
            calls_of(&calls),
            vec![
                Some(AppBadge::Count(6)),
                Some(AppBadge::Count(6)),
                Some(AppBadge::Count(6)),
                None,
            ]
        );
        Ok(())
    }

    #[test]
    fn rune_tray_system_is_safe_without_a_desktop() -> Result<(), PlatformError> {
        let mut tray = RuneTrayController::system();
        tray.set_badge_count(2)?;
        tray.set_badge_count(2)?;
        tray.set_badge_count(0)?;
        let mut boxed = default_tray_controller();
        boxed.set_badge_count(1)?;
        Ok(())
    }

    #[test]
    fn rune_tray_debug_shows_state_only() -> Result<(), PlatformError> {
        let (mut tray, _calls) = recording(Ok(()));
        tray.set_badge_count(7)?;
        assert_eq!(
            format!("{tray:?}"),
            "RuneTrayController { last_count: Some(7), unsupported: false, .. }"
        );
        Ok(())
    }

    #[test]
    fn memory_tray_records_each_change() -> Result<(), PlatformError> {
        let mut tray = MemoryTrayController::new();
        assert_eq!(tray.current(), None);
        for count in [1, 1, 4, 0, 0, 2] {
            tray.set_badge_count(count)?;
        }
        assert_eq!(tray.changes(), vec![1, 4, 0, 2]);
        assert_eq!(tray.current(), Some(2));
        Ok(())
    }

    #[test]
    fn memory_tray_clones_share_the_record() -> Result<(), PlatformError> {
        let tray = MemoryTrayController::new();
        let mut boxed: Box<dyn TrayController> = Box::new(tray.clone());
        boxed.set_badge_count(9)?;
        assert_eq!(tray.changes(), vec![9]);
        assert_eq!(format!("{tray:?}"), "MemoryTrayController { changes: 1 }");
        Ok(())
    }
}
