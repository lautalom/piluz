//! What [`Updater::stage_update`](crate::Updater::stage_update) reports, and how to stop it.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::PlatformError;

/// What a staging is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageStep {
    Downloading,
    /// Unpacking the archive, or applying a delta to the installed copy.
    Unpacking,
    /// Running the new version's `--version` check.
    Verifying,
}

/// How far a staging has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StageProgress {
    pub step: StageStep,
    /// Bytes this step has read.
    pub done: u64,
    /// Bytes this step will read, or `None` when that is not known.
    pub total: Option<u64>,
}

impl StageProgress {
    /// 0 to 100, or `None` without a `total`.
    pub fn percent(&self) -> Option<u8> {
        let total = self.total.filter(|total| *total > 0)?;
        let percent = u128::from(self.done.min(total)) * 100 / u128::from(total);
        u8::try_from(percent).ok()
    }
}

type OnCancel = Box<dyn Fn() + Send + Sync>;

/// Stops one [`Updater::stage_update`](crate::Updater::stage_update). Clones share state. Once
/// set it stays set, so every staging needs a new one.
#[derive(Clone, Default)]
pub struct StageCancel {
    cancelled: Arc<AtomicBool>,
    on_cancel: Arc<Mutex<Option<OnCancel>>>,
}

impl fmt::Debug for StageCancel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("StageCancel")
            .field(&self.is_cancelled())
            .finish()
    }
}

impl StageCancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Ok(on_cancel) = self.on_cancel.lock()
            && let Some(on_cancel) = on_cancel.as_ref()
        {
            on_cancel();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// [`PlatformError::UpdateCancelled`] once cancelled.
    pub fn check(&self) -> Result<(), PlatformError> {
        if self.is_cancelled() {
            Err(PlatformError::UpdateCancelled)
        } else {
            Ok(())
        }
    }

    /// Also calls `f` for a [`Self::cancel`] from now on. The caller checks for an earlier one.
    pub(super) fn on_cancel(&self, f: impl Fn() + Send + Sync + 'static) {
        if let Ok(mut on_cancel) = self.on_cancel.lock() {
            *on_cancel = Some(Box::new(f));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU32;

    use super::*;

    #[test]
    fn percent_needs_a_total_and_stays_in_range() {
        let percent = |done, total| {
            StageProgress {
                step: StageStep::Downloading,
                done,
                total,
            }
            .percent()
        };
        assert_eq!(percent(5, None), None);
        assert_eq!(percent(5, Some(0)), None);
        assert_eq!(percent(0, Some(3)), Some(0));
        assert_eq!(percent(2, Some(3)), Some(66));
        assert_eq!(percent(9, Some(3)), Some(100));
        assert_eq!(percent(u64::MAX - 1, Some(u64::MAX)), Some(99));
    }

    #[test]
    fn a_cancel_reaches_every_clone_and_the_hook() {
        let cancel = StageCancel::new();
        let calls = Arc::new(AtomicU32::new(0));
        let seen = calls.clone();
        cancel.on_cancel(move || {
            seen.fetch_add(1, Ordering::SeqCst);
        });
        assert!(cancel.check().is_ok());
        cancel.clone().cancel();
        assert!(cancel.is_cancelled());
        assert!(matches!(
            cancel.check(),
            Err(PlatformError::UpdateCancelled)
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(!StageCancel::new().is_cancelled());
    }
}
