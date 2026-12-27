//! A curated table of common Zulip Unicode emoji and a search over it plus the
//! Organization's custom emoji.

use std::fmt;

/// One built-in emoji. `code` is Zulip's `emoji_code`: lowercase hex code points joined by `-`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnicodeEmoji {
    pub name: &'static str,
    pub code: &'static str,
    pub glyph: &'static str,
}

const fn e(name: &'static str, code: &'static str, glyph: &'static str) -> UnicodeEmoji {
    UnicodeEmoji { name, code, glyph }
}

/// Built-in emoji in picker order: faces, hands, hearts and symbols, objects, then nature.
/// Names follow Zulip's emoji names; `check` and `white_check_mark` share a code.
pub const UNICODE_EMOJI: &[UnicodeEmoji] = &[
    e("grinning", "1f600", "\u{1f600}"),
    e("smile", "1f604", "\u{1f604}"),
    e("laughing", "1f606", "\u{1f606}"),
    e("sweat_smile", "1f605", "\u{1f605}"),
    e("joy", "1f602", "\u{1f602}"),
    e("slight_smile", "1f642", "\u{1f642}"),
    e("wink", "1f609", "\u{1f609}"),
    e("blush", "1f60a", "\u{1f60a}"),
    e("innocent", "1f607", "\u{1f607}"),
    e("heart_eyes", "1f60d", "\u{1f60d}"),
    e("stuck_out_tongue", "1f61b", "\u{1f61b}"),
    e("hug", "1f917", "\u{1f917}"),
    e("thinking", "1f914", "\u{1f914}"),
    e("neutral", "1f610", "\u{1f610}"),
    e("smirk", "1f60f", "\u{1f60f}"),
    e("roll_eyes", "1f644", "\u{1f644}"),
    e("grimacing", "1f62c", "\u{1f62c}"),
    e("pensive", "1f614", "\u{1f614}"),
    e("sleeping", "1f634", "\u{1f634}"),
    e("exploding_head", "1f92f", "\u{1f92f}"),
    e("partying_face", "1f973", "\u{1f973}"),
    e("sunglasses", "1f60e", "\u{1f60e}"),
    e("confused", "1f615", "\u{1f615}"),
    e("worried", "1f61f", "\u{1f61f}"),
    e("slight_frown", "1f641", "\u{1f641}"),
    e("flushed", "1f633", "\u{1f633}"),
    e("pleading", "1f97a", "\u{1f97a}"),
    e("cry", "1f622", "\u{1f622}"),
    e("sob", "1f62d", "\u{1f62d}"),
    e("scream", "1f631", "\u{1f631}"),
    e("disappointed", "1f61e", "\u{1f61e}"),
    e("angry", "1f620", "\u{1f620}"),
    e("rage", "1f621", "\u{1f621}"),
    e("skull", "1f480", "\u{1f480}"),
    e("poop", "1f4a9", "\u{1f4a9}"),
    e("ghost", "1f47b", "\u{1f47b}"),
    e("robot", "1f916", "\u{1f916}"),
    e("wave", "1f44b", "\u{1f44b}"),
    e("raised_hand", "270b", "\u{270b}"),
    e("ok", "1f44c", "\u{1f44c}"),
    e("peace_sign", "270c", "\u{270c}"),
    e("crossed_fingers", "1f91e", "\u{1f91e}"),
    e("point_right", "1f449", "\u{1f449}"),
    e("point_up", "261d", "\u{261d}"),
    e("thumbs_up", "1f44d", "\u{1f44d}"),
    e("thumbs_down", "1f44e", "\u{1f44e}"),
    e("fist", "270a", "\u{270a}"),
    e("fist_bump", "1f44a", "\u{1f44a}"),
    e("clap", "1f44f", "\u{1f44f}"),
    e("raised_hands", "1f64c", "\u{1f64c}"),
    e("handshake", "1f91d", "\u{1f91d}"),
    e("pray", "1f64f", "\u{1f64f}"),
    e("muscle", "1f4aa", "\u{1f4aa}"),
    e("eyes", "1f440", "\u{1f440}"),
    e("brain", "1f9e0", "\u{1f9e0}"),
    e("heart", "2764", "\u{2764}"),
    e("yellow_heart", "1f49b", "\u{1f49b}"),
    e("green_heart", "1f49a", "\u{1f49a}"),
    e("blue_heart", "1f499", "\u{1f499}"),
    e("purple_heart", "1f49c", "\u{1f49c}"),
    e("broken_heart", "1f494", "\u{1f494}"),
    e("100", "1f4af", "\u{1f4af}"),
    e("boom", "1f4a5", "\u{1f4a5}"),
    e("dizzy", "1f4ab", "\u{1f4ab}"),
    e("speech_bubble", "1f4ac", "\u{1f4ac}"),
    e("tada", "1f389", "\u{1f389}"),
    e("gift", "1f381", "\u{1f381}"),
    e("trophy", "1f3c6", "\u{1f3c6}"),
    e("medal", "1f3c5", "\u{1f3c5}"),
    e("fire", "1f525", "\u{1f525}"),
    e("sparkles", "2728", "\u{2728}"),
    e("star", "2b50", "\u{2b50}"),
    e("zap", "26a1", "\u{26a1}"),
    e("rocket", "1f680", "\u{1f680}"),
    e("rainbow", "1f308", "\u{1f308}"),
    e("sunny", "2600", "\u{2600}"),
    e("coffee", "2615", "\u{2615}"),
    e("pizza", "1f355", "\u{1f355}"),
    e("beer", "1f37a", "\u{1f37a}"),
    e("bug", "1f41b", "\u{1f41b}"),
    e("wrench", "1f527", "\u{1f527}"),
    e("hammer", "1f528", "\u{1f528}"),
    e("gear", "2699", "\u{2699}"),
    e("lock", "1f512", "\u{1f512}"),
    e("key", "1f511", "\u{1f511}"),
    e("bulb", "1f4a1", "\u{1f4a1}"),
    e("memo", "1f4dd", "\u{1f4dd}"),
    e("pencil", "270f", "\u{270f}"),
    e("books", "1f4da", "\u{1f4da}"),
    e("chart_increasing", "1f4c8", "\u{1f4c8}"),
    e("clipboard", "1f4cb", "\u{1f4cb}"),
    e("pushpin", "1f4cc", "\u{1f4cc}"),
    e("link", "1f517", "\u{1f517}"),
    e("search", "1f50d", "\u{1f50d}"),
    e("bell", "1f514", "\u{1f514}"),
    e("email", "1f4e7", "\u{1f4e7}"),
    e("package", "1f4e6", "\u{1f4e6}"),
    e("laptop", "1f4bb", "\u{1f4bb}"),
    e("phone", "1f4f1", "\u{1f4f1}"),
    e("camera", "1f4f7", "\u{1f4f7}"),
    e("hourglass", "231b", "\u{231b}"),
    e("alarm_clock", "23f0", "\u{23f0}"),
    e("check", "2705", "\u{2705}"),
    e("white_check_mark", "2705", "\u{2705}"),
    e("heavy_check_mark", "2714", "\u{2714}"),
    e("x", "274c", "\u{274c}"),
    e("warning", "26a0", "\u{26a0}"),
    e("no_entry", "26d4", "\u{26d4}"),
    e("question", "2753", "\u{2753}"),
    e("exclamation", "2757", "\u{2757}"),
    e("red_circle", "1f534", "\u{1f534}"),
    e("green_circle", "1f7e2", "\u{1f7e2}"),
    e("construction", "1f6a7", "\u{1f6a7}"),
    e("siren", "1f6a8", "\u{1f6a8}"),
    e("checkered_flag", "1f3c1", "\u{1f3c1}"),
    e("recycle", "267b", "\u{267b}"),
    e("dog", "1f415", "\u{1f415}"),
    e("cat", "1f408", "\u{1f408}"),
    e("unicorn", "1f984", "\u{1f984}"),
    e("turtle", "1f422", "\u{1f422}"),
    e("octopus", "1f419", "\u{1f419}"),
    e("penguin", "1f427", "\u{1f427}"),
    e("bee", "1f41d", "\u{1f41d}"),
    e("butterfly", "1f98b", "\u{1f98b}"),
    e("seedling", "1f331", "\u{1f331}"),
    e("cactus", "1f335", "\u{1f335}"),
    e("four_leaf_clover", "1f340", "\u{1f340}"),
    e("sunflower", "1f33b", "\u{1f33b}"),
    e("rose", "1f339", "\u{1f339}"),
    e("earth_americas", "1f30e", "\u{1f30e}"),
];

/// A custom emoji of the Organization as the pickers use it. `Debug` never prints the URL.
#[derive(Clone, PartialEq, Eq)]
pub struct CustomEmojiEntry {
    pub id: String,
    pub name: String,
    /// The absolute image URL, or `None` when the server's URL is not safe to load.
    pub image_url: Option<String>,
}

impl fmt::Debug for CustomEmojiEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CustomEmojiEntry")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("has_image", &self.image_url.is_some())
            .finish()
    }
}

/// An emoji the composer can insert or react with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmojiEntry {
    Unicode(UnicodeEmoji),
    Custom(CustomEmojiEntry),
}

impl EmojiEntry {
    pub fn name(&self) -> &str {
        match self {
            EmojiEntry::Unicode(u) => u.name,
            EmojiEntry::Custom(c) => &c.name,
        }
    }

    /// The character to draw, or `None` for custom emoji, which are images.
    pub fn glyph(&self) -> Option<&str> {
        match self {
            EmojiEntry::Unicode(u) => Some(u.glyph),
            EmojiEntry::Custom(_) => None,
        }
    }

    /// The image to draw for a custom emoji.
    pub fn image_url(&self) -> Option<&str> {
        match self {
            EmojiEntry::Unicode(_) => None,
            EmojiEntry::Custom(c) => c.image_url.as_deref(),
        }
    }

    /// Zulip's `emoji_code`: the hex code for Unicode emoji, the emoji ID for custom ones.
    pub fn emoji_code(&self) -> &str {
        match self {
            EmojiEntry::Unicode(u) => u.code,
            EmojiEntry::Custom(c) => &c.id,
        }
    }

    /// Zulip's `reaction_type` for this emoji.
    pub fn reaction_type(&self) -> &'static str {
        match self {
            EmojiEntry::Unicode(_) => "unicode_emoji",
            EmojiEntry::Custom(_) => "realm_emoji",
        }
    }
}

/// How well `name` matches the lowercased `query`: 0 for an exact match, 1 for a prefix,
/// 2 for a word prefix after `_`, 3 for any other substring, `None` for no match.
fn match_rank(name: &str, query: &str) -> Option<u8> {
    let name = name.to_lowercase();
    if name == query {
        Some(0)
    } else if name.starts_with(query) {
        Some(1)
    } else if name.split('_').skip(1).any(|w| w.starts_with(query)) {
        Some(2)
    } else if name.contains(query) {
        Some(3)
    } else {
        None
    }
}

/// Emoji whose name contains `query`, case-insensitively, at most `limit` of them. Exact and
/// prefix matches come before matches inside the name; within a rank, custom emoji come first,
/// then the built-in table order. An empty query lists custom emoji, then the table.
pub fn search_emoji(query: &str, custom: &[CustomEmojiEntry], limit: usize) -> Vec<EmojiEntry> {
    let query = query.trim().to_lowercase();
    let mut ranked: Vec<(u8, usize, bool, usize)> = Vec::new();
    for (idx, c) in custom.iter().enumerate() {
        let rank = if query.is_empty() {
            Some(0)
        } else {
            match_rank(&c.name, &query)
        };
        if let Some(rank) = rank {
            ranked.push((rank, idx, true, idx));
        }
    }
    let offset = custom.len();
    for (idx, u) in UNICODE_EMOJI.iter().enumerate() {
        let rank = if query.is_empty() {
            Some(0)
        } else {
            match_rank(u.name, &query)
        };
        if let Some(rank) = rank {
            ranked.push((rank, offset + idx, false, idx));
        }
    }
    ranked.sort_by_key(|(rank, order, _, _)| (*rank, *order));
    ranked
        .into_iter()
        .take(limit)
        .map(|(_, _, is_custom, idx)| {
            if is_custom {
                EmojiEntry::Custom(custom[idx].clone())
            } else {
                EmojiEntry::Unicode(UNICODE_EMOJI[idx])
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn custom(id: &str, name: &str) -> CustomEmojiEntry {
        CustomEmojiEntry {
            id: id.to_owned(),
            name: name.to_owned(),
            image_url: Some(format!(
                "https://chat.zune.test/user_avatars/2/emoji/images/{id}.png"
            )),
        }
    }

    fn names(entries: &[EmojiEntry]) -> Vec<&str> {
        entries.iter().map(EmojiEntry::name).collect()
    }

    #[test]
    fn table_has_unique_names_and_glyphs_match_codes() {
        assert!(
            (120..=150).contains(&UNICODE_EMOJI.len()),
            "{}",
            UNICODE_EMOJI.len()
        );
        let mut seen = BTreeSet::new();
        for u in UNICODE_EMOJI {
            assert!(seen.insert(u.name), "duplicate name {}", u.name);
            let decoded: String = u
                .code
                .split('-')
                .filter_map(|p| u32::from_str_radix(p, 16).ok())
                .filter_map(char::from_u32)
                .collect();
            assert_eq!(decoded, u.glyph, "{}", u.name);
            assert_eq!(u.code, u.code.to_lowercase(), "{}", u.name);
        }
    }

    #[test]
    fn table_has_the_staples() {
        let code = |name: &str| {
            UNICODE_EMOJI
                .iter()
                .find(|u| u.name == name)
                .map(|u| u.code)
        };
        for (name, expected) in [
            ("thumbs_up", "1f44d"),
            ("thumbs_down", "1f44e"),
            ("heart", "2764"),
            ("tada", "1f389"),
            ("smile", "1f604"),
            ("grinning", "1f600"),
            ("laughing", "1f606"),
            ("rocket", "1f680"),
            ("eyes", "1f440"),
            ("fire", "1f525"),
            ("100", "1f4af"),
            ("thinking", "1f914"),
            ("check", "2705"),
            ("white_check_mark", "2705"),
            ("x", "274c"),
            ("warning", "26a0"),
            ("bug", "1f41b"),
            ("sparkles", "2728"),
            ("clap", "1f44f"),
            ("pray", "1f64f"),
            ("wave", "1f44b"),
            ("memo", "1f4dd"),
            ("wrench", "1f527"),
        ] {
            assert_eq!(code(name), Some(expected), "{name}");
        }
    }

    #[test]
    fn prefix_matches_rank_before_substrings() {
        let found = search_emoji("heart", &[], 10);
        let found = names(&found);
        assert_eq!(found[0], "heart", "exact first: {found:?}");
        assert_eq!(found[1], "heart_eyes", "prefix next: {found:?}");
        let first_substring = found
            .iter()
            .position(|n| !n.starts_with("heart"))
            .unwrap_or(found.len());
        assert!(
            found[first_substring..]
                .iter()
                .all(|n| !n.starts_with("heart")),
            "{found:?}"
        );
        assert!(found.contains(&"broken_heart"));
    }

    #[test]
    fn search_is_case_insensitive_and_includes_custom_emoji() {
        let org = [custom("7", "Piluz"), custom("8", "pilu_party")];
        let found = search_emoji("PILU", &org, 5);
        assert_eq!(names(&found), ["Piluz", "pilu_party"]);
        assert_eq!(found[0].reaction_type(), "realm_emoji");
        assert_eq!(found[0].emoji_code(), "7");
        assert_eq!(found[0].glyph(), None);
        assert_eq!(
            found[0].image_url(),
            Some("https://chat.zune.test/user_avatars/2/emoji/images/7.png")
        );
        let shown = format!("{found:?}");
        assert!(shown.contains("has_image: true"), "{shown}");
        assert!(!shown.contains("chat.zune.test"), "{shown}");

        let tada = search_emoji("tada", &org, 5);
        assert_eq!(tada[0].reaction_type(), "unicode_emoji");
        assert_eq!(tada[0].emoji_code(), "1f389");
        assert_eq!(tada[0].glyph(), Some("\u{1f389}"));
        assert_eq!(tada[0].image_url(), None);
    }

    #[test]
    fn word_prefix_after_underscore_beats_other_substrings() {
        // `thumbs_up` matches "up" at a word start (rank 2); the custom `pickup` only inside a
        // word (rank 3). Custom emoji come first within a rank, so only the rank decides here.
        let org = [custom("9", "pickup")];
        let found = search_emoji("up", &org, 40);
        let found = names(&found);
        let thumbs = found.iter().position(|n| *n == "thumbs_up");
        let pickup = found.iter().position(|n| *n == "pickup");
        assert!(thumbs.is_some(), "{found:?}");
        assert!(pickup.is_some(), "{found:?}");
        assert!(thumbs < pickup, "{found:?}");
    }

    #[test]
    fn empty_query_and_limit() {
        let org = [custom("1", "parrot")];
        let found = search_emoji("", &org, 3);
        assert_eq!(names(&found), ["parrot", "grinning", "smile"]);
        assert!(search_emoji("zzzzqqq", &org, 3).is_empty());
        assert!(search_emoji("smile", &org, 0).is_empty());
    }
}
