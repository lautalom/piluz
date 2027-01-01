//! Image fetch authorization, disk caching, large-image decode serialization, small-image
//! retention, and Organization logo loading.
//!
//! [`MediaPipeline`] owns every media resource and decode queue for all Accounts, behind the narrow
//! [`ImageDecoder`] port (`RuneImageDecoder` in production, `FakeImageDecoder` in unit tests).

mod image_size;
pub(crate) mod jpeg;
mod org_icon;
mod png;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Duration;

use rune::{Image, ImageCache, ImageError, ImageLimits, Pixels, Waker};
use url::Url;
use zapi::ZulipClient;
use zmodel::{AccountId, AccountState};
use zstore::MediaCache;
use zsync::{MediaFetchError, MediaFetchErrorKind, SyncCommand};
use zui::{MediaPlaceholder, MediaSlot, PiluzViewState};

use self::image_size::{is_large_image_source, upright_dimensions};
use self::jpeg::sanitize_jpeg_empty_dht;
use self::org_icon::{ICON_SIDE_PT, IconPoll, OrgIcon, RETRY_AFTER, Step as OrgIconStep};
use self::png::trim_png_trailing_bytes;

pub(crate) const MEDIA_SCALE: f32 = 2.0;

/// How many bytes of images waiting to be decoded are held because they are not on disk.
pub(crate) const DEFERRED_BYTES_CAP: usize = 32 * 1024 * 1024;

/// How many bytes of decoded emoji and avatars `MediaPipeline::small_images` holds: about 600
/// still emoji.
const SMALL_IMAGES_CAP: usize = 4 * 1024 * 1024;

/// Handle to a single asynchronous image decode returned by [`ImageDecoder`].
pub(crate) trait DecodedImage {
    fn is_ready(&self) -> bool;
    fn error(&self) -> Option<String>;
    fn pixels(&self) -> Pixels;
    fn decoded_bytes(&self) -> usize;
}

/// Narrow port for decoding raw image bytes into [`DecodedImage`] handles.
pub(crate) trait ImageDecoder {
    fn load_resized(
        &self,
        bytes: Vec<u8>,
        max_pt: [f32; 2],
        scale: f32,
        limits: ImageLimits,
    ) -> Box<dyn DecodedImage>;

    fn load_scaled(
        &self,
        bytes: Vec<u8>,
        side_pt: f32,
        scale: f32,
        limits: ImageLimits,
    ) -> Box<dyn DecodedImage>;
}

/// Production [`ImageDecoder`] backed by Rune's [`ImageCache`].
pub(crate) struct RuneImageDecoder(ImageCache);

impl RuneImageDecoder {
    pub(crate) fn new(waker: Waker) -> Self {
        Self(ImageCache::new(waker).with_default_limits(image_limits()))
    }
}

struct RuneDecodedImage(Image);

impl DecodedImage for RuneDecodedImage {
    fn is_ready(&self) -> bool {
        self.0.is_ready()
    }

    fn error(&self) -> Option<String> {
        self.0.error().map(|err| decode_error(err).to_owned())
    }

    fn pixels(&self) -> Pixels {
        self.0.pixels().clone()
    }

    fn decoded_bytes(&self) -> usize {
        self.0.decoded_bytes()
    }
}

impl ImageDecoder for RuneImageDecoder {
    fn load_resized(
        &self,
        bytes: Vec<u8>,
        max_pt: [f32; 2],
        scale: f32,
        limits: ImageLimits,
    ) -> Box<dyn DecodedImage> {
        Box::new(RuneDecodedImage(self.0.load_resized_with_limits(
            bytes,
            max_pt,
            scale,
            rune::SurfaceFit::Fit,
            limits,
        )))
    }

    fn load_scaled(
        &self,
        bytes: Vec<u8>,
        side_pt: f32,
        scale: f32,
        limits: ImageLimits,
    ) -> Box<dyn DecodedImage> {
        Box::new(RuneDecodedImage(
            self.0
                .load_scaled_with_limits(bytes, side_pt, scale, limits),
        ))
    }
}

/// The largest decoded image kept, and the size from which an animation is decoded as it plays.
/// A 2048 px square takes 16 MiB, a quarter of [`zui::MEDIA_BYTE_CAP`].
pub(crate) fn image_limits() -> ImageLimits {
    ImageLimits::new()
        .with_max_side(2048)
        .with_max_pixels(2048 * 2048)
        .with_max_alloc(16 * 1024 * 1024)
        .with_stream_animations_over(4 * 1024 * 1024)
}

/// [`image_limits`] for an image that is scaled down as it is decoded. The source may be larger,
/// so a photo from a phone shows, and a small file that claims a huge canvas still fails.
///
/// Rune holds most sources whole while it scales them down, a JPEG at three bytes a pixel and other
/// formats at up to four, so 256 MiB admits 50 megapixels in any format. A progressive JPEG also
/// needs its coefficients, two bytes for each colour sample, which Rune does not count towards the
/// 256 MiB: without chroma subsampling 50 megapixels take 450 MB in all. That is why
/// [`MediaPipeline`] decodes large sources one at a time.
pub(crate) fn scaled_image_limits() -> ImageLimits {
    image_limits()
        .with_max_source_side(8192)
        .with_max_source_pixels(50_000_000)
        .with_max_source_alloc(256 * 1024 * 1024)
        .with_gpu_only(!rune::is_headless())
}

/// What a failed decode may log. Rune's messages for an image given as bytes name a format, a size,
/// or a limit, except that a panic adds its own text, which can quote the file.
pub(crate) fn decode_error(err: &ImageError) -> &str {
    const PANIC: &str = "image decoder panicked";
    if err.0.starts_with(PANIC) {
        PANIC
    } else {
        &err.0
    }
}

fn sanitize_image_bytes(bytes: Vec<u8>) -> Vec<u8> {
    trim_png_trailing_bytes(sanitize_jpeg_empty_dht(bytes))
}

fn read_media_cache(media: &MediaCache, url: &str) -> Option<Vec<u8>> {
    match media.get(url) {
        Ok(bytes) => bytes,
        Err(err) => {
            tracing::warn!(error = %err, "media cache read failed");
            None
        }
    }
}

/// A disk-cache write returned by [`MediaPipeline::on_fetched`] when the caller has a background
/// runtime to execute it on.
pub(crate) struct DiskCacheWrite {
    pub(crate) account: AccountId,
    pub(crate) cache: MediaCache,
    pub(crate) url: String,
    pub(crate) bytes: Vec<u8>,
}

/// Effects of a completed [`zsync::SyncSignal::MediaFetched`] for the caller to apply to views and
/// background workers.
#[derive(Default)]
pub(crate) struct MediaFetchedOutcome {
    /// Whether an existing logo was removed from `org_icons`.
    pub(crate) icon_removed: bool,
    /// Image URL whose placeholder should now show [`MediaPlaceholder::Unavailable`].
    pub(crate) view_unavailable: Option<String>,
    /// Upright dimensions read from the file header before decode finishes.
    pub(crate) dimensions: Option<(String, (u32, u32))>,
    /// Background disk-cache write to spawn when a runtime is available.
    pub(crate) disk_write: Option<DiskCacheWrite>,
}

/// Results of polling in-flight image decodes for the host to deliver to views.
#[derive(Default)]
pub(crate) struct PollMediaOutcome {
    pub(crate) decoded: Vec<(AccountId, MediaSlot, String, Pixels, usize)>,
    pub(crate) failed: Vec<(AccountId, String)>,
    pub(crate) wake_ui: bool,
}

/// Per-Account media cache, request state, and Organization logo progress.
struct AccountMedia {
    cache: MediaCache,
    realm: Option<Url>,
    /// Image URLs handed to the supervisor that have not come back yet.
    inflight: BTreeSet<String>,
    /// Display slot requested for each in-flight image URL.
    slots: BTreeMap<String, MediaSlot>,
    /// Image URLs the server refused or whose bytes do not decode. They are not tried again.
    failed: BTreeSet<String>,
    /// Image URLs that failed for a passing reason, such as a lost connection. They are tried
    /// again after the next connection or registration, or on `RetryFailedFetches`.
    retry: BTreeSet<String>,
    /// The Organization's logo on its way to `SharedWindowState::org_icons`.
    icon: OrgIcon,
}

impl AccountMedia {
    fn new(cache: MediaCache, realm_url: &str) -> Self {
        Self {
            cache,
            realm: Url::parse(realm_url).ok(),
            inflight: BTreeSet::new(),
            slots: BTreeMap::new(),
            failed: BTreeSet::new(),
            retry: BTreeSet::new(),
            icon: OrgIcon::default(),
        }
    }

    fn forget_requests(&mut self) {
        self.inflight.clear();
        self.slots.clear();
        self.icon.forget_request();
    }
}

/// An image being decoded, with the Account it was loaded for.
struct PendingImage {
    account: AccountId,
    url: String,
    slot: MediaSlot,
    image: Box<dyn DecodedImage>,
    /// Whether `is_large_image_source` holds for it.
    large: bool,
}

/// A large image waiting until the one being decoded is done.
struct DeferredImage {
    account: AccountId,
    url: String,
    slot: MediaSlot,
    /// The file, unless it can be read from the image cache again.
    fallback_bytes: Option<Vec<u8>>,
}

/// Result of decoding a custom window background image.
pub(crate) struct BackgroundDecodeOutcome {
    pub(crate) generation: u64,
    pub(crate) from_picker: bool,
    pub(crate) result: Result<(Pixels, Vec<u8>), ()>,
}

struct PendingBackground {
    generation: u64,
    from_picker: bool,
    bytes: Vec<u8>,
    image: Box<dyn DecodedImage>,
}

/// Owns the image caches, decode queues, small-image retention, and Organization logo loading for
/// all Accounts.
pub(crate) struct MediaPipeline {
    accounts: BTreeMap<AccountId, AccountMedia>,
    decoder: Option<Box<dyn ImageDecoder>>,
    /// Images being decoded, at most one of them large.
    pending_images: Vec<PendingImage>,
    /// Large images of the Accounts on screen waiting for that one, each once.
    deferred_large_images: VecDeque<DeferredImage>,
    /// The emoji and avatars decoded last, newest at the back. While one is held here, Rune
    /// answers a request for the same bytes at once.
    small_images: VecDeque<(AccountId, String, Box<dyn DecodedImage>)>,
    /// Custom window background image currently being decoded from the file picker.
    pending_background: Option<PendingBackground>,
    /// Saved `<data_dir>/background.img` currently being decoded at startup.
    pending_saved_background: Option<PendingBackground>,
    /// Decoded custom window background kept alive so Rune retains its texture.
    retained_background: Option<Box<dyn DecodedImage>>,
    /// Whether media requests should be scanned on the next poll.
    dirty: bool,
    /// How long after a passing failure an Organization's logo is asked for again.
    org_icon_retry_delay: Duration,
}

impl Default for MediaPipeline {
    fn default() -> Self {
        Self::new()
    }
}

impl MediaPipeline {
    pub(crate) fn new() -> Self {
        Self {
            accounts: BTreeMap::new(),
            decoder: None,
            pending_images: Vec::new(),
            deferred_large_images: VecDeque::new(),
            small_images: VecDeque::new(),
            pending_background: None,
            pending_saved_background: None,
            retained_background: None,
            dirty: true,
            org_icon_retry_delay: RETRY_AFTER,
        }
    }

    pub(crate) fn attach_account(&mut self, id: AccountId, cache: MediaCache, realm_url: &str) {
        self.accounts
            .insert(id, AccountMedia::new(cache, realm_url));
    }

    /// Reads cached raw bytes for `url` from `id`'s disk cache, if present.
    pub(crate) fn cached_bytes(&self, id: &AccountId, url: &str) -> Option<Vec<u8>> {
        self.accounts
            .get(id)
            .and_then(|acct| read_media_cache(&acct.cache, url))
    }

    /// Removes `id` from the pipeline, dropping its non-large pending decodes, deferred decodes,
    /// and retained small images, and returns its disk cache so the caller can remove its files.
    pub(crate) fn detach_account(&mut self, id: &AccountId) -> Option<MediaCache> {
        // Rune may not stop a decode it has started, so a large one counts until it is done.
        self.pending_images.retain(|p| p.large || p.account != *id);
        self.deferred_large_images.retain(|d| d.account != *id);
        self.small_images.retain(|(account, ..)| account != id);
        self.accounts.remove(id).map(|m| m.cache)
    }

    /// Empties all per-Account media state and queues (for offline demo scenes).
    pub(crate) fn reset_all(&mut self) {
        self.accounts.clear();
        self.pending_images.clear();
        self.deferred_large_images.clear();
        self.small_images.clear();
    }

    /// Releases the decoder and retained small images on host shutdown.
    pub(crate) fn shutdown(&mut self) {
        self.decoder = None;
        self.small_images.clear();
        self.pending_background = None;
        self.pending_saved_background = None;
        self.retained_background = None;
    }

    /// Starts decoding `bytes` as the custom window background image, scaled to fit at most
    /// 1920×1280 points so memory stays bounded. Returns `false` if no decoder is installed.
    pub(crate) fn decode_background(
        &mut self,
        generation: u64,
        from_picker: bool,
        bytes: Vec<u8>,
    ) -> bool {
        let Some(decoder) = &self.decoder else {
            return false;
        };
        let sanitized = sanitize_image_bytes(bytes.clone());
        let image = decoder.load_resized(sanitized, [1920.0, 1280.0], 1.0, scaled_image_limits());
        let pending = PendingBackground {
            generation,
            from_picker,
            bytes,
            image,
        };
        if from_picker {
            self.pending_background = Some(pending);
        } else {
            self.pending_saved_background = Some(pending);
        }
        true
    }

    /// Drops any in-flight startup saved-background decode.
    pub(crate) fn clear_saved_background(&mut self) {
        self.pending_saved_background = None;
    }

    /// Drops any in-flight or retained custom window background image.
    pub(crate) fn clear_background(&mut self) {
        self.pending_background = None;
        self.pending_saved_background = None;
        self.retained_background = None;
    }

    /// Polls in-flight custom window background decodes (picker and startup), returning every
    /// completed outcome.
    pub(crate) fn poll_background(&mut self) -> Vec<BackgroundDecodeOutcome> {
        let mut outcomes = Vec::new();
        for slot in [
            &mut self.pending_background,
            &mut self.pending_saved_background,
        ] {
            let Some(pending) = slot.take() else {
                continue;
            };
            if pending.image.error().is_some() {
                outcomes.push(BackgroundDecodeOutcome {
                    generation: pending.generation,
                    from_picker: pending.from_picker,
                    result: Err(()),
                });
            } else if pending.image.is_ready() {
                let pixels = pending.image.pixels();
                self.retained_background = Some(pending.image);
                outcomes.push(BackgroundDecodeOutcome {
                    generation: pending.generation,
                    from_picker: pending.from_picker,
                    result: Ok((pixels, pending.bytes)),
                });
            } else {
                *slot = Some(pending);
            }
        }
        outcomes
    }

    pub(crate) fn set_decoder(&mut self, decoder: Option<Box<dyn ImageDecoder>>) {
        self.decoder = decoder;
        self.dirty = true;
    }

    /// Forgets in-flight media and logo requests for an Account whose supervisor stopped or lost
    /// its queue.
    pub(crate) fn forget_inflight(&mut self, id: &AccountId) {
        if let Some(acct) = self.accounts.get_mut(id) {
            acct.forget_requests();
        }
    }

    /// Lets images and the logo that failed for a passing reason be requested again.
    pub(crate) fn retry_account(&mut self, id: &AccountId) {
        if let Some(acct) = self.accounts.get_mut(id) {
            acct.retry.clear();
            acct.icon.retry();
            self.dirty = true;
        }
    }

    pub(crate) fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub(crate) fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub(crate) fn clear_dirty(&mut self) {
        self.dirty = false;
    }

    pub(crate) fn pending_count(&self) -> usize {
        self.pending_images.len()
    }

    /// Marks the pipeline dirty when a background disk-cache write completes for a shown Account.
    pub(crate) fn on_media_cached(&mut self, is_shown: bool) {
        if is_shown {
            self.dirty = true;
        }
    }

    /// Requests every image referenced by `view` that is not decoded yet: from disk when cached,
    /// from the server when authorized, or marks it [`MediaPlaceholder::External`].
    ///
    /// Returns header dimensions learned synchronously from disk-cached files so callers can
    /// propagate them to any other window showing the same Account.
    pub(crate) fn request_window_media(
        &mut self,
        id: &AccountId,
        acct_state: Option<&AccountState>,
        view: &mut PiluzViewState,
        has_supervisor: bool,
        mut send: impl FnMut(SyncCommand) -> bool,
    ) -> Vec<(String, (u32, u32))> {
        let mut fetches = Vec::new();
        let mut learned_dims = Vec::new();
        let mut allowed_emoji = None;
        let mut allowed_avatars = None;
        let shown_avatars: BTreeSet<String> = view.shown_avatar_urls().into_iter().collect();
        for (url, slot) in view.referenced_media_slots() {
            let Some(acct) = self.accounts.get(id) else {
                return learned_dims;
            };
            // The viewer draws an image larger than its message does.
            let kept = view.media.contains(&url)
                && (slot != MediaSlot::Viewer || view.media.is_enlarged(&url));
            if kept || view.media_placeholder(&url) == Some(MediaPlaceholder::External) {
                continue;
            }
            if acct.failed.contains(&url) {
                view.set_media_placeholder(url, MediaPlaceholder::Unavailable);
                continue;
            }
            if slot == MediaSlot::Viewer && acct.inflight.contains(&url) {
                if let Some(acct) = self.accounts.get_mut(id) {
                    acct.slots.insert(url, slot);
                }
                continue;
            }
            if acct.inflight.contains(&url)
                || acct.retry.contains(&url)
                || self.is_deferred(id, &url)
                || self
                    .pending_images
                    .iter()
                    .any(|p| p.account == *id && p.url == url)
            {
                continue;
            }
            let command = acct.realm.as_ref().and_then(|realm| {
                if ZulipClient::is_authorized_media_url(realm, &url) {
                    return Some(SyncCommand::FetchMedia { url: url.clone() });
                }
                let allowed_emoji = allowed_emoji.get_or_insert_with(|| {
                    acct_state
                        .map(AccountState::allowed_custom_emoji_urls)
                        .unwrap_or_default()
                });
                // Listing the avatars of thousands of users is left to views that show one.
                let mut is_avatar = || {
                    shown_avatars.contains(&url)
                        && allowed_avatars
                            .get_or_insert_with(|| {
                                acct_state
                                    .map(AccountState::allowed_avatar_urls)
                                    .unwrap_or_default()
                            })
                            .contains(&url)
                };
                ((allowed_emoji.contains(&url) || is_avatar())
                    && ZulipClient::is_public_media_url(realm, &url))
                .then(|| SyncCommand::FetchPublicMedia { url: url.clone() })
            });
            if command.is_some() && self.decoder.is_none() {
                continue;
            }
            if let Some(bytes) = read_media_cache(&acct.cache, &url) {
                view.clear_media_placeholder(&url);
                if let Some(dims) =
                    self.decode_media_for_slot(id, url.clone(), slot, bytes, true, true)
                {
                    view.note_media_dimensions(&url, dims);
                    learned_dims.push((url, dims));
                }
                continue;
            }
            let Some(command) = command else {
                view.set_media_placeholder(url, MediaPlaceholder::External);
                continue;
            };
            // It may have had another caption, before its emoji was added or a new sign-in.
            view.clear_media_placeholder(&url);
            if has_supervisor {
                fetches.push((url, slot, command));
            }
        }
        for (url, slot, command) in fetches {
            // A command that was not sent never reports back, so it must not count as in flight.
            if send(command)
                && let Some(acct) = self.accounts.get_mut(id)
            {
                acct.slots.insert(url.clone(), slot);
                acct.inflight.insert(url);
            }
        }
        learned_dims
    }

    /// Processes a completed `SyncSignal::MediaFetched`.
    pub(crate) fn on_fetched(
        &mut self,
        id: &AccountId,
        url: String,
        result: Result<Vec<u8>, MediaFetchError>,
        is_shown: bool,
        async_cache_writes: bool,
        org_icons: &mut BTreeMap<AccountId, Pixels>,
    ) -> MediaFetchedOutcome {
        let mut outcome = MediaFetchedOutcome::default();
        let Some(acct) = self.accounts.get_mut(id) else {
            return outcome;
        };
        let for_view = acct.inflight.remove(&url);
        let slot = acct.slots.remove(&url).unwrap_or(MediaSlot::BlockImage);
        let for_icon = acct.icon.is_requested(&url);
        match result {
            Ok(bytes) => {
                let cached_on_disk = if async_cache_writes {
                    outcome.disk_write = Some(DiskCacheWrite {
                        account: id.clone(),
                        cache: acct.cache.clone(),
                        url: url.clone(),
                        bytes: bytes.clone(),
                    });
                    false
                } else {
                    let cached = acct.cache.put(&url, &bytes);
                    if let Err(err) = &cached {
                        tracing::warn!(error = %err, "media cache write failed");
                    }
                    cached.is_ok()
                };
                if for_icon {
                    outcome.icon_removed = self.decode_org_icon(id, bytes.clone(), org_icons);
                }
                // The view has no use for a logo that no message shows.
                if for_view || !for_icon {
                    let dims = self.decode_media_for_slot(
                        id,
                        url.clone(),
                        slot,
                        bytes,
                        cached_on_disk,
                        is_shown,
                    );
                    if let Some(dims) = dims {
                        outcome.dimensions = Some((url, dims));
                    }
                }
            }
            Err(err) => {
                tracing::debug!(account = %id, error = %err.message, "media fetch failed");
                if for_icon {
                    outcome.icon_removed = self.org_icon_failed(id, err.kind, org_icons);
                    if !for_view {
                        return outcome;
                    }
                }
                if let Some(acct) = self.accounts.get_mut(id) {
                    match err.kind {
                        MediaFetchErrorKind::Permanent => {
                            acct.failed.insert(url.clone());
                            outcome.view_unavailable = Some(url);
                        }
                        MediaFetchErrorKind::Transient => {
                            acct.retry.insert(url);
                        }
                    }
                }
            }
        }
        outcome
    }

    /// Decodes an image loaded for Account `id`. The image of an Account that no window shows is
    /// dropped: it is in the disk cache for when that Account opens.
    ///
    /// Large images go one at a time, because each can take hundreds of megabytes while it is
    /// decoded. Returns the upright dimensions read from the header, if available.
    pub(crate) fn decode_media_for_slot(
        &mut self,
        id: &AccountId,
        url: String,
        slot: MediaSlot,
        bytes: Vec<u8>,
        cached_on_disk: bool,
        is_shown: bool,
    ) -> Option<(u32, u32)> {
        if !is_shown {
            return None;
        }
        // The placeholder takes the size of the image now. A decode can take a while, and the
        // image would push the messages under it down when it is done.
        let dimensions = upright_dimensions(&bytes, scaled_image_limits());
        let large = is_large_image_source(&bytes);
        if !large || !self.is_decoding_large_image() {
            self.start_decode(id.clone(), url, slot, bytes, large);
            return dimensions;
        }
        if self.is_deferred(id, &url) {
            return dimensions;
        }
        let fallback_bytes = (!cached_on_disk).then_some(bytes);
        let held: usize = self
            .deferred_large_images
            .iter()
            .filter_map(|d| d.fallback_bytes.as_ref())
            .chain(&fallback_bytes)
            .map(Vec::len)
            .sum();
        if fallback_bytes.is_some() && held > DEFERRED_BYTES_CAP {
            tracing::debug!(account = %id, "too many images wait to be decoded");
            if let Some(acct) = self.accounts.get_mut(id) {
                acct.retry.insert(url);
            }
            return dimensions;
        }
        self.deferred_large_images.push_back(DeferredImage {
            account: id.clone(),
            url,
            slot,
            fallback_bytes,
        });
        dimensions
    }

    /// Polls in-flight image decodes, dropping those for Accounts not in `shown`, and advances
    /// the deferred large-image queue. Returns decoded pixels and failures to apply to views.
    pub(crate) fn poll_pending_images(&mut self, shown: &BTreeSet<AccountId>) -> PollMediaOutcome {
        let mut outcome = PollMediaOutcome::default();
        for pending in std::mem::take(&mut self.pending_images) {
            let error = pending.image.error();
            let failed = error.is_some();
            let ready = pending.image.is_ready();
            if !shown.contains(&pending.account) {
                // Rune may not stop a decode it has started, so a large one counts until it is
                // done.
                if pending.large && !failed && !ready {
                    self.pending_images.push(pending);
                }
            } else if let Some(err) = error {
                tracing::warn!(error = %err, "media decode failed");
                if let Some(acct) = self.accounts.get_mut(&pending.account) {
                    acct.failed.insert(pending.url.clone());
                }
                outcome.failed.push((pending.account, pending.url));
            } else if ready {
                let (url, image) = (pending.url, pending.image);
                outcome.decoded.push((
                    pending.account.clone(),
                    pending.slot,
                    url.clone(),
                    image.pixels(),
                    image.decoded_bytes(),
                ));
                if pending.slot <= MediaSlot::Avatar {
                    self.hold_small_image(pending.account, url, image);
                }
            } else {
                self.pending_images.push(pending);
            }
        }
        outcome.wake_ui |= self.decode_next_large_image(shown);
        outcome
    }

    /// Starts loading each Organization's logo that is new or was not loaded yet. A logo that the
    /// Organization no longer has goes away. Returns whether `org_icons` changed.
    pub(crate) fn request_org_icons(
        &mut self,
        icons: &[(AccountId, Option<String>)],
        org_icons: &mut BTreeMap<AccountId, Pixels>,
        mut send: impl FnMut(&AccountId, SyncCommand) -> bool,
    ) -> bool {
        let mut changed = false;
        for (id, url) in icons {
            let Some(acct) = self.accounts.get_mut(id) else {
                continue;
            };
            acct.icon.sync_url(url.clone());
            let Some(url) = url else {
                changed |= org_icons.remove(id).is_some();
                continue;
            };
            if !acct.icon.is_wanted() || self.decoder.is_none() {
                continue;
            }
            if let Some(bytes) = read_media_cache(&acct.cache, url) {
                changed |= self.decode_org_icon(id, bytes, org_icons);
                continue;
            }
            let command = acct.realm.as_ref().and_then(|realm| {
                if ZulipClient::is_authorized_media_url(realm, url) {
                    Some(SyncCommand::FetchMedia { url: url.clone() })
                } else if ZulipClient::is_public_media_url(realm, url) {
                    Some(SyncCommand::FetchPublicMedia { url: url.clone() })
                } else {
                    None
                }
            });
            let step = match command {
                None => OrgIconStep::Failed,
                Some(command) => match send(id, command) {
                    true => OrgIconStep::Requested,
                    false => OrgIconStep::Waiting(std::time::Instant::now()),
                },
            };
            if matches!(step, OrgIconStep::Failed) {
                changed |= org_icons.remove(id).is_some();
            }
            if let Some(acct) = self.accounts.get_mut(id) {
                acct.icon.step = step;
            }
        }
        changed
    }

    /// Makes logos wanted again that failed for a passing reason long enough ago. Returns whether
    /// any became wanted again.
    pub(crate) fn retry_due_org_icons(&mut self) -> bool {
        let delay = self.org_icon_retry_delay;
        let mut any = false;
        for acct in self.accounts.values_mut() {
            any |= acct.icon.retry_after(delay);
        }
        any
    }

    /// Moves decoded logos into `org_icons`. Returns whether `org_icons` changed.
    pub(crate) fn poll_org_icons(&mut self, org_icons: &mut BTreeMap<AccountId, Pixels>) -> bool {
        let mut changed = false;
        for (id, acct) in &mut self.accounts {
            match acct.icon.poll() {
                IconPoll::Unchanged => {}
                IconPoll::Failed(err) => {
                    tracing::warn!(account = %id, error = %err, "logo decode failed");
                    changed |= org_icons.remove(id).is_some();
                }
                IconPoll::Decoded(pixels) => {
                    org_icons.insert(id.clone(), pixels);
                    changed = true;
                }
            }
        }
        changed
    }

    /// Decodes the logo of Account `id`, active or not. Refuses logos large enough to need
    /// serialization. Returns whether an existing logo was removed from `org_icons`.
    pub(crate) fn decode_org_icon(
        &mut self,
        id: &AccountId,
        bytes: Vec<u8>,
        org_icons: &mut BTreeMap<AccountId, Pixels>,
    ) -> bool {
        let Some(decoder) = &self.decoder else {
            return false;
        };
        if is_large_image_source(&bytes) {
            tracing::info!(account = %id, "refused a large organization logo");
            return self.org_icon_failed(id, MediaFetchErrorKind::Permanent, org_icons);
        }
        let bytes = sanitize_image_bytes(bytes);
        let image = decoder.load_scaled(bytes, ICON_SIDE_PT, MEDIA_SCALE, scaled_image_limits());
        if let Some(acct) = self.accounts.get_mut(id) {
            acct.icon.step = OrgIconStep::Decoding(image);
        }
        false
    }

    /// Records that the logo of Account `id` did not load. Returns whether an existing logo was
    /// removed from `org_icons`.
    pub(crate) fn org_icon_failed(
        &mut self,
        id: &AccountId,
        kind: MediaFetchErrorKind,
        org_icons: &mut BTreeMap<AccountId, Pixels>,
    ) -> bool {
        let clear = self
            .accounts
            .get_mut(id)
            .is_some_and(|acct| acct.icon.mark_failed(kind));
        clear && org_icons.remove(id).is_some()
    }

    fn is_decoding_large_image(&self) -> bool {
        self.pending_images.iter().any(|p| p.large)
    }

    fn is_deferred(&self, id: &AccountId, url: &str) -> bool {
        self.deferred_large_images
            .iter()
            .any(|d| d.account == *id && d.url == url)
    }

    fn start_decode(
        &mut self,
        account: AccountId,
        url: String,
        slot: MediaSlot,
        bytes: Vec<u8>,
        large: bool,
    ) {
        if let Some(decoder) = &self.decoder {
            let bytes = sanitize_image_bytes(bytes);
            let image =
                decoder.load_resized(bytes, slot.max_pt(), MEDIA_SCALE, scaled_image_limits());
            self.pending_images.push(PendingImage {
                account,
                url,
                slot,
                image,
                large,
            });
        }
    }

    fn decode_next_large_image(&mut self, shown: &BTreeSet<AccountId>) -> bool {
        let mut wake_ui = false;
        let mut deferred = std::mem::take(&mut self.deferred_large_images);
        deferred.retain(|d| shown.contains(&d.account));
        self.deferred_large_images = deferred;
        while !self.is_decoding_large_image()
            && let Some(next) = self.deferred_large_images.pop_front()
        {
            let bytes = next.fallback_bytes.or_else(|| {
                let acct = self.accounts.get(&next.account)?;
                acct.cache.get(&next.url).ok().flatten()
            });
            match bytes {
                Some(bytes) => {
                    self.start_decode(next.account, next.url, next.slot, bytes, true);
                    // A decode that is over at once wakes nobody.
                    let done = |p: &PendingImage| p.image.is_ready() || p.image.error().is_some();
                    if self.pending_images.last().is_some_and(done) {
                        wake_ui = true;
                    }
                }
                // The disk cache has dropped it since. The next poll requests it again.
                None => {
                    self.dirty = true;
                    wake_ui = true;
                }
            }
        }
        wake_ui
    }

    fn hold_small_image(&mut self, account: AccountId, url: String, image: Box<dyn DecodedImage>) {
        let held = &mut self.small_images;
        held.retain(|(a, u, _)| (a, u) != (&account, &url));
        held.push_back((account, url, image));
        self.trim_small_images(SMALL_IMAGES_CAP);
    }

    fn trim_small_images(&mut self, cap: usize) {
        let held = &mut self.small_images;
        let mut bytes: usize = held.iter().map(|(.., i)| i.decoded_bytes()).sum();
        while bytes > cap
            && let Some((.., oldest)) = held.pop_front()
        {
            bytes = bytes.saturating_sub(oldest.decoded_bytes());
        }
    }

    #[cfg(test)]
    pub(crate) fn cache_put(
        &self,
        id: &AccountId,
        url: &str,
        bytes: &[u8],
    ) -> Result<(), zstore::StoreError> {
        if let Some(acct) = self.accounts.get(id) {
            acct.cache.put(url, bytes)?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn is_failed(&self, id: &AccountId, url: &str) -> bool {
        self.accounts
            .get(id)
            .is_some_and(|a| a.failed.contains(url))
    }

    #[cfg(test)]
    pub(crate) fn failed_len(&self, id: &AccountId) -> usize {
        self.accounts.get(id).map_or(0, |a| a.failed.len())
    }

    #[cfg(test)]
    pub(crate) fn is_inflight(&self, id: &AccountId, url: &str) -> bool {
        self.accounts
            .get(id)
            .is_some_and(|a| a.inflight.contains(url))
    }

    #[cfg(test)]
    pub(crate) fn inflight_urls(&self, id: &AccountId) -> Vec<String> {
        self.accounts
            .get(id)
            .map(|a| a.inflight.iter().cloned().collect())
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub(crate) fn insert_inflight_for_test(&mut self, id: &AccountId, url: String) {
        if let Some(a) = self.accounts.get_mut(id) {
            a.inflight.insert(url);
        }
    }

    #[cfg(test)]
    pub(crate) fn is_retry(&self, id: &AccountId, url: &str) -> bool {
        self.accounts.get(id).is_some_and(|a| a.retry.contains(url))
    }

    #[cfg(test)]
    pub(crate) fn org_icon_retry_delay(&self) -> Duration {
        self.org_icon_retry_delay
    }

    #[cfg(test)]
    pub(crate) fn set_org_icon_retry_delay(&mut self, delay: Duration) {
        self.org_icon_retry_delay = delay;
    }

    #[cfg(test)]
    pub(crate) fn deferred_count(&self) -> usize {
        self.deferred_large_images.len()
    }

    #[cfg(test)]
    pub(crate) fn pending_large_count(&self) -> usize {
        self.pending_images.iter().filter(|p| p.large).count()
    }

    #[cfg(test)]
    pub(crate) fn is_org_icon_requested(&self, id: &AccountId, url: &str) -> bool {
        self.accounts
            .get(id)
            .is_some_and(|a| a.icon.is_requested(url))
    }

    #[cfg(test)]
    pub(crate) fn has_pending_url(&self, url: &str) -> bool {
        self.pending_images.iter().any(|p| p.url == url)
    }

    #[cfg(test)]
    pub(crate) fn pending_large_flags(&self) -> Vec<bool> {
        self.pending_images.iter().map(|p| p.large).collect()
    }

    #[cfg(test)]
    pub(crate) fn deferred_summary(&self) -> Vec<(&str, bool)> {
        self.deferred_large_images
            .iter()
            .map(|d| (d.url.as_str(), d.fallback_bytes.is_some()))
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn first_pending_is_ready(&self) -> bool {
        self.pending_images
            .first()
            .is_none_or(|p| p.image.is_ready())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;

    #[derive(Clone)]
    struct FakeState {
        ready: bool,
        error: Option<String>,
        pixels: Pixels,
        decoded_bytes: usize,
    }

    struct FakeHandle(Rc<RefCell<FakeState>>);

    impl DecodedImage for FakeHandle {
        fn is_ready(&self) -> bool {
            self.0.borrow().ready
        }

        fn error(&self) -> Option<String> {
            self.0.borrow().error.clone()
        }

        fn pixels(&self) -> Pixels {
            self.0.borrow().pixels.clone()
        }

        fn decoded_bytes(&self) -> usize {
            self.0.borrow().decoded_bytes
        }
    }

    struct DecodeCall {
        bytes: Vec<u8>,
        max_pt: [f32; 2],
        state: Rc<RefCell<FakeState>>,
    }

    #[derive(Clone)]
    struct FakeImageDecoder {
        calls: Rc<RefCell<Vec<DecodeCall>>>,
        default_bytes: usize,
        auto_ready: bool,
    }

    impl FakeImageDecoder {
        fn new(auto_ready: bool) -> Self {
            Self {
                calls: Rc::new(RefCell::new(Vec::new())),
                default_bytes: 64,
                auto_ready,
            }
        }

        fn complete(&self, index: usize, decoded_bytes: usize) {
            let calls = self.calls.borrow();
            let mut st = calls[index].state.borrow_mut();
            st.decoded_bytes = decoded_bytes;
            st.ready = true;
        }

        fn fail(&self, index: usize, message: &str) {
            let calls = self.calls.borrow();
            let mut st = calls[index].state.borrow_mut();
            st.error = Some(message.to_owned());
        }

        fn call_count(&self) -> usize {
            self.calls.borrow().len()
        }
    }

    impl ImageDecoder for FakeImageDecoder {
        fn load_resized(
            &self,
            bytes: Vec<u8>,
            max_pt: [f32; 2],
            _scale: f32,
            _limits: ImageLimits,
        ) -> Box<dyn DecodedImage> {
            let state = Rc::new(RefCell::new(FakeState {
                ready: self.auto_ready,
                error: None,
                pixels: Pixels::from_rgba(2, 2, vec![255; 16]),
                decoded_bytes: self.default_bytes,
            }));
            self.calls.borrow_mut().push(DecodeCall {
                bytes,
                max_pt,
                state: state.clone(),
            });
            Box::new(FakeHandle(state))
        }

        fn load_scaled(
            &self,
            bytes: Vec<u8>,
            side_pt: f32,
            _scale: f32,
            _limits: ImageLimits,
        ) -> Box<dyn DecodedImage> {
            self.load_resized(
                bytes,
                [side_pt, side_pt],
                MEDIA_SCALE,
                scaled_image_limits(),
            )
        }
    }

    fn temp_pipeline(
        decoder: FakeImageDecoder,
    ) -> Result<(tempfile::TempDir, MediaPipeline, AccountId, AccountId), Box<dyn std::error::Error>>
    {
        let dir = tempfile::tempdir()?;
        let a = AccountId("a".to_owned());
        let b = AccountId("b".to_owned());
        let mut p = MediaPipeline::new();
        p.set_decoder(Some(Box::new(decoder)));
        p.attach_account(
            a.clone(),
            MediaCache::open(dir.path(), &a)?,
            "https://chat.zune.test/",
        );
        p.attach_account(
            b.clone(),
            MediaCache::open(dir.path(), &b)?,
            "https://chat.zune.test/",
        );
        Ok((dir, p, a, b))
    }

    /// Minimal BMP header claiming `width x height` pixels without allocating megabytes of body.
    fn bmp_header(width: u32, height: u32) -> Vec<u8> {
        let mut out = b"BM".to_vec();
        out.extend(54u32.to_le_bytes());
        out.extend([0, 0, 0, 0, 54, 0, 0, 0, 40, 0, 0, 0]);
        out.extend(width.to_le_bytes());
        out.extend(height.to_le_bytes());
        out.extend([1, 0, 24, 0]);
        out.extend([0; 24]);
        out
    }

    #[test]
    fn the_viewer_decodes_an_image_the_message_already_shows_smaller()
    -> Result<(), Box<dyn std::error::Error>> {
        let decoder = FakeImageDecoder::new(true);
        let (_dir, mut p, a, _b) = temp_pipeline(decoder.clone())?;
        let url = "https://chat.zune.test/user_uploads/1/a.bmp".to_owned();
        p.cache_put(&a, &url, &bmp_header(32, 32))?;
        let mut view = PiluzViewState::default();
        view.insert_media(url.clone(), Pixels::from_rgba(1, 1, vec![0; 4]), 0);
        view.open_overlay(zui::ActiveOverlay::ImageViewer(zui::ImageViewerState {
            preview: url.clone(),
            full: url.clone(),
            alt: String::new(),
            dimensions: None,
        }));
        p.request_window_media(&a, None, &mut view, true, |_| true);
        assert_eq!(decoder.call_count(), 1);
        assert_eq!(
            decoder.calls.borrow().first().map(|c| c.max_pt),
            Some(MediaSlot::Viewer.max_pt())
        );
        // Once it has the large one, it is not decoded again.
        view.media.mark_enlarged(&url);
        p.poll_pending_images(&BTreeSet::from([a.clone()]));
        p.request_window_media(&a, None, &mut view, true, |_| true);
        assert_eq!(decoder.call_count(), 1);
        Ok(())
    }

    #[test]
    fn large_images_serialize_and_small_images_do_not_wait()
    -> Result<(), Box<dyn std::error::Error>> {
        let decoder = FakeImageDecoder::new(false);
        let (_dir, mut p, a, _b) = temp_pipeline(decoder.clone())?;
        let large = bmp_header(2000, 1500);
        let small = bmp_header(32, 32);

        p.decode_media_for_slot(
            &a,
            "big-1".into(),
            MediaSlot::BlockImage,
            large.clone(),
            false,
            true,
        );
        p.decode_media_for_slot(
            &a,
            "big-2".into(),
            MediaSlot::BlockImage,
            large.clone(),
            false,
            true,
        );
        // Duplicate deferred URL is ignored.
        p.decode_media_for_slot(
            &a,
            "big-2".into(),
            MediaSlot::BlockImage,
            large,
            false,
            true,
        );
        // Small image starts right away alongside the running large decode.
        p.decode_media_for_slot(&a, "small".into(), MediaSlot::Emoji, small, false, true);

        assert_eq!(p.pending_count(), 2);
        assert_eq!(p.pending_large_count(), 1);
        assert_eq!(p.deferred_count(), 1);
        assert_eq!(decoder.call_count(), 2);

        // Complete the first large image; polling delivers it and starts the deferred one.
        let shown = BTreeSet::from([a.clone()]);
        decoder.complete(0, 128);
        let outcome = p.poll_pending_images(&shown);
        let delivered: Vec<String> = outcome
            .decoded
            .into_iter()
            .map(|(_, _, u, _, _)| u)
            .collect();
        assert_eq!(delivered, ["big-1"]);
        assert_eq!(p.deferred_count(), 0);
        assert_eq!(p.pending_large_count(), 1);
        assert_eq!(decoder.call_count(), 3);
        Ok(())
    }

    #[test]
    fn deferred_fallback_bytes_cap_marks_overflow_for_retry()
    -> Result<(), Box<dyn std::error::Error>> {
        let decoder = FakeImageDecoder::new(false);
        let (_dir, mut p, a, _b) = temp_pipeline(decoder.clone())?;
        let shown = BTreeSet::from([a.clone()]);
        let large = bmp_header(2000, 1500);
        p.decode_media_for_slot(
            &a,
            "active".into(),
            MediaSlot::BlockImage,
            large,
            false,
            true,
        );

        // Unrecognized header counts as large and holds fallback bytes when not cached on disk.
        let half_cap = vec![0u8; DEFERRED_BYTES_CAP / 2];
        for i in 0..3 {
            p.decode_media_for_slot(
                &a,
                format!("held-{i}"),
                MediaSlot::BlockImage,
                half_cap.clone(),
                false,
                true,
            );
        }
        assert_eq!(p.deferred_count(), 2);
        assert!(p.is_retry(&a, "held-2"));

        // Cached-on-disk images hold no fallback bytes and fit past the cap.
        p.decode_media_for_slot(
            &a,
            "cached".into(),
            MediaSlot::BlockImage,
            half_cap,
            true,
            true,
        );
        assert_eq!(p.deferred_count(), 3);

        // Complete active decode, fail the two held ones, and verify the missing cached one
        // re-marks dirty so the next poll re-fetches it.
        p.clear_dirty();
        decoder.complete(0, 64);
        p.poll_pending_images(&shown);
        decoder.fail(1, "bad bytes");
        p.poll_pending_images(&shown);
        decoder.fail(2, "bad bytes");
        let outcome = p.poll_pending_images(&shown);
        assert_eq!(p.failed_len(&a), 2);
        assert!(p.is_dirty());
        assert!(outcome.wake_ui);
        Ok(())
    }

    #[test]
    fn small_images_evict_oldest_first_under_cap() -> Result<(), Box<dyn std::error::Error>> {
        let decoder = FakeImageDecoder::new(true);
        let (_dir, mut p, a, _b) = temp_pipeline(decoder.clone())?;
        let shown = BTreeSet::from([a.clone()]);
        let small = bmp_header(16, 16);
        for url in ["first", "second", "third", "first"] {
            p.decode_media_for_slot(&a, url.into(), MediaSlot::Emoji, small.clone(), false, true);
            p.poll_pending_images(&shown);
        }
        fn held_urls(p: &MediaPipeline) -> Vec<&str> {
            p.small_images.iter().map(|(_, u, _)| u.as_str()).collect()
        }
        assert_eq!(held_urls(&p), ["second", "third", "first"]);
        p.trim_small_images(128);
        assert_eq!(held_urls(&p), ["third", "first"]);
        Ok(())
    }

    #[test]
    fn org_icon_retries_transient_failures_and_clears_on_permanent()
    -> Result<(), Box<dyn std::error::Error>> {
        let decoder = FakeImageDecoder::new(false);
        let (_dir, mut p, a, _b) = temp_pipeline(decoder.clone())?;
        let mut org_icons = BTreeMap::new();
        let url = "https://chat.zune.test/user_avatars/2/realm/icon.png".to_owned();
        let icons = vec![(a.clone(), Some(url.clone()))];

        let mut sent = Vec::new();
        p.request_org_icons(&icons, &mut org_icons, |_, cmd| {
            sent.push(cmd);
            true
        });
        assert_eq!(sent.len(), 1);

        // Transient failure leaves any existing logo intact and becomes due after the retry delay.
        org_icons.insert(a.clone(), Pixels::from_rgba(1, 1, vec![0; 4]));
        let outcome = p.on_fetched(
            &a,
            url.clone(),
            Err(MediaFetchError {
                kind: MediaFetchErrorKind::Transient,
                message: "timeout".into(),
            }),
            true,
            false,
            &mut org_icons,
        );
        assert!(!outcome.icon_removed);
        assert!(org_icons.contains_key(&a));

        p.set_org_icon_retry_delay(Duration::ZERO);
        assert!(p.retry_due_org_icons());
        p.request_org_icons(&icons, &mut org_icons, |_, cmd| {
            sent.push(cmd);
            true
        });
        assert_eq!(sent.len(), 2);

        // Permanent failure removes the existing logo and does not retry.
        let outcome = p.on_fetched(
            &a,
            url,
            Err(MediaFetchError {
                kind: MediaFetchErrorKind::Permanent,
                message: "404".into(),
            }),
            true,
            false,
            &mut org_icons,
        );
        assert!(outcome.icon_removed);
        assert!(!org_icons.contains_key(&a));
        assert!(!p.retry_due_org_icons());
        Ok(())
    }

    #[test]
    fn slot_dimensions_are_passed_to_decoder() -> Result<(), Box<dyn std::error::Error>> {
        let decoder = FakeImageDecoder::new(false);
        let (_dir, mut p, a, _b) = temp_pipeline(decoder.clone())?;
        let small = bmp_header(64, 64);
        p.decode_media_for_slot(
            &a,
            "a".into(),
            MediaSlot::Avatar,
            small.clone(),
            false,
            true,
        );
        p.decode_media_for_slot(&a, "e".into(), MediaSlot::Emoji, small, false, true);
        let calls = decoder.calls.borrow();
        assert_eq!(calls[0].max_pt, MediaSlot::Avatar.max_pt());
        assert_eq!(calls[1].max_pt, MediaSlot::Emoji.max_pt());
        assert!(!calls[0].bytes.is_empty());
        Ok(())
    }
}
