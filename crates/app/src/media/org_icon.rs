//! State machine for loading one Organization's logo in the Org Switcher.
//!
//! Unlike message images, logos load for every Account, not only the active one. Each Account keeps
//! its own [`OrgIcon`], so `/user_avatars/2/realm/icon.png` of one Organization is never mistaken
//! for that of another.

use std::time::{Duration, Instant};

use rune::Pixels;
use zsync::MediaFetchErrorKind;

use super::DecodedImage;

/// Logos are decoded to fit a square of this many points at `MEDIA_SCALE`. The Organization
/// switcher draws them 24 points wide and crops what is not square.
pub(super) const ICON_SIDE_PT: f32 = 32.0;

/// How long after a passing failure a logo is asked for again without a new connection.
pub(super) const RETRY_AFTER: Duration = Duration::from_mins(5);

/// How far the logo of one Account has come.
#[derive(Default)]
pub(super) enum Step {
    #[default]
    Wanted,
    Requested,
    Decoding(Box<dyn DecodedImage>),
    Shown,
    /// The server refused it, or its bytes are not an image to show. It is not tried again.
    Failed,
    /// It failed for a passing reason at that time, and waits for the next connection or
    /// registration, or for [`RETRY_AFTER`].
    Waiting(Instant),
}

/// The logo of one Account.
#[derive(Default)]
pub(super) struct OrgIcon {
    /// The absolute URL that `step` is about.
    pub(super) url: Option<String>,
    pub(super) step: Step,
}

pub(super) enum IconPoll {
    Unchanged,
    Decoded(Pixels),
    Failed(String),
}

impl OrgIcon {
    /// Resets the icon state if its target URL changed.
    pub(super) fn sync_url(&mut self, url: Option<String>) {
        if self.url != url {
            self.url = url;
            self.step = Step::Wanted;
        }
    }

    pub(super) fn is_wanted(&self) -> bool {
        matches!(self.step, Step::Wanted)
    }

    /// Whether the supervisor was asked for `url` as a logo and has not answered.
    pub(super) fn is_requested(&self, url: &str) -> bool {
        matches!(self.step, Step::Requested) && self.url.as_deref() == Some(url)
    }

    /// The supervisor will not answer. The next request asks again.
    pub(super) fn forget_request(&mut self) {
        if matches!(self.step, Step::Requested) {
            self.step = Step::Wanted;
        }
    }

    /// The Account connected, so what failed for a passing reason may work now.
    pub(super) fn retry(&mut self) {
        self.retry_after(Duration::ZERO);
    }

    /// Asks again if the last passing failure was at least `delay` ago. Returns whether it was.
    pub(super) fn retry_after(&mut self, delay: Duration) -> bool {
        let due = matches!(self.step, Step::Waiting(since) if since.elapsed() >= delay);
        if due {
            self.step = Step::Wanted;
        }
        due
    }

    /// Records a fetch failure and returns whether any existing shown logo should be cleared.
    pub(super) fn mark_failed(&mut self, kind: MediaFetchErrorKind) -> bool {
        match kind {
            MediaFetchErrorKind::Permanent => {
                self.step = Step::Failed;
                true
            }
            MediaFetchErrorKind::Transient => {
                self.step = Step::Waiting(Instant::now());
                false
            }
        }
    }

    /// Polls an in-progress logo decode.
    pub(super) fn poll(&mut self) -> IconPoll {
        let Step::Decoding(image) = &self.step else {
            return IconPoll::Unchanged;
        };
        if let Some(err) = image.error() {
            self.step = Step::Failed;
            IconPoll::Failed(err)
        } else if image.is_ready() {
            let pixels = image.pixels();
            self.step = Step::Shown;
            IconPoll::Decoded(pixels)
        } else {
            IconPoll::Unchanged
        }
    }
}
