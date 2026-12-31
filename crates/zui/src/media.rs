//! Per-window decoded image cache, byte cap, placeholder reasons, and remembered dimensions.
//!
//! [`ViewMediaStore`] owns the invariants shared across decoded pixels, LRU eviction under
//! [`MEDIA_BYTE_CAP`], re-requesting evicted images when they return to the screen, remembered
//! dimensions (capped at [`MEDIA_DIMENSIONS_CAP`]), and placeholder failure reasons.
//!
//! Organization logos (`SharedWindowState::org_icons`) live outside this store: they are shared
//! across windows and do not compete with message media for [`MEDIA_BYTE_CAP`].

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

use rune::Pixels;

/// How many bytes of decoded pixels [`ViewMediaStore`] keeps, counting each image as
/// [`ViewMediaStore::insert`] was told.
pub const MEDIA_BYTE_CAP: usize = 64 * 1024 * 1024;

/// How many image sizes [`ViewMediaStore`] keeps.
pub const MEDIA_DIMENSIONS_CAP: usize = 2048;

/// Why an image in a message has no pixels and will not get any. An image without an entry in
/// [`ViewMediaStore`] is still loading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaPlaceholder {
    /// It is on another host, which Piluz does not contact.
    External,
    /// The server refused it, or it does not decode.
    Unavailable,
}

/// Display slot bounding the decoded pixel dimensions of a fetched image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MediaSlot {
    Emoji,
    Avatar,
    LinkThumb,
    InlineImage,
    BlockImage,
    /// An upload opened over the window.
    Viewer,
}

impl MediaSlot {
    /// Maximum logical width and height in points for this display slot.
    pub const fn max_pt(self) -> [f32; 2] {
        match self {
            Self::Emoji => [20.0, 20.0],
            Self::Avatar => [36.0, 36.0],
            Self::LinkThumb => [64.0, 64.0],
            Self::InlineImage => [200.0, 150.0],
            Self::BlockImage => [480.0, 320.0],
            // Decoded at twice this, which stays well under the byte cap.
            Self::Viewer => [1280.0, 900.0],
        }
    }
}

/// Decoded media pixels, byte-cap accounting, remembered image sizes, and placeholder reasons
/// for one window's active Account.
///
/// `Debug` prints counts only and never logs image URLs or pixel data.
#[derive(Clone, Default)]
pub struct ViewMediaStore {
    pixels: BTreeMap<String, Pixels>,
    /// The images of `pixels` decoded for [`MediaSlot::Viewer`].
    enlarged: BTreeSet<String>,
    /// When each image in `pixels` was last inserted or seen on screen, on `clock`.
    used: BTreeMap<String, u64>,
    /// Decoded byte size of each image in `pixels`, as given to [`Self::insert`].
    sizes: BTreeMap<String, usize>,
    clock: u64,
    /// Images in the messages last seen on screen, decoded or not.
    on_screen: BTreeSet<String>,
    /// Images still referenced but dropped for [`MEDIA_BYTE_CAP`], with their decoded size.
    over_cap: BTreeMap<String, usize>,
    /// The images of `over_cap` the last visible rows asked for again.
    wanted: BTreeSet<String>,
    /// Width and height of images by URL, from their files or decoded pixels.
    dimensions: BTreeMap<String, (u32, u32)>,
    /// The URLs in `dimensions`, first learned first.
    dimensions_order: VecDeque<String>,
    /// Images that will not load, by URL, with the reason their placeholder shows.
    placeholders: BTreeMap<String, MediaPlaceholder>,
}

impl fmt::Debug for ViewMediaStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ViewMediaStore")
            .field("pixels", &self.pixels.len())
            .field("over_cap", &self.over_cap.len())
            .field("dimensions", &self.dimensions.len())
            .field("placeholders", &self.placeholders.len())
            .finish()
    }
}

impl ViewMediaStore {
    /// Decoded pixels for `url`, if kept.
    pub fn pixels(&self, url: &str) -> Option<&Pixels> {
        self.pixels.get(url)
    }

    /// Whether decoded pixels for `url` are currently kept.
    pub fn contains(&self, url: &str) -> bool {
        self.pixels.contains_key(url)
    }

    /// Number of decoded images currently kept.
    pub fn len(&self) -> usize {
        self.pixels.len()
    }

    /// Whether the pixels kept for `url` are as large as the viewer draws them.
    pub fn is_enlarged(&self, url: &str) -> bool {
        self.enlarged.contains(url)
    }

    /// Records that the pixels kept for `url` were decoded for [`MediaSlot::Viewer`].
    pub fn mark_enlarged(&mut self, url: &str) {
        if self.pixels.contains_key(url) {
            self.enlarged.insert(url.to_owned());
        }
    }

    /// Whether no decoded images are currently kept.
    pub fn is_empty(&self) -> bool {
        self.pixels.is_empty()
    }

    /// Remembered pixel dimensions for `url`, if known.
    pub fn dimensions(&self, url: &str) -> Option<(u32, u32)> {
        self.dimensions.get(url).copied()
    }

    /// Number of remembered image sizes.
    pub fn dimensions_len(&self) -> usize {
        self.dimensions.len()
    }

    /// The placeholder reason recorded for `url`, if any.
    pub fn placeholder(&self, url: &str) -> Option<MediaPlaceholder> {
        self.placeholders.get(url).copied()
    }

    /// Number of placeholder reasons currently recorded.
    pub fn placeholders_len(&self) -> usize {
        self.placeholders.len()
    }

    /// Whether `url` was dropped for the byte cap and is waiting to fit again.
    pub fn is_over_cap(&self, url: &str) -> bool {
        self.over_cap.contains_key(url)
    }

    /// Number of referenced images currently held out for the byte cap.
    pub fn over_cap_len(&self) -> usize {
        self.over_cap.len()
    }

    /// What the kept images hold in memory, as counted against `cap`.
    pub fn total_bytes(&self) -> usize {
        self.pixels
            .keys()
            .fold(0_usize, |sum, url| sum.saturating_add(self.size_of(url)))
    }

    /// Stores decoded pixels for `url`, remembers its dimensions, clears any placeholder or
    /// over-cap marker for it, and enforces `cap`. `decoded_bytes` of 0 counts four bytes a pixel.
    pub fn insert(
        &mut self,
        url: String,
        pixels: Pixels,
        decoded_bytes: usize,
        chrome: &BTreeSet<String>,
        cap: usize,
    ) {
        let bytes = match decoded_bytes {
            0 => pixel_bytes(&pixels),
            bytes => bytes,
        };
        self.clock += 1;
        self.over_cap.remove(&url);
        self.wanted.remove(&url);
        self.enlarged.remove(&url);
        self.placeholders.remove(&url);
        self.used.insert(url.clone(), self.clock);
        self.sizes.insert(url.clone(), bytes);
        self.store_dimensions(&url, pixels.size());
        self.pixels.insert(url, pixels);
        self.enforce_cap(chrome, cap);
    }

    /// Drops images until the store holds at most `cap` bytes: first those that could never fit,
    /// so that they do not push the others out, then the least recently used off screen, then
    /// those on screen, then those in `chrome` (open emoji picker and Inbox/Settings avatars).
    pub fn enforce_cap(&mut self, chrome: &BTreeSet<String>, cap: usize) {
        let mut total = self.total_bytes();
        if total <= cap {
            return;
        }
        let mut images: Vec<(bool, bool, bool, u64, String, usize)> = self
            .pixels
            .keys()
            .map(|url| {
                let bytes = self.size_of(url);
                (
                    bytes <= cap,
                    chrome.contains(url),
                    self.on_screen.contains(url),
                    self.used.get(url).copied().unwrap_or(0),
                    url.clone(),
                    bytes,
                )
            })
            .collect();
        images.sort_unstable();
        for (.., url, bytes) in images {
            if total <= cap {
                break;
            }
            total = total.saturating_sub(bytes);
            self.pixels.remove(&url);
            self.enlarged.remove(&url);
            self.used.remove(&url);
            self.sizes.remove(&url);
            self.over_cap.insert(url, bytes);
        }
    }

    /// Records the dimensions of `url`, returning `false` for a zero-sized image whose size is
    /// not kept. Keeps at most [`MEDIA_DIMENSIONS_CAP`] entries, evicting the oldest first.
    pub fn store_dimensions(&mut self, url: &str, dimensions: (u32, u32)) -> bool {
        if dimensions.0 == 0 || dimensions.1 == 0 {
            return false;
        }
        let known = self.dimensions.insert(url.to_owned(), dimensions);
        if known.is_none() {
            self.dimensions_order.push_back(url.to_owned());
            if self.dimensions_order.len() > MEDIA_DIMENSIONS_CAP
                && let Some(oldest) = self.dimensions_order.pop_front()
            {
                self.dimensions.remove(&oldest);
            }
        }
        true
    }

    /// Sets the placeholder reason for `url`. Returns whether it changed.
    pub fn set_placeholder(&mut self, url: String, kind: MediaPlaceholder) -> bool {
        self.placeholders.insert(url, kind) != Some(kind)
    }

    /// Clears the placeholder reason for `url`. Returns whether one was removed.
    pub fn clear_placeholder(&mut self, url: &str) -> bool {
        self.placeholders.remove(url).is_some()
    }

    /// Clears all [`MediaPlaceholder::External`] entries. Returns whether any were removed.
    pub fn clear_external_placeholders(&mut self) -> bool {
        let before = self.placeholders.len();
        self.placeholders
            .retain(|_, kind| *kind != MediaPlaceholder::External);
        self.placeholders.len() != before
    }

    /// Marks `urls` as on screen now. Returns whether an image dropped for `cap` is asked for
    /// again that the last visible set did not ask for.
    pub fn note_on_screen(
        &mut self,
        urls: BTreeSet<String>,
        chrome: &BTreeSet<String>,
        cap: usize,
    ) -> bool {
        self.clock += 1;
        for url in &urls {
            if self.pixels.contains_key(url) {
                self.used.insert(url.clone(), self.clock);
            }
        }
        self.on_screen = urls;
        let wanted = self.wanted_over_cap(chrome, cap);
        let needed = !wanted.is_subset(&self.wanted);
        self.wanted = wanted;
        needed
    }

    /// The images dropped for `cap` that would stay if they were decoded again: those in
    /// `chrome` first, then those on screen, as long as they fit beside the kept images of either
    /// kind.
    pub fn wanted_over_cap(&self, chrome: &BTreeSet<String>, cap: usize) -> BTreeSet<String> {
        let mut wanted = BTreeSet::new();
        if self.over_cap.is_empty() {
            return wanted;
        }
        let on_screen: BTreeSet<String> = self.on_screen.difference(chrome).cloned().collect();
        let mut total = 0_usize;
        for urls in [chrome, &on_screen] {
            for url in urls {
                total = total.saturating_add(self.size_of(url));
            }
            for url in urls {
                if let Some(&bytes) = self.over_cap.get(url)
                    && total.saturating_add(bytes) <= cap
                {
                    total += bytes;
                    wanted.insert(url.clone());
                }
            }
        }
        wanted
    }

    /// Drops decoded images, over-cap markers, and placeholder reasons no URL in `referenced`
    /// mentions. Remembered dimensions stay.
    pub fn prune(&mut self, referenced: &BTreeSet<String>) {
        if self.pixels.is_empty() && self.over_cap.is_empty() && self.placeholders.is_empty() {
            return;
        }
        self.pixels.retain(|url, _| referenced.contains(url));
        self.enlarged.retain(|url| referenced.contains(url));
        self.used.retain(|url, _| referenced.contains(url));
        self.sizes.retain(|url, _| referenced.contains(url));
        self.over_cap.retain(|url, _| referenced.contains(url));
        self.wanted.retain(|url| referenced.contains(url));
        self.placeholders.retain(|url, _| referenced.contains(url));
    }

    /// Forgets every decoded image, remembered dimension, and placeholder reason. Returns whether
    /// any of it was present.
    pub fn clear(&mut self) -> bool {
        let had_media =
            !self.pixels.is_empty() || !self.placeholders.is_empty() || !self.dimensions.is_empty();
        self.placeholders.clear();
        self.dimensions.clear();
        self.dimensions_order.clear();
        self.pixels.clear();
        self.enlarged.clear();
        self.used.clear();
        self.sizes.clear();
        self.over_cap.clear();
        self.wanted.clear();
        self.on_screen.clear();
        had_media
    }

    fn size_of(&self, url: &str) -> usize {
        self.pixels.get(url).map_or(0, |px| {
            self.sizes
                .get(url)
                .copied()
                .unwrap_or_else(|| pixel_bytes(px))
        })
    }

    #[cfg(test)]
    pub(crate) fn keys(&self) -> Vec<&str> {
        self.pixels.keys().map(String::as_str).collect()
    }
}

/// What an image with one frame takes, at four bytes a pixel.
fn pixel_bytes(pixels: &Pixels) -> usize {
    let (width, height) = pixels.size();
    (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: usize = 1024 * 1024;

    fn tiny() -> Pixels {
        Pixels::from_rgba(1, 1, vec![0; 4])
    }

    fn set<const N: usize>(items: [&str; N]) -> BTreeSet<String> {
        items.into_iter().map(str::to_owned).collect()
    }

    #[test]
    fn decoded_images_stay_under_the_byte_cap() {
        let mut store = ViewMediaStore::default();
        let chrome = BTreeSet::new();
        // When decoded_bytes is 0, four bytes per pixel are counted.
        let sample = Pixels::from_rgba(100, 50, vec![0; 100 * 50 * 4]);
        store.insert("zero".to_owned(), sample, 0, &chrome, MEDIA_BYTE_CAP);
        assert_eq!(store.total_bytes(), 100 * 50 * 4);
        store.clear();

        // 16 MiB each, so four fit.
        for i in 1..=5 {
            store.insert(format!("u{i}"), tiny(), 16 * MIB, &chrome, MEDIA_BYTE_CAP);
            assert!(store.total_bytes() <= MEDIA_BYTE_CAP);
        }
        assert_eq!(store.keys(), ["u2", "u3", "u4", "u5"], "the oldest goes");

        // On screen counts as used.
        store.note_on_screen(set(["u2"]), &chrome, MEDIA_BYTE_CAP);
        store.insert("u6".to_owned(), tiny(), 16 * MIB, &chrome, MEDIA_BYTE_CAP);
        assert_eq!(store.keys(), ["u2", "u4", "u5", "u6"]);

        // Images arriving for messages off screen never replace the one on screen.
        for url in ["u1", "u3", "u4", "u5"] {
            store.insert(url.to_owned(), tiny(), 16 * MIB, &chrome, MEDIA_BYTE_CAP);
        }
        assert_eq!(store.keys(), ["u2", "u3", "u4", "u5"]);

        // One image over the cap does not push out the others.
        store.insert(
            "u1".to_owned(),
            tiny(),
            MEDIA_BYTE_CAP + 1,
            &chrome,
            MEDIA_BYTE_CAP,
        );
        assert_eq!(store.keys(), ["u2", "u3", "u4", "u5"]);
        assert!(store.total_bytes() <= MEDIA_BYTE_CAP);
    }

    #[test]
    fn an_image_dropped_for_the_cap_is_asked_for_again_on_screen() {
        let mut store = ViewMediaStore::default();
        let chrome = BTreeSet::new();
        let all = set(["u1", "u2", "u3", "u4", "u5"]);
        for i in 1..=5 {
            store.insert(format!("u{i}"), tiny(), 16 * MIB, &chrome, MEDIA_BYTE_CAP);
        }
        assert!(store.wanted_over_cap(&chrome, MEDIA_BYTE_CAP).is_empty());

        store.note_on_screen(set(["u5"]), &chrome, MEDIA_BYTE_CAP);
        store.prune(&all);
        assert!(store.wanted_over_cap(&chrome, MEDIA_BYTE_CAP).is_empty());

        assert!(store.note_on_screen(set(["u1"]), &chrome, MEDIA_BYTE_CAP));
        assert!(
            store
                .wanted_over_cap(&chrome, MEDIA_BYTE_CAP)
                .contains("u1")
        );
        store.insert("u1".to_owned(), tiny(), 16 * MIB, &chrome, MEDIA_BYTE_CAP);
        assert_eq!(store.keys(), ["u1", "u3", "u4", "u5"]);

        // An image that can never fit is not asked for again.
        store.insert(
            "u2".to_owned(),
            tiny(),
            MEDIA_BYTE_CAP + 1,
            &chrome,
            MEDIA_BYTE_CAP,
        );
        assert!(!store.note_on_screen(set(["u2"]), &chrome, MEDIA_BYTE_CAP));
        assert!(
            !store
                .wanted_over_cap(&chrome, MEDIA_BYTE_CAP)
                .contains("u2")
        );

        assert!(store.clear());
        assert!(!store.is_over_cap("u2"));
        assert!(!store.clear());
    }

    #[test]
    fn an_animation_counts_every_frame_against_the_cap() {
        let mut store = ViewMediaStore::default();
        let chrome = BTreeSet::new();
        store.insert("u1".to_owned(), tiny(), 40 * MIB, &chrome, MEDIA_BYTE_CAP);
        store.insert("u2".to_owned(), tiny(), 20 * MIB, &chrome, MEDIA_BYTE_CAP);
        assert_eq!(store.total_bytes(), 60 * MIB);
        store.insert("u3".to_owned(), tiny(), 30 * MIB, &chrome, MEDIA_BYTE_CAP);
        assert_eq!(store.keys(), ["u2", "u3"]);
        assert_eq!(store.total_bytes(), 50 * MIB);

        // Its real size decides whether it can come back, too.
        assert!(store.note_on_screen(set(["u1"]), &chrome, MEDIA_BYTE_CAP));
        assert!(
            store
                .wanted_over_cap(&chrome, MEDIA_BYTE_CAP)
                .contains("u1")
        );
        store.insert("u1".to_owned(), tiny(), 70 * MIB, &chrome, MEDIA_BYTE_CAP);
        assert!(!store.note_on_screen(set(["u1"]), &chrome, MEDIA_BYTE_CAP));
        assert!(store.wanted_over_cap(&chrome, MEDIA_BYTE_CAP).is_empty());
    }

    #[test]
    fn a_dropped_image_is_wanted_until_it_is_back() {
        let mut store = ViewMediaStore::default();
        let chrome = BTreeSet::new();
        for i in 1..=5 {
            store.insert(format!("u{i}"), tiny(), 16 * MIB, &chrome, MEDIA_BYTE_CAP);
        }
        assert!(store.wanted_over_cap(&chrome, MEDIA_BYTE_CAP).is_empty());
        assert!(store.note_on_screen(set(["u1"]), &chrome, MEDIA_BYTE_CAP));
        assert!(
            store
                .wanted_over_cap(&chrome, MEDIA_BYTE_CAP)
                .contains("u1")
        );

        // Measuring the same visible set again does not re-signal.
        assert!(!store.note_on_screen(set(["u1"]), &chrome, MEDIA_BYTE_CAP));
        assert!(
            store
                .wanted_over_cap(&chrome, MEDIA_BYTE_CAP)
                .contains("u1")
        );

        // Leaving the screen drops it from wanted; returning re-signals.
        assert!(!store.note_on_screen(set(["u5"]), &chrome, MEDIA_BYTE_CAP));
        assert!(store.wanted_over_cap(&chrome, MEDIA_BYTE_CAP).is_empty());
        assert!(store.note_on_screen(set(["u1"]), &chrome, MEDIA_BYTE_CAP));

        store.insert("u1".to_owned(), tiny(), 16 * MIB, &chrome, MEDIA_BYTE_CAP);
        assert!(store.wanted_over_cap(&chrome, MEDIA_BYTE_CAP).is_empty());
        assert!(store.contains("u1"));
    }

    #[test]
    fn chrome_images_go_last_and_come_back_first() {
        let mut store = ViewMediaStore::default();
        let chrome = set(["e0", "e1"]);
        store.insert("e0".to_owned(), tiny(), 16 * MIB, &chrome, MEDIA_BYTE_CAP);
        store.insert("e1".to_owned(), tiny(), 16 * MIB, &chrome, MEDIA_BYTE_CAP);
        store.note_on_screen(set(["u1"]), &chrome, MEDIA_BYTE_CAP);
        for i in 1..=5 {
            store.insert(format!("u{i}"), tiny(), 16 * MIB, &chrome, MEDIA_BYTE_CAP);
        }
        assert!(store.contains("e0") && store.contains("e1"));
        assert!(store.contains("u1"), "on screen");

        // Once chrome is no longer active, its images can be evicted; re-enabling chrome asks
        // for them first.
        let empty = BTreeSet::new();
        for url in ["u2", "u3", "u4"] {
            store.insert(url.to_owned(), tiny(), 16 * MIB, &empty, MEDIA_BYTE_CAP);
        }
        assert!(!store.contains("e0"));
        assert!(store.wanted_over_cap(&empty, MEDIA_BYTE_CAP).is_empty());
        let wanted = store.wanted_over_cap(&chrome, MEDIA_BYTE_CAP);
        assert!(wanted.contains("e0") && wanted.contains("e1"));
    }

    #[test]
    fn full_viewport_does_not_thrash_and_byte_accounting_stays_exact() {
        let mut store = ViewMediaStore::default();
        let chrome = BTreeSet::new();
        for i in 1..=5 {
            store.insert(format!("u{i}"), tiny(), 16 * MIB, &chrome, MEDIA_BYTE_CAP);
        }
        assert_eq!(store.total_bytes(), MEDIA_BYTE_CAP);
        assert!(!store.contains("u1"));
        assert!(store.is_over_cap("u1"));

        let all_five = set(["u1", "u2", "u3", "u4", "u5"]);
        assert!(!store.note_on_screen(all_five, &chrome, MEDIA_BYTE_CAP));
        assert!(store.wanted_over_cap(&chrome, MEDIA_BYTE_CAP).is_empty());

        // Halving u2 leaves 8 MiB free, still less than u1's 16 MiB.
        store.insert("u2".to_owned(), tiny(), 8 * MIB, &chrome, MEDIA_BYTE_CAP);
        assert_eq!(store.total_bytes(), 56 * MIB);
        assert_eq!(store.sizes.len(), store.pixels.len());
        assert_eq!(store.used.len(), store.pixels.len());
        assert!(store.wanted_over_cap(&chrome, MEDIA_BYTE_CAP).is_empty());

        // Halving u3 frees another 8 MiB (16 MiB total), so u1 now fits without evicting.
        store.insert("u3".to_owned(), tiny(), 8 * MIB, &chrome, MEDIA_BYTE_CAP);
        assert_eq!(store.total_bytes(), 48 * MIB);
        assert_eq!(store.sizes.len(), store.pixels.len());
        assert_eq!(store.used.len(), store.pixels.len());
        assert!(
            store
                .wanted_over_cap(&chrome, MEDIA_BYTE_CAP)
                .contains("u1")
        );
    }

    #[test]
    fn dimensions_are_fifo_capped_and_reject_zero() {
        let mut store = ViewMediaStore::default();
        assert!(!store.store_dimensions("zero", (0, 50)));
        assert!(!store.store_dimensions("zero", (50, 0)));
        assert_eq!(store.dimensions("zero"), None);

        for i in 0..MEDIA_DIMENSIONS_CAP + 10 {
            assert!(store.store_dimensions(&format!("u{i}"), (1, 1)));
            // Updating an already-known URL preserves its original insertion order.
            assert!(store.store_dimensions("u0", (400, 1)));
        }
        assert_eq!(store.dimensions_len(), MEDIA_DIMENSIONS_CAP);
        assert_eq!(store.dimensions_order.len(), MEDIA_DIMENSIONS_CAP);
        assert_eq!(
            store.dimensions(&format!("u{}", MEDIA_DIMENSIONS_CAP + 9)),
            Some((1, 1))
        );
        assert_eq!(store.dimensions("u1"), None);
    }

    #[test]
    fn debug_redacts_urls() {
        let mut store = ViewMediaStore::default();
        let secret = "https://secret.example/user_uploads/token-xyz.png";
        store.insert(
            secret.to_owned(),
            tiny(),
            16,
            &BTreeSet::new(),
            MEDIA_BYTE_CAP,
        );
        store.set_placeholder(
            "https://secret.example/other.png".to_owned(),
            MediaPlaceholder::External,
        );
        let debug = format!("{store:?}");
        assert!(!debug.contains("secret.example"), "{debug}");
        assert!(debug.contains("pixels: 1"), "{debug}");
        assert!(debug.contains("placeholders: 1"), "{debug}");
    }
}
