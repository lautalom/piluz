//! The Organizations' logos in the Org Switcher: loading each from its Account's image cache or server,
//! and saving their URLs in the Account list.
//!
//! Unlike the images in messages, they load for every Account, not only the active one. Each
//! Account keeps its own [`OrgIcon`], so `/user_avatars/2/realm/icon.png` of one Organization is
//! never taken for that of another.

use std::time::{Duration, Instant};

use rune::Image;
use zapi::ZulipClient;
use zmodel::AccountId;
use zsync::{MediaFetchErrorKind, SyncCommand};

use super::image_size::is_large_image_source;
use super::jpeg::sanitize_jpeg_empty_dht;
use super::png::trim_png_trailing_bytes;
use super::{AppHost, MEDIA_SCALE, decode_error, scaled_image_limits};

/// Logos are decoded to fit a square of this many points at [`MEDIA_SCALE`]. The Organization
/// switcher draws them 24 points wide and crops what is not square.
const ICON_SIDE_PT: f32 = 32.0;

/// How long after a passing failure a logo is asked for again without a new connection.
pub(super) const RETRY_AFTER: Duration = Duration::from_mins(5);

/// How far the logo of one Account has come.
#[derive(Default)]
enum Step {
    #[default]
    Wanted,
    Requested,
    Decoding(Image),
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
    url: Option<String>,
    step: Step,
}

impl OrgIcon {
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
    fn retry_after(&mut self, delay: Duration) -> bool {
        let due = matches!(self.step, Step::Waiting(since) if since.elapsed() >= delay);
        if due {
            self.step = Step::Wanted;
        }
        due
    }
}

impl AppHost {
    /// Starts loading each Organization's logo that is new or was not loaded yet: from the image
    /// cache when present, else through the Account's own supervisor, with its credentials for a
    /// logo on the Organization's server and without them for one on another host. A logo that the
    /// Organization no longer has goes away. Returns whether one did.
    pub(super) fn request_org_icons(&mut self) -> bool {
        let icons: Vec<(AccountId, Option<String>)> = self
            .app_state
            .accounts
            .iter()
            .map(|a| (a.id.clone(), a.resolved_realm_icon_url()))
            .collect();
        let mut changed = false;
        for (id, url) in icons {
            let Some(res) = self.accounts.get_mut(&id) else {
                continue;
            };
            if res.icon.url != url {
                res.icon = OrgIcon {
                    url: url.clone(),
                    step: Step::Wanted,
                };
            }
            let Some(url) = url else {
                changed |= self.view.org_icons.remove(&id).is_some();
                continue;
            };
            if !matches!(res.icon.step, Step::Wanted) || self.image_cache.is_none() {
                continue;
            }
            match res.media.get(&url) {
                Ok(Some(bytes)) => {
                    changed |= self.decode_org_icon(&id, bytes);
                    continue;
                }
                Ok(None) => {}
                Err(err) => tracing::warn!(error = %err, "media cache read failed"),
            }
            let command = res.realm.as_ref().and_then(|realm| {
                if ZulipClient::is_authorized_media_url(realm, &url) {
                    Some(SyncCommand::FetchMedia { url: url.clone() })
                } else if ZulipClient::is_public_media_url(realm, &url) {
                    Some(SyncCommand::FetchPublicMedia { url: url.clone() })
                } else {
                    None
                }
            });
            let step = match command {
                None => Step::Failed,
                Some(command) => match self.send_command(&id, command) {
                    true => Step::Requested,
                    false => Step::Waiting(Instant::now()),
                },
            };
            if matches!(step, Step::Failed) {
                changed |= self.view.org_icons.remove(&id).is_some();
            }
            self.set_org_icon_step(&id, step);
        }
        changed
    }

    /// Makes the logos wanted again that failed for a passing reason long enough ago. Returns
    /// whether there was one. [`AppHost::poll_once`] runs at least once a minute while an Account
    /// is connected to an Organization with presence, so no timer of its own is needed.
    pub(super) fn retry_due_org_icons(&mut self) -> bool {
        let delay = self.org_icon_retry_delay;
        let mut any = false;
        for res in self.accounts.values_mut() {
            any |= res.icon.retry_after(delay);
        }
        any
    }

    fn set_org_icon_step(&mut self, id: &AccountId, step: Step) {
        if let Some(res) = self.accounts.get_mut(id) {
            res.icon.step = step;
        }
    }

    /// Decodes the logo of Account `id`, active or not. One so large that it would have to wait
    /// its turn, as photos in messages do, is refused: Zulip scales logos down to 100 pixels.
    /// Returns whether an existing logo was removed from the view.
    pub(super) fn decode_org_icon(&mut self, id: &AccountId, bytes: Vec<u8>) -> bool {
        let Some(cache) = &self.image_cache else {
            return false;
        };
        if is_large_image_source(&bytes) {
            tracing::info!(account = %id, "refused a large organization logo");
            return self.org_icon_failed(id, MediaFetchErrorKind::Permanent);
        }
        let bytes = trim_png_trailing_bytes(sanitize_jpeg_empty_dht(bytes));
        let limits = scaled_image_limits();
        let image = cache.load_scaled_with_limits(bytes, ICON_SIDE_PT, MEDIA_SCALE, limits);
        self.set_org_icon_step(id, Step::Decoding(image));
        false
    }

    /// Records that the logo of Account `id` did not load. After a passing failure the logo from
    /// before stays until a new one is there. Returns whether an existing logo was removed from
    /// the view.
    pub(super) fn org_icon_failed(&mut self, id: &AccountId, kind: MediaFetchErrorKind) -> bool {
        let (step, removed) = match kind {
            MediaFetchErrorKind::Permanent => {
                (Step::Failed, self.view.org_icons.remove(id).is_some())
            }
            MediaFetchErrorKind::Transient => (Step::Waiting(Instant::now()), false),
        };
        self.set_org_icon_step(id, step);
        removed
    }

    /// Moves decoded logos into the view. Returns whether it changed.
    pub(super) fn poll_org_icons(&mut self) -> bool {
        let mut changed = false;
        for (id, res) in &mut self.accounts {
            let Step::Decoding(image) = &res.icon.step else {
                continue;
            };
            if let Some(err) = image.error() {
                tracing::warn!(account = %id, error = %decode_error(err), "logo decode failed");
                changed |= self.view.org_icons.remove(id).is_some();
                res.icon.step = Step::Failed;
            } else if image.is_ready() {
                self.view
                    .org_icons
                    .insert(id.clone(), image.pixels().clone());
                changed = true;
                res.icon.step = Step::Shown;
            }
        }
        changed
    }

    /// Saves the logo URL of Account `id` in the Account list if it changed, so the logo shows on
    /// the next start before the Account connects.
    pub(super) fn save_realm_icon(&mut self, id: &AccountId) {
        let Some(url) = self.app_state.account(id).map(|a| a.realm_icon_url.clone()) else {
            return;
        };
        let Some(index) = self.index.as_mut() else {
            return;
        };
        let changed =
            |e: &&zstore::AccountIndexEntry| e.account_id == *id && e.realm_icon_url != url;
        let Some(mut entry) = index.entries().iter().find(changed).cloned() else {
            return;
        };
        entry.realm_icon_url = url;
        match index.upsert(entry) {
            Ok(()) => {
                self.save_index();
            }
            Err(err) => {
                tracing::warn!(account = %id, error = %err, "could not save the organization logo");
            }
        }
    }
}
