//! The UI message catalog: 36 locales generated at build time from `i18n/` by
//! `rune_i18n::codegen`, with every message checked as ICU MessageFormat.
//!
//! Views look strings up through a [`Tr`], the resolved locale of one [`PiluzViewState`], with
//! the [`t!`] macro. The macro turns a key name into a catalog index in a `const`, so a key
//! missing from `i18n/app/en.json` fails the build. A message missing from a locale falls back
//! along its BCP 47 parents to English.
//!
//! [`PiluzViewState`]: crate::PiluzViewState

use std::sync::OnceLock;

use rune_i18n::{Arg, DateSkeleton, I18n, Key, LocaleFormats, LocaleInfo, TimeZone};

#[allow(dead_code, clippy::all)]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/i18n.rs"));
}

pub(crate) use generated::{CATALOG, KEYS};

/// The source locale, and the fallback for anything unknown.
pub const DEFAULT_LOCALE: &str = "en";

/// Resolves messages along each locale's fallback chain. The translator's own "current locale"
/// is never used: every lookup names its locale, so two windows can show two languages.
static I18N: I18n = I18n::new(&CATALOG);

fn locales() -> &'static [LocaleInfo] {
    CATALOG.locales()
}

/// The catalog's locale IDs in `locales.json` order, `en` first.
pub fn supported_locales() -> &'static [&'static str] {
    static IDS: OnceLock<Box<[&'static str]>> = OnceLock::new();
    IDS.get_or_init(|| locales().iter().map(LocaleInfo::id).collect())
}

#[cfg(test)]
pub(crate) fn reachable_locales() -> &'static [&'static str] {
    static IDS: OnceLock<Box<[&'static str]>> = OnceLock::new();
    IDS.get_or_init(|| {
        supported_locales()
            .iter()
            .copied()
            .filter(|id| !mirrors_english_text(id))
            .collect()
    })
}

/// `en`, and every locale with a message of its own. The others draw the whole UI in English and
/// differ only in how they format dates, numbers and plurals.
#[cfg(test)]
pub(crate) fn translated_and_english_locales() -> &'static [&'static str] {
    static IDS: OnceLock<Box<[&'static str]>> = OnceLock::new();
    IDS.get_or_init(|| {
        let english = Tr::new(DEFAULT_LOCALE);
        let own_message = |tr: Tr| {
            KEYS.iter()
                .map(|name| Key::named(KEYS, name))
                .any(|key| tr.text(key) != english.text(key))
        };
        reachable_locales()
            .iter()
            .copied()
            .filter(|id| *id == DEFAULT_LOCALE || own_message(Tr::new(id)))
            .collect()
    })
}

fn same_locale_tag(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes().zip(b.bytes()).all(|(x, y)| {
            let y = if y == b'_' { b'-' } else { y };
            x.eq_ignore_ascii_case(&y)
        })
}

/// The index of the catalog locale whose ID or tag is `id`, ignoring ASCII case and treating
/// `_` as `-`.
fn find_exact(id: &str) -> Option<usize> {
    let id = id.trim();
    if id.is_empty() {
        return None;
    }
    locales()
        .iter()
        .position(|l| same_locale_tag(l.id(), id) || same_locale_tag(l.tag(), id))
}

/// The best catalog locale for `preferred` BCP 47 tags, most wanted first. Pseudo-locales
/// (`en-XA`, `ar-XB`) never match. `rune_i18n::negotiate` drops them only from the supported
/// list, so a preferred `en-XA` would still match `en`; they are skipped here first.
fn negotiate_index<'a>(preferred: impl IntoIterator<Item = &'a str>) -> Option<usize> {
    static TAGS: OnceLock<Box<[&'static str]>> = OnceLock::new();
    let tags = TAGS.get_or_init(|| locales().iter().map(LocaleInfo::tag).collect());
    rune_i18n::negotiate(preferred.into_iter().filter(|t| !is_pseudo_tag(t)), tags)
}

/// Whether a BCP 47 tag carries a pseudo-locale region subtag (`XA` or `XB`). Subtags after a
/// singleton (`-x-`, `-u-`) are extensions, not regions, so `fr-x-xa` is plain French.
fn is_pseudo_tag(tag: &str) -> bool {
    tag.split(['-', '_'])
        .skip(1)
        .take_while(|sub| sub.len() != 1)
        .any(|sub| sub.eq_ignore_ascii_case("XA") || sub.eq_ignore_ascii_case("XB"))
}

/// The catalog index for `locale`: an exact ID first, then CLDR matching (`pt-BR` is `pt`,
/// `zh-TW` is `zh-Hant`), else English.
fn resolve_index(locale: &str) -> usize {
    find_exact(locale)
        .or_else(|| negotiate_index([locale.trim()]))
        .unwrap_or(0)
}

/// The catalog locale ID that best serves `locale`, or `"en"` for anything unknown.
pub fn resolve_locale(locale: &str) -> &'static str {
    locales()
        .get(resolve_index(locale))
        .map_or(DEFAULT_LOCALE, LocaleInfo::id)
}

/// The catalog locale ID that best matches the user's languages, most preferred first, or
/// `"en"` when none matches.
pub fn negotiate_locale(langs: &[String]) -> &'static str {
    let wanted = langs.iter().map(String::as_str);
    negotiate_index(wanted.filter(|tag| !mirrors_english_text(tag)))
        .and_then(|i| locales().get(i))
        .map_or(DEFAULT_LOCALE, LocaleInfo::id)
}

fn mirrors_english_text(locale: &str) -> bool {
    is_rtl_locale(locale) && !crate::settings::offers_language(resolve_locale(locale))
}

/// Whether `locale` resolves to a right-to-left catalog locale (Arabic or Hebrew).
pub fn is_rtl_locale(locale: &str) -> bool {
    locales()
        .get(resolve_index(locale))
        .is_some_and(LocaleInfo::rtl)
}

/// A resolved catalog locale for message lookups.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Tr(usize);

impl Tr {
    pub(crate) fn new(locale: &str) -> Self {
        Self(resolve_index(locale))
    }

    pub(crate) fn id(self) -> &'static str {
        locales().get(self.0).map_or(DEFAULT_LOCALE, LocaleInfo::id)
    }

    pub(crate) fn matches(self, locale: &str) -> bool {
        let locale = locale.trim();
        if locale.is_empty() {
            return self.0 == 0;
        }
        let Some(info) = locales().get(self.0) else {
            return false;
        };
        same_locale_tag(info.id(), locale) || same_locale_tag(info.tag(), locale)
    }

    pub(crate) fn text(self, key: Key) -> &'static str {
        I18N.text_in(self.0, key)
    }

    /// The message for `key` rendered as ICU MessageFormat with this locale's plural rules and
    /// digits.
    pub(crate) fn format(self, key: Key, args: &[(&str, Arg<'_>)]) -> String {
        formats(self.0).format_icu(self.text(key), args)
    }

    /// `epoch_ms` as a date and time in `tz`, in this locale's field order and hour cycle.
    pub(crate) fn date_time(self, epoch_ms: i64, skeleton: DateSkeleton, tz: TimeZone) -> String {
        formats(self.0).date_time(epoch_ms, skeleton, tz)
    }

    /// `epoch_ms` as a date in `tz`, in this locale's field order.
    pub(crate) fn date(self, epoch_ms: i64, skeleton: DateSkeleton, tz: TimeZone) -> String {
        formats(self.0).date(epoch_ms, skeleton, tz)
    }
}

/// The formatters of the catalog locale at `index`. English uses the `en-US` data: Rune picks
/// the 12-hour clock by region and gives a tag without one, such as `en`, the 24-hour clock.
fn formats(index: usize) -> &'static LocaleFormats {
    static ALL: OnceLock<Box<[OnceLock<LocaleFormats>]>> = OnceLock::new();
    let all = ALL.get_or_init(|| locales().iter().map(|_| OnceLock::new()).collect());
    let index = index.min(all.len().saturating_sub(1));
    let tag = match locales().get(index).map_or(DEFAULT_LOCALE, LocaleInfo::tag) {
        "en" => "en-US",
        tag => tag,
    };
    match all.get(index) {
        Some(cell) => cell.get_or_init(|| LocaleFormats::new(tag)),
        None => {
            static ROOT: OnceLock<LocaleFormats> = OnceLock::new();
            ROOT.get_or_init(|| LocaleFormats::new("en-US"))
        }
    }
}

/// A value passed to an ICU placeholder.
pub(crate) trait ToArg {
    fn to_arg(&self) -> Arg<'_>;
}

impl ToArg for str {
    fn to_arg(&self) -> Arg<'_> {
        Arg::Text(self)
    }
}

impl ToArg for String {
    fn to_arg(&self) -> Arg<'_> {
        Arg::Text(self)
    }
}

impl<T: ToArg + ?Sized> ToArg for &T {
    fn to_arg(&self) -> Arg<'_> {
        (**self).to_arg()
    }
}

impl ToArg for usize {
    fn to_arg(&self) -> Arg<'_> {
        Arg::Plural(*self as u64)
    }
}

impl ToArg for u64 {
    fn to_arg(&self) -> Arg<'_> {
        Arg::Plural(*self)
    }
}

pub(crate) fn arg<T: ToArg + ?Sized>(value: &T) -> Arg<'_> {
    value.to_arg()
}

/// Looks up a catalog message: `t!(tr, "key")` for plain text, or
/// `t!(tr, "key", name = value, ...)` to render ICU placeholders. The key is checked at
/// compile time.
macro_rules! t {
    ($tr:expr, $key:literal) => {{
        const KEY: ::rune_i18n::Key = ::rune_i18n::Key::named($crate::i18n::KEYS, $key);
        $tr.text(KEY)
    }};
    ($tr:expr, $key:literal, $($name:ident = $value:expr),+ $(,)?) => {{
        const KEY: ::rune_i18n::Key = ::rune_i18n::Key::named($crate::i18n::KEYS, $key);
        $tr.format(KEY, &[$((stringify!($name), $crate::i18n::arg(&$value))),+])
    }};
}

pub(crate) use t;
