//! The 36-locale catalog, locale negotiation, and right-to-left layout.

use rune::Runtime;
use rune_i18n::Key;
use zmodel::{AppState, ConnectionState};

use crate::i18n::{KEYS, Tr};
use crate::tests::runtime;
use crate::{
    PiluzViewState, StatusView, is_rtl_locale, negotiate_locale, resolve_locale, supported_locales,
};

/// The locales with full translations in `i18n/app/`.
const TRANSLATED: &[(&str, &str)] = &[
    ("ar", include_str!("../i18n/app/ar.json")),
    ("he", include_str!("../i18n/app/he.json")),
    ("es", include_str!("../i18n/app/es.json")),
    ("fr", include_str!("../i18n/app/fr.json")),
    ("de", include_str!("../i18n/app/de.json")),
    ("pt", include_str!("../i18n/app/pt.json")),
    ("ja", include_str!("../i18n/app/ja.json")),
    ("zh-Hans", include_str!("../i18n/app/zh-Hans.json")),
    ("zh-Hant", include_str!("../i18n/app/zh-Hant.json")),
    ("ko", include_str!("../i18n/app/ko.json")),
    ("ru", include_str!("../i18n/app/ru.json")),
    ("uk", include_str!("../i18n/app/uk.json")),
    ("pl", include_str!("../i18n/app/pl.json")),
    ("it", include_str!("../i18n/app/it.json")),
    ("nl", include_str!("../i18n/app/nl.json")),
    ("tr", include_str!("../i18n/app/tr.json")),
    ("hi", include_str!("../i18n/app/hi.json")),
    ("el", include_str!("../i18n/app/el.json")),
    ("th", include_str!("../i18n/app/th.json")),
    ("vi", include_str!("../i18n/app/vi.json")),
];

fn langs(tags: &[&str]) -> Vec<String> {
    tags.iter().map(|t| (*t).to_owned()).collect()
}

fn key(name: &str) -> Key {
    Key::named(KEYS, name)
}

#[test]
fn catalog_lists_36_locales_with_english_first() {
    let ids = supported_locales();
    assert_eq!(ids.len(), 36, "{ids:?}");
    assert_eq!(ids[0], "en");
    for id in [
        "en", "ar", "bg", "ca", "cs", "da", "de", "el", "es", "fi", "fr", "he", "hi", "hr", "hu",
        "id", "it", "ja", "ko", "lt", "ms", "nb", "nl", "pl", "pt", "ro", "ru", "sk", "sr", "sv",
        "th", "tr", "uk", "vi", "zh-Hans", "zh-Hant",
    ] {
        assert!(ids.contains(&id), "{id} missing");
    }
}

#[test]
fn every_locale_resolves_every_key() {
    for id in supported_locales() {
        assert_eq!(resolve_locale(id), *id);
        let tr = Tr::new(id);
        for name in KEYS {
            let text = tr.text(key(name));
            assert!(!text.trim().is_empty(), "{id}.{name} is empty");
            // ICU apostrophe quoting would show `''` as typed in a plain lookup.
            assert!(!text.contains("''"), "{id}.{name} has a doubled apostrophe");
        }
    }
}

#[test]
fn english_has_every_key() {
    let tr = Tr::new("en");
    for name in KEYS {
        assert_ne!(tr.text(key(name)), *name, "en lacks {name}");
    }
}

#[test]
fn translated_locales_have_every_key() {
    let en = Tr::new("en");
    for (id, json) in TRANSLATED {
        let missing: Vec<&str> = KEYS
            .iter()
            .copied()
            .filter(|name| !json.contains(&format!("\"{name}\":")))
            .collect();
        assert!(missing.is_empty(), "{id} lacks {missing:?}");
        let tr = Tr::new(id);
        let same = KEYS
            .iter()
            .filter(|name| tr.text(key(name)) == en.text(key(name)))
            .count();
        assert!(
            same * 5 < KEYS.len(),
            "{id}: {same} of {} messages are the English text",
            KEYS.len()
        );
    }
}

#[test]
fn plurals_follow_each_locale() {
    let status = |locale: &str, n: usize| {
        let mut v = PiluzViewState::default();
        v.set_locale(locale);
        crate::i18n::t!(v.tr(), "poll.total", count = n)
    };
    assert_eq!(status("en", 1), "1 vote");
    assert_eq!(status("en", 2), "2 votes");
    assert_eq!(status("en", 1234), "1,234 votes");
    assert_eq!(status("ru", 1), "1 голос");
    assert_eq!(status("ru", 3), "3 голоса");
    assert_eq!(status("ru", 5), "5 голосов");
    assert_eq!(status("pl", 2), "2 głosy");
    assert_eq!(status("pl", 5), "5 głosów");
    assert!(status("ar", 2).contains("صوتان"), "{}", status("ar", 2));
}

#[test]
fn negotiation_matches_exact_regional_and_script_tags() {
    assert_eq!(negotiate_locale(&langs(&["fr"])), "fr");
    assert_eq!(negotiate_locale(&langs(&["pt-BR"])), "pt");
    assert_eq!(negotiate_locale(&langs(&["zh-TW"])), "zh-Hant");
    assert_eq!(negotiate_locale(&langs(&["zh-HK"])), "zh-Hant");
    assert_eq!(negotiate_locale(&langs(&["zh-CN"])), "zh-Hans");
    assert_eq!(negotiate_locale(&langs(&["he-IL"])), "he");
    assert_eq!(negotiate_locale(&langs(&["ar-EG"])), "ar");
    assert_eq!(negotiate_locale(&langs(&["de-AT", "fr"])), "de");
    assert_eq!(negotiate_locale(&langs(&["xx-YY", "ja-JP"])), "ja");
    // Pseudo-locales never match, so the next preference wins.
    assert_eq!(negotiate_locale(&langs(&["en-XA", "es"])), "es");
    assert_eq!(negotiate_locale(&langs(&["ar-XB"])), "en");
    // `xa` after the private-use singleton is not a region: still French.
    assert_eq!(negotiate_locale(&langs(&["fr-x-xa"])), "fr");
    assert_eq!(negotiate_locale(&langs(&["de-u-xa-xb"])), "de");
    assert_eq!(negotiate_locale(&langs(&["tlh"])), "en");
    assert_eq!(negotiate_locale(&[]), "en");
}

#[test]
fn set_locale_normalizes_and_falls_back_to_english() {
    let mut v = PiluzViewState::default();
    assert_eq!(v.locale, "en");
    assert_eq!(v.effective_locale(), "en");
    let version = v.messages_version;
    v.set_locale("pt-BR");
    assert_eq!(v.locale, "pt");
    assert_ne!(v.messages_version, version, "rows redraw in the new locale");
    v.set_locale("zh_tw");
    assert_eq!(v.locale, "zh-Hant");
    v.set_locale("not a locale");
    assert_eq!(v.locale, "en");
    v.set_locale_from_languages(&langs(&["he-IL", "en-US"]));
    assert_eq!(v.locale, "he");
    v.locale = String::new();
    assert_eq!(
        v.effective_locale(),
        "en",
        "an empty locale draws in English"
    );
    v.locale = "klingon".to_owned();
    assert!(!v.is_rtl());
}

#[test]
fn only_arabic_and_hebrew_are_rtl() {
    for id in supported_locales() {
        assert_eq!(is_rtl_locale(id), matches!(*id, "ar" | "he"), "{id}");
    }
    assert!(is_rtl_locale("ar-SA"));
    assert!(is_rtl_locale("he-IL"));
    assert!(!is_rtl_locale("nope"));
    let mut v = PiluzViewState::default();
    for (locale, rtl) in [("ar", true), ("he", true), ("en", false), ("ja", false)] {
        v.set_locale(locale);
        assert_eq!(v.is_rtl(), rtl, "{locale}");
    }
}

#[test]
fn status_label_has_a_localized_variant() {
    let status = StatusView {
        connection: ConnectionState::Backoff {
            retry_in_ms: 4_200,
            attempt: 2,
        },
        has_accounts: true,
        total_unread: 0,
    };
    assert_eq!(status.label(), "Reconnecting in 5 s");
    assert_eq!(status.label_in("en"), status.label());
    assert_eq!(status.label_in("unknown"), status.label());
    assert_ne!(status.label_in("de"), status.label());
    assert!(status.label_in("de").contains('5'));
}

/// The text of the live element whose key path ends with `suffix`.
fn text_of(rt: &Runtime<PiluzViewState>, suffix: &str) -> String {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.path.ends_with(suffix))
        .and_then(|e| e.text)
        .unwrap_or_default()
}

fn rect_of(rt: &Runtime<PiluzViewState>, suffix: &str) -> [f32; 4] {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.path.ends_with(suffix))
        .map(|e| e.rect)
        .unwrap_or_else(|| panic!("no element {suffix:?}"))
}

fn in_script(s: &str, range: std::ops::RangeInclusive<char>) -> bool {
    s.chars().any(|c| range.contains(&c))
}

#[test]
fn translated_strings_appear_in_the_window() {
    let rt = runtime(PiluzViewState::demo_rtl());
    let channels = text_of(&rt, "channels-label");
    assert!(
        in_script(&channels, '\u{0600}'..='\u{06ff}'),
        "{channels:?}"
    );
    let mut offline = PiluzViewState::demo_rtl();
    offline.status.connection = ConnectionState::Offline;
    assert!(in_script(
        &text_of(&runtime(offline), "status-bar/connection/label"),
        '\u{0600}'..='\u{06ff}'
    ));

    let mut he = PiluzViewState::demo_rtl();
    he.set_locale("he");
    let rt = runtime(he);
    let channels = text_of(&rt, "channels-label");
    assert!(
        in_script(&channels, '\u{0590}'..='\u{05ff}'),
        "{channels:?}"
    );

    let mut ja = PiluzViewState::demo_daily_driver();
    ja.set_locale("ja");
    let rt = runtime(ja);
    let inbox = text_of(&rt, "view-inbox/name");
    assert!(in_script(&inbox, '\u{3040}'..='\u{9fff}'), "{inbox:?}");

    let mut zh = PiluzViewState::from_app_state(&AppState::default());
    zh.open_login_if_empty();
    zh.set_locale("zh-Hans");
    let rt = runtime(zh);
    let title = text_of(&rt, "intro/title");
    assert!(in_script(&title, '\u{4e00}'..='\u{9fff}'), "{title:?}");
}

/// The left edges of the sidebar and the Conversation pane.
fn pane_xs(state: PiluzViewState) -> (f32, f32) {
    let rt = runtime(state);
    (
        rect_of(&rt, "panes/sidebar")[0],
        rect_of(&rt, "conversation")[0],
    )
}

#[test]
fn rtl_locales_mirror_the_window() {
    let (sidebar, conversation) = pane_xs(PiluzViewState::demo_rich());
    assert!(sidebar < conversation, "LTR: {sidebar} {conversation}");
    let mut english = PiluzViewState::demo_rtl();
    english.set_locale("en");
    let (sidebar, conversation) = pane_xs(english);
    assert!(sidebar < conversation, "en");

    for locale in ["ar", "he"] {
        let mut v = PiluzViewState::demo_rtl();
        v.set_locale(locale);
        assert!(v.is_rtl());
        let (sidebar, conversation) = pane_xs(v);
        assert!(
            sidebar > conversation,
            "{locale}: sidebar {sidebar}, conversation {conversation}"
        );
    }
}

#[test]
fn code_blocks_stay_left_to_right_in_rtl() {
    for locale in ["ar", "he"] {
        let mut v = PiluzViewState::demo_rtl();
        v.set_locale(locale);
        let rt = runtime(v);
        // The language pill sits at the start of the code block: its left in an LTR island.
        let block = rect_of(&rt, "m202/body/b1");
        let pill = rect_of(&rt, "m202/body/b1/lang/pill");
        let from_left = pill[0] - block[0];
        let from_right = (block[0] + block[2]) - (pill[0] + pill[2]);
        assert!(
            from_left < from_right,
            "{locale}: pill {pill:?} in block {block:?}"
        );
        // An Arabic message's sender sits at the right of its row, as the window flows.
        let row = rect_of(&rt, "m201/meta");
        let sender = rect_of(&rt, "m201/meta/sender");
        let gap_right = (row[0] + row[2]) - (sender[0] + sender[2]);
        let gap_left = sender[0] - row[0];
        assert!(
            gap_right < gap_left,
            "{locale}: sender {sender:?} in row {row:?}"
        );
    }
}

fn all_texts(rt: &Runtime<PiluzViewState>) -> Vec<String> {
    rt.elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.text.or(e.label))
        .collect()
}

#[test]
fn shortcut_keys_and_autocomplete_details_are_translated() {
    let mut v = PiluzViewState::demo_daily_driver();
    v.set_locale("de");
    v.show_shortcuts_help = true;
    let texts = all_texts(&runtime(v));
    let org_chord = if cfg!(target_os = "macos") {
        "Cmd+1 … Cmd+9"
    } else {
        "Strg+1 … Strg+9"
    };
    for want in [org_chord, "Umschalt+M"] {
        assert!(texts.iter().any(|t| t == want), "{want:?} in {texts:?}");
    }
    assert!(!texts.iter().any(|t| t.contains("Ctrl+1")), "{texts:?}");

    // `@a` offers the `all` wildcard; its detail line follows the locale.
    let mut v = PiluzViewState::demo_write();
    v.set_locale("fr");
    v.composer.body.replace_text("@al");
    let end = v.composer.body.text.len();
    v.composer.body.set_caret(end);
    v.refresh_autocomplete();
    let texts = all_texts(&runtime(v));
    assert!(
        texts
            .iter()
            .any(|t| t == "Notifier tout le monde dans le canal"),
        "{texts:?}"
    );
    assert!(
        !texts.iter().any(|t| t.contains("Notify everyone")),
        "{texts:?}"
    );
}

fn icu_placeholders(pattern: &str) -> std::collections::BTreeSet<String> {
    let mut names = std::collections::BTreeSet::new();
    let chars: Vec<char> = pattern.chars().collect();
    let mut i = 0;
    let mut depth = 0usize;
    let mut in_quote = false;
    while i < chars.len() {
        let c = chars[i];
        if c == '\'' {
            if chars.get(i + 1) == Some(&'\'') {
                i += 2;
                continue;
            }
            if in_quote {
                in_quote = false;
            } else if matches!(chars.get(i + 1), Some('{' | '}')) {
                in_quote = true;
            }
            i += 1;
            continue;
        }
        if in_quote {
            i += 1;
            continue;
        }
        if c == '{' {
            depth += 1;
            if depth == 1 {
                let mut j = i + 1;
                while j < chars.len() && chars[j].is_whitespace() {
                    j += 1;
                }
                let start = j;
                while j < chars.len() && (chars[j].is_ascii_alphanumeric() || chars[j] == '_') {
                    j += 1;
                }
                if j > start {
                    names.insert(chars[start..j].iter().collect());
                }
            }
        } else if c == '}' {
            depth = depth.saturating_sub(1);
        }
        i += 1;
    }
    names
}

#[test]
fn translated_locales_preserve_english_icu_placeholders() {
    let en = Tr::new("en");
    let mut mismatches = Vec::new();
    for (id, _) in TRANSLATED {
        let tr = Tr::new(id);
        for name in KEYS {
            let expected = icu_placeholders(en.text(key(name)));
            let actual = icu_placeholders(tr.text(key(name)));
            if actual != expected {
                mismatches.push(format!(
                    "{id}.{name}: expected {expected:?}, got {actual:?}"
                ));
            }
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}
