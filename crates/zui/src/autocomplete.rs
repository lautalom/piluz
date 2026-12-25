//! Composer autocomplete: finds the `@`, `@_`, `#`, or `:` trigger before the caret, lists
//! matching users, Channels, Topics, or emoji, and splices the chosen one into the text.
//!
//! Everything here is pure. Byte offsets are clamped to the text and moved back to a UTF-8
//! character boundary before use, so callers may pass a stale caret.

use std::collections::BTreeMap;
use std::fmt;

use zmodel::{ChannelId, UserId};

use crate::emoji::{CustomEmojiEntry, search_emoji};
use crate::fold::{SearchQuery, fold_for_search};

/// Wildcard mentions offered after the matching users.
pub const WILDCARDS: &[(&str, &str)] = &[
    ("all", "Notify everyone in the Channel"),
    ("everyone", "Notify everyone in the Channel"),
    ("channel", "Notify everyone in the Channel"),
    ("stream", "Notify everyone in the Channel"),
    ("topic", "Notify everyone in the Topic"),
];

/// Characters scanned back from the caret when looking for a trigger.
const MAX_SCAN: usize = 64;
/// Longest `@` or `#` query, in characters.
const MAX_QUERY: usize = 48;
/// Longest `:` query, in characters.
const MAX_EMOJI_QUERY: usize = 32;

#[derive(Clone, PartialEq, Eq)]
pub enum TriggerKind {
    /// `@query`, or `@_query` for a silent mention.
    Mention { silent: bool },
    /// `#query`.
    Channel,
    /// `#channel>query`. `channel` is the name as typed.
    Topic { channel: String },
    /// `:query`.
    Emoji,
}

impl fmt::Debug for TriggerKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TriggerKind::Mention { silent } => {
                f.debug_struct("Mention").field("silent", silent).finish()
            }
            TriggerKind::Channel => f.write_str("Channel"),
            TriggerKind::Topic { .. } => f.write_str("Topic"),
            TriggerKind::Emoji => f.write_str("Emoji"),
        }
    }
}

/// A trigger found before the caret. `start..end` is the byte range that a chosen
/// suggestion replaces: from the trigger character to the caret.
#[derive(Clone, PartialEq, Eq)]
pub struct Trigger {
    pub kind: TriggerKind,
    pub start: usize,
    pub end: usize,
    /// The text typed after the trigger (after `>` for Topics).
    pub query: String,
}

impl fmt::Debug for Trigger {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Trigger")
            .field("kind", &self.kind)
            .field("start", &self.start)
            .field("end", &self.end)
            .field("query_len", &self.query.len())
            .finish()
    }
}

/// One row of the autocomplete popup. `Debug` omits names and the inserted text.
#[derive(Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub label: String,
    pub detail: Option<String>,
    /// The emoji character for Unicode emoji suggestions.
    pub glyph: Option<String>,
    /// The Markdown that replaces the trigger, with a trailing space.
    pub insert: String,
}

impl fmt::Debug for Suggestion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Suggestion")
            .field("insert_len", &self.insert.len())
            .finish_non_exhaustive()
    }
}

/// What autocomplete searches, copied from the active Account. `Debug` prints only counts.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct AutocompleteSources {
    /// Users by ID and full name.
    pub users: Vec<(UserId, String)>,
    /// Subscribed Channels by ID and name.
    pub channels: Vec<(ChannelId, String)>,
    /// Known Topic names per Channel, most recent first.
    pub topics: BTreeMap<ChannelId, Vec<String>>,
    /// What the unnamed Topic, whose name in `topics` is empty, is listed and found as.
    pub empty_topic: String,
    pub custom_emoji: Vec<CustomEmojiEntry>,
}

impl fmt::Debug for AutocompleteSources {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AutocompleteSources")
            .field("users", &self.users.len())
            .field("channels", &self.channels.len())
            .field("topics", &self.topics.values().map(Vec::len).sum::<usize>())
            .field("custom_emoji", &self.custom_emoji.len())
            .finish()
    }
}

/// `byte` clamped to `text` and moved back to the nearest character boundary.
pub fn clamp_to_boundary(text: &str, byte: usize) -> usize {
    let mut i = byte.min(text.len());
    while !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn valid_mention_query(q: &str) -> bool {
    !q.starts_with(char::is_whitespace)
        && !q.contains("  ")
        && !q.contains(['@', '*', '#', '\n'])
        && q.chars().count() <= MAX_QUERY
}

fn valid_channel_query(q: &str) -> bool {
    !q.starts_with(char::is_whitespace)
        && !q.contains(['*', '#', '@', '\n'])
        && q.chars().count() <= MAX_QUERY
}

fn valid_emoji_query(q: &str) -> bool {
    !q.is_empty()
        && q.chars().count() <= MAX_EMOJI_QUERY
        && q.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '+'))
}

/// The trigger the text at `start` (a `@`, `#`, or `:`) opens, if what follows it up to
/// `caret` is a query autocomplete can search.
fn classify(text: &str, start: usize, caret: usize, c: char) -> Option<Trigger> {
    let rest = &text[start + c.len_utf8()..caret];
    let (kind, query) = match c {
        '@' => {
            let (silent, query) = match rest.strip_prefix('_') {
                Some(q) => (true, q),
                None => (false, rest),
            };
            if !valid_mention_query(query) {
                return None;
            }
            (TriggerKind::Mention { silent }, query)
        }
        '#' => {
            if !valid_channel_query(rest) {
                return None;
            }
            match rest.split_once('>') {
                Some((channel, topic)) if !channel.trim().is_empty() => (
                    TriggerKind::Topic {
                        channel: channel.trim().to_owned(),
                    },
                    topic.trim_start(),
                ),
                Some(_) => return None,
                None => (TriggerKind::Channel, rest),
            }
        }
        ':' => {
            if !valid_emoji_query(rest) {
                return None;
            }
            (TriggerKind::Emoji, rest)
        }
        _ => return None,
    };
    Some(Trigger {
        kind,
        start,
        end: caret,
        query: query.to_owned(),
    })
}

/// The trigger the caret sits in, if any. A trigger character counts only at the start of
/// the text or right after whitespace, so `a@b` and `C#` never open the popup. The nearest
/// such character on the caret's line decides: if its query is not searchable, there is no
/// trigger.
pub fn detect_trigger(text: &str, caret: usize) -> Option<Trigger> {
    let caret = clamp_to_boundary(text, caret);
    let before = &text[..caret];
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    let line = &before[line_start..];
    for (i, c) in line.char_indices().rev().take(MAX_SCAN) {
        if !matches!(c, '@' | '#' | ':') {
            continue;
        }
        let at_boundary = line[..i]
            .chars()
            .next_back()
            .is_none_or(char::is_whitespace);
        if at_boundary {
            return classify(text, line_start + i, caret, c);
        }
    }
    None
}

/// How well `name` matches `query`, ignoring case and accents: see [`tier`]. The flag puts names
/// that match only without their accents after the others of the same tier.
type Rank = (u8, bool);

fn rank(name: &str, query: &SearchQuery) -> Option<Rank> {
    query.rank(name, tier)
}

/// 0 exact, 1 prefix, 2 prefix of a later word, 3 any other substring, `None` for no match. An
/// empty query matches everything at 0.
fn tier(name: &str, query: &str) -> Option<u8> {
    if query.is_empty() {
        return Some(0);
    }
    if name == query {
        Some(0)
    } else if name.starts_with(query) {
        Some(1)
    } else if name
        .split(|c: char| c.is_whitespace() || c == '-' || c == '_')
        .skip(1)
        .any(|w| w.starts_with(query))
    {
        Some(2)
    } else if name.contains(query) {
        Some(3)
    } else {
        None
    }
}

fn mention_suggestions(
    silent: bool,
    query: &SearchQuery,
    sources: &AutocompleteSources,
    limit: usize,
) -> Vec<Suggestion> {
    let prefix = if silent { "@_" } else { "@" };
    let mut name_counts: BTreeMap<String, usize> = BTreeMap::new();
    for (_, name) in &sources.users {
        *name_counts.entry(name.to_lowercase()).or_default() += 1;
    }
    // (rank, group, sort name, suggestion): users are group 0, wildcards group 1.
    let mut ranked: Vec<(Rank, u8, String, Suggestion)> = Vec::new();
    for (id, name) in &sources.users {
        let Some(r) = rank(name, query) else {
            continue;
        };
        let lower = name.to_lowercase();
        let duplicate = name_counts.get(&lower).copied().unwrap_or(0) > 1;
        let insert = if duplicate {
            format!("{prefix}**{name}|{}** ", id.0)
        } else {
            format!("{prefix}**{name}** ")
        };
        ranked.push((
            r,
            0,
            format!("{lower}\u{0}{:020}", id.0),
            Suggestion {
                label: name.clone(),
                detail: duplicate.then(|| format!("User {}", id.0)),
                glyph: None,
                insert,
            },
        ));
    }
    for (i, (name, detail)) in WILDCARDS.iter().enumerate() {
        let Some(r) = rank(name, query).filter(|(tier, _)| *tier <= 1) else {
            continue;
        };
        ranked.push((
            r,
            1,
            format!("{i:02}"),
            Suggestion {
                label: (*name).to_owned(),
                detail: Some((*detail).to_owned()),
                glyph: None,
                insert: format!("{prefix}**{name}** "),
            },
        ));
    }
    ranked.sort_by(|a, b| (a.0, a.1, &a.2).cmp(&(b.0, b.1, &b.2)));
    ranked.into_iter().take(limit).map(|t| t.3).collect()
}

fn channel_suggestions(
    query: &SearchQuery,
    sources: &AutocompleteSources,
    limit: usize,
) -> Vec<Suggestion> {
    let mut ranked: Vec<(Rank, String, Suggestion)> = sources
        .channels
        .iter()
        .filter_map(|(_, name)| {
            let r = rank(name, query)?;
            Some((
                r,
                name.to_lowercase(),
                Suggestion {
                    label: name.clone(),
                    detail: None,
                    glyph: None,
                    insert: format!("#**{name}** "),
                },
            ))
        })
        .collect();
    ranked.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    ranked.into_iter().take(limit).map(|t| t.2).collect()
}

fn topic_suggestions(
    channel: &str,
    query: &SearchQuery,
    sources: &AutocompleteSources,
    limit: usize,
) -> Vec<Suggestion> {
    let lower = channel.to_lowercase();
    let folded = fold_for_search(channel);
    // `#diseño>` means that Channel even when a `#diseno` exists too.
    let Some((id, name)) = sources
        .channels
        .iter()
        .find(|(_, name)| name.to_lowercase() == lower)
        .or_else(|| {
            sources
                .channels
                .iter()
                .find(|(_, name)| fold_for_search(name) == folded)
        })
    else {
        return Vec::new();
    };
    let mut ranked: Vec<(Rank, usize, Suggestion)> = sources
        .topics
        .get(id)
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(order, topic)| {
            let shown = if topic.is_empty() {
                &sources.empty_topic
            } else {
                topic
            };
            let r = rank(shown, query)?;
            Some((
                r,
                order,
                Suggestion {
                    label: shown.clone(),
                    detail: Some(format!("#{name}")),
                    glyph: None,
                    insert: format!("#**{name}>{topic}** "),
                },
            ))
        })
        .collect();
    ranked.sort_by_key(|t| (t.0, t.1));
    ranked.into_iter().take(limit).map(|t| t.2).collect()
}

fn emoji_suggestions(query: &str, sources: &AutocompleteSources, limit: usize) -> Vec<Suggestion> {
    search_emoji(query, &sources.custom_emoji, limit)
        .into_iter()
        .map(|e| Suggestion {
            label: e.name().to_owned(),
            detail: None,
            glyph: e.glyph().map(str::to_owned),
            insert: format!(":{}: ", e.name()),
        })
        .collect()
}

/// Up to `limit` suggestions for `trigger`, best first.
pub fn suggestions(
    trigger: &Trigger,
    sources: &AutocompleteSources,
    limit: usize,
) -> Vec<Suggestion> {
    let query = SearchQuery::new(&trigger.query);
    match &trigger.kind {
        TriggerKind::Mention { silent } => mention_suggestions(*silent, &query, sources, limit),
        TriggerKind::Channel => channel_suggestions(&query, sources, limit),
        TriggerKind::Topic { channel } => topic_suggestions(channel, &query, sources, limit),
        TriggerKind::Emoji => emoji_suggestions(&trigger.query, sources, limit),
    }
}

/// Replaces `text[start..end]` with `insert` and returns the new text and the byte offset
/// just past the insertion. Both offsets are clamped to character boundaries. When `insert`
/// ends with a space and the text after `end` already starts with a space or tab, the extra
/// space is dropped and the caret lands after the existing one. Before a line break the space
/// is dropped too, but the caret stays on the current line.
pub fn replace_range(text: &str, start: usize, end: usize, insert: &str) -> (String, usize) {
    let start = clamp_to_boundary(text, start);
    let end = clamp_to_boundary(text, end).max(start);
    let after = &text[end..];
    let (insert, skip) = match insert.strip_suffix(' ') {
        Some(trimmed) if after.starts_with([' ', '\t']) => (trimmed, 1),
        Some(trimmed) if after.starts_with(['\n', '\r']) => (trimmed, 0),
        _ => (insert, 0),
    };
    let mut out = String::with_capacity(text.len() + insert.len());
    out.push_str(&text[..start]);
    out.push_str(insert);
    out.push_str(after);
    (out, start + insert.len() + skip)
}

/// Splices `suggestion` over `trigger` in `text`. Returns `(new_text, new_caret_byte)`.
pub fn apply_suggestion(text: &str, trigger: &Trigger, suggestion: &Suggestion) -> (String, usize) {
    replace_range(text, trigger.start, trigger.end, &suggestion.insert)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sources() -> AutocompleteSources {
        let users = [
            (8, "Iago"),
            (9, "Cordelia Lear"),
            (10, "Ada Lovelace"),
            (42, "Sam Smith"),
            (43, "sam smith"),
            (50, "Zoë Ångström"),
        ];
        let mut topics = BTreeMap::new();
        topics.insert(
            ChannelId(9),
            vec![
                "mockups".to_owned(),
                "icons".to_owned(),
                "mobile app".to_owned(),
            ],
        );
        AutocompleteSources {
            users: users
                .into_iter()
                .map(|(id, n)| (UserId(id), n.to_owned()))
                .collect(),
            channels: vec![
                (ChannelId(3), "general".to_owned()),
                (ChannelId(9), "design".to_owned()),
                (ChannelId(11), "dev-ops".to_owned()),
            ],
            topics,
            empty_topic: "general chat".to_owned(),
            custom_emoji: vec![CustomEmojiEntry {
                id: "2".to_owned(),
                name: "shipit".to_owned(),
                image_url: None,
            }],
        }
    }

    fn trig(text: &str, caret: usize) -> Trigger {
        match detect_trigger(text, caret) {
            Some(t) => t,
            None => panic!("no trigger in {text:?} at {caret}"),
        }
    }

    /// Detects at the end of `text`, takes the first suggestion, and applies it.
    fn complete(text: &str) -> (String, usize) {
        let trigger = trig(text, text.len());
        let list = suggestions(&trigger, &sources(), 10);
        let Some(first) = list.first() else {
            panic!("no suggestion for {text:?}");
        };
        apply_suggestion(text, &trigger, first)
    }

    fn inserts(text: &str) -> Vec<String> {
        let trigger = trig(text, text.len());
        suggestions(&trigger, &sources(), 10)
            .into_iter()
            .map(|s| s.insert)
            .collect()
    }

    #[test]
    fn mention_inserts_bold_full_name() {
        assert_eq!(
            complete("hi @ada"),
            ("hi @**Ada Lovelace** ".to_owned(), 21)
        );
        assert_eq!(complete("@Cord"), ("@**Cordelia Lear** ".to_owned(), 19));
        // A later word of the name matches too.
        assert_eq!(complete("@love"), ("@**Ada Lovelace** ".to_owned(), 18));
    }

    #[test]
    fn silent_mention_uses_underscore() {
        let t = trig("cc @_ia", 7);
        assert_eq!(t.kind, TriggerKind::Mention { silent: true });
        assert_eq!(t.query, "ia");
        assert_eq!(t.start, 3);
        assert_eq!(complete("cc @_ia"), ("cc @_**Iago** ".to_owned(), 14));
    }

    #[test]
    fn duplicate_names_get_user_id_suffix() {
        assert_eq!(
            inserts("@sam"),
            ["@**Sam Smith|42** ", "@**sam smith|43** "]
        );
        assert_eq!(inserts("@_sam")[0], "@_**Sam Smith|42** ");
    }

    #[test]
    fn wildcards_follow_users_and_match_by_prefix() {
        assert_eq!(inserts("@all"), ["@**all** "]);
        assert_eq!(inserts("@top"), ["@**topic** "]);
        assert_eq!(
            inserts("@st")[0],
            "@**stream** ",
            "prefix beats a substring"
        );
        let everyone = inserts("@");
        assert_eq!(everyone.len(), 10, "limit applies: {everyone:?}");
        assert_eq!(everyone[0], "@**Ada Lovelace** ");
        let all = suggestions(&trig("@", 1), &sources(), 50);
        let tail: Vec<&str> = all.iter().rev().take(5).map(|s| s.label.as_str()).collect();
        assert_eq!(tail, ["topic", "stream", "channel", "everyone", "all"]);
    }

    #[test]
    fn channel_and_topic_links() {
        assert_eq!(complete("see #des"), ("see #**design** ".to_owned(), 16));
        assert_eq!(inserts("#ops"), ["#**dev-ops** "]);
        assert_eq!(
            complete("see #design>mo"),
            ("see #**design>mockups** ".to_owned(), 24)
        );
        // Topic query after `>` may hold spaces and matches inside names.
        assert_eq!(inserts("#Design>app"), ["#**design>mobile app** "]);
        assert_eq!(
            inserts("#design>"),
            [
                "#**design>mockups** ",
                "#**design>icons** ",
                "#**design>mobile app** "
            ]
        );
        let t = trig("#nope>x", 7);
        assert!(suggestions(&t, &sources(), 10).is_empty());
        assert!(detect_trigger("#>x", 3).is_none(), "needs a channel name");
    }

    #[test]
    fn emoji_unicode_and_custom() {
        assert_eq!(complete("nice :tad"), ("nice :tada: ".to_owned(), 12));
        assert_eq!(complete(":ship"), (":shipit: ".to_owned(), 9));
        let t = trig(":thumbs_u", 9);
        let list = suggestions(&t, &sources(), 10);
        assert_eq!(list[0].glyph.as_deref(), Some("\u{1f44d}"));
    }

    #[test]
    fn triggers_need_a_word_boundary() {
        assert!(detect_trigger("a@b", 3).is_none());
        assert!(detect_trigger("mail owner@zune.test", 20).is_none());
        assert!(detect_trigger("C#", 2).is_none());
        assert!(detect_trigger("time: 10", 8).is_none());
        assert!(
            detect_trigger("hi :", 4).is_none(),
            "bare colon stays closed"
        );
        assert!(detect_trigger("smile :)", 8).is_none());
        assert!(detect_trigger("# Heading", 9).is_none(), "heading marker");
        assert!(
            detect_trigger("@**Iago** thanks", 16).is_none(),
            "a finished mention is not reopened"
        );
        assert!(
            detect_trigger("@ia\nnext", 8).is_none(),
            "line break ends it"
        );
        let t = trig("first\n@ia", 9);
        assert_eq!(t.start, 6);
        let t = trig("(\t@ia", 5);
        assert_eq!(t.start, 2);
    }

    #[test]
    fn caret_in_the_middle_replaces_only_up_to_the_caret() {
        let text = "hi @ad and more";
        let t = trig(text, 6);
        assert_eq!((t.start, t.end, t.query.as_str()), (3, 6, "ad"));
        let list = suggestions(&t, &sources(), 10);
        assert_eq!(
            apply_suggestion(text, &t, &list[0]),
            ("hi @**Ada Lovelace** and more".to_owned(), 21)
        );
    }

    #[test]
    fn existing_space_after_the_caret_is_reused() {
        let text = "hi @ia there";
        let t = trig(text, 6);
        let list = suggestions(&t, &sources(), 10);
        let (out, caret) = apply_suggestion(text, &t, &list[0]);
        assert_eq!(out, "hi @**Iago** there");
        assert_eq!(&out[caret..], "there");
    }

    #[test]
    fn completing_before_a_line_break_keeps_the_caret_on_the_line() {
        let text = "hi @ia\nnext";
        let t = trig(text, 6);
        let list = suggestions(&t, &sources(), 10);
        let (out, caret) = apply_suggestion(text, &t, &list[0]);
        assert_eq!(out, "hi @**Iago**\nnext");
        assert_eq!(caret, "hi @**Iago**".len());
        assert_eq!(&out[caret..], "\nnext", "caret stays before the line break");

        let (out, caret) = replace_range("a\tb", 1, 1, "x ");
        assert_eq!((out.as_str(), caret), ("ax\tb", 3), "a tab is reused");
    }

    #[test]
    fn multibyte_text_and_out_of_range_carets_are_safe() {
        // "é" is two bytes; the caret inside it moves back to its start.
        let text = "café @zo";
        let inside_e = 4;
        assert!(!text.is_char_boundary(inside_e));
        assert!(detect_trigger(text, inside_e).is_none());
        assert_eq!(complete(text), ("café @**Zoë Ångström** ".to_owned(), 27));

        let t = trig("über @Zoë", usize::MAX);
        assert_eq!(t.query, "Zoë");
        let list = suggestions(&t, &sources(), 10);
        assert_eq!(list[0].label, "Zoë Ångström");

        let t = trig("日本 :tad", 100);
        assert_eq!(t.start, "日本 ".len());

        // A caret inside a multibyte character of the query itself.
        let text = "@Zoë";
        let mid = text.len() - 1;
        let t = trig(text, mid);
        assert_eq!(t.query, "Zo");

        assert_eq!(replace_range("ab", 5, 9, "x"), ("abx".to_owned(), 3));
        assert_eq!(replace_range("éa", 1, 1, "x"), ("xéa".to_owned(), 1));
        assert_eq!(replace_range("ab", 2, 0, "x "), ("abx ".to_owned(), 4));
        assert!(detect_trigger("", 3).is_none());
    }

    #[test]
    fn names_match_without_their_accents() {
        let mut sources = sources();
        sources.users = [
            (60, "Iván García"),
            (61, "Iva\u{301}n Paz"),
            (62, "Ñandú Pérez"),
        ]
        .into_iter()
        .map(|(id, n)| (UserId(id), n.to_owned()))
        .collect();
        sources.channels = vec![
            (ChannelId(20), "diseno".to_owned()),
            (ChannelId(21), "Diseño".to_owned()),
            (ChannelId(22), "Educación".to_owned()),
        ];
        sources.topics = [
            (ChannelId(20), vec!["plain".to_owned()]),
            (ChannelId(21), vec!["Reunión".to_owned()]),
            (ChannelId(22), vec!["Matrícula".to_owned()]),
        ]
        .into_iter()
        .collect();
        let labels = |text: &str| -> Vec<String> {
            suggestions(&trig(text, text.len()), &sources, 10)
                .into_iter()
                .map(|s| s.label)
                .collect()
        };
        for query in ["@ivan garc", "@iván garc", "@garcia"] {
            assert_eq!(labels(query), ["Iván García"], "{query}");
        }
        assert_eq!(labels("@IVA\u{301}N P"), ["Iva\u{301}n Paz"]);
        assert_eq!(labels("@nandu"), ["Ñandú Pérez"]);
        assert_eq!(labels("#educacion"), ["Educación"]);
        assert_eq!(labels("#educacion>matric"), ["Matrícula"]);
        // Two Channels that differ by an accent stay apart.
        assert_eq!(labels("#diseño>"), ["Reunión"]);
        assert_eq!(labels("#diseno>"), ["plain"]);
    }

    #[test]
    fn names_spelled_as_typed_come_first() {
        let mut sources = sources();
        sources.users = [
            (60, "Ivan Petrov"),
            (61, "Iván García"),
            (62, "Boris Ivan"),
            (63, "Boris Iván"),
        ]
        .into_iter()
        .map(|(id, n)| (UserId(id), n.to_owned()))
        .collect();
        sources.channels = ["diseno", "diseño", "rediseno", "rediseño"]
            .into_iter()
            .zip(20..)
            .map(|(name, id)| (ChannelId(id), name.to_owned()))
            .collect();
        let labels = |text: &str| -> Vec<String> {
            suggestions(&trig(text, text.len()), &sources, 10)
                .into_iter()
                .map(|s| s.label)
                .collect()
        };
        // A prefix that needs folding still comes before a later word that does not.
        assert_eq!(
            labels("@iván"),
            ["Iván García", "Ivan Petrov", "Boris Iván", "Boris Ivan"]
        );
        assert_eq!(
            labels("@ivan"),
            ["Ivan Petrov", "Iván García", "Boris Ivan", "Boris Iván"]
        );
        assert_eq!(
            labels("#diseño"),
            ["diseño", "diseno", "rediseño", "rediseno"]
        );
        assert_eq!(
            labels("#diseno"),
            ["diseno", "diseño", "rediseno", "rediseño"]
        );
    }

    #[test]
    fn debug_omits_query_and_names() {
        let t = trig("#design>secret plan", 19);
        let s = suggestions(&t, &sources(), 1);
        let dbg = format!("{t:?} {s:?} {:?}", sources());
        for leaked in ["secret", "design", "Iago", "mockups", "shipit"] {
            assert!(!dbg.contains(leaked), "{leaked}: {dbg}");
        }
    }
}
