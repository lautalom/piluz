//! What the filter over the sidebar's Channels finds: Channels by name, Topics by name, and Topics
//! of one Channel, as in `#engineering > deploy` or `engineering deploy`.

use crate::fold::{SearchQuery, fold_for_search};
use crate::i18n::Tr;
use crate::state::{ChannelRow, display_topic};

/// The longest text, in bytes, that is tried as a Channel's name before a space. Zulip's names
/// have at most 60 characters, and a pasted page has thousands of spaces.
const MAX_CHANNEL_BYTES: usize = 240;

/// The text read as a Channel and what to find among its Topics.
struct Scope {
    /// `None` when nothing is before the separator: every Channel.
    channel: Option<SearchQuery>,
    /// `None` when nothing is after it: every Topic.
    topic: Option<SearchQuery>,
}

/// The text of the filter, read in every way it can be meant.
pub(crate) struct ChannelFilter {
    /// All of it, as the name of a Channel or a Topic.
    whole: SearchQuery,
    scopes: Vec<Scope>,
    /// It has a ` > ` or ` / `, so it is a Channel and a Topic. Without one, a space may only
    /// separate two words of a name.
    separated: bool,
    /// The folded name before the separator, when a Channel has exactly that name. Only such a
    /// Channel is meant then: `#dev > ` leaves out `devops`.
    exact: Option<String>,
}

/// What a [`ChannelFilter`] finds in a Channel.
pub(crate) struct Found {
    /// The Topics found, by index into the Channel's: those with typos last, otherwise most recent
    /// first. Empty when it is the Channel that was found.
    pub(crate) topics: Vec<usize>,
    /// The text names the Channel and asks for its Topics, all of them.
    pub(crate) all_topics: bool,
    /// Everything found only resembles the text.
    pub(crate) has_typos: bool,
}

/// What `text` looks for, if anything. A `#` before a Channel's name is how it is drawn, not part
/// of it.
pub(crate) fn trimmed(text: &str) -> Option<&str> {
    let text = without_hash(text.trim());
    (!text.is_empty()).then_some(text)
}

fn without_hash(name: &str) -> &str {
    name.trim_start_matches('#').trim_start()
}

/// `text` before and after each `>` or `/` that stands alone. One inside a word is part of a name,
/// as in `CI/CD`.
fn at_separators(text: &str) -> Vec<(&str, &str)> {
    text.char_indices()
        .filter(|(_, c)| matches!(c, '>' | '/'))
        .map(|(at, _)| (&text[..at], &text[at + 1..]))
        .filter(|(before, after)| {
            (before.is_empty() || before.ends_with(char::is_whitespace))
                && (after.is_empty() || after.starts_with(char::is_whitespace))
        })
        .map(|(before, after)| (before.trim_end(), after.trim_start()))
        .filter(|(before, after)| !(before.is_empty() && after.is_empty()))
        .collect()
}

/// `text` before and after each run of spaces.
fn at_spaces(text: &str) -> Vec<(&str, &str)> {
    text.char_indices()
        .take_while(|(at, _)| *at <= MAX_CHANNEL_BYTES)
        .filter(|(_, c)| c.is_whitespace())
        .map(|(at, _)| (&text[..at], text[at..].trim_start()))
        .filter(|(before, _)| !before.ends_with(char::is_whitespace))
        .collect()
}

impl ChannelFilter {
    /// Reads `text`, which names some of `channels`. `None` when it is empty.
    pub(crate) fn new(text: &str, channels: &[ChannelRow]) -> Option<Self> {
        let text = trimmed(text)?;
        let mut parts = at_separators(text);
        let separated = !parts.is_empty();
        let mut exact = None;
        if separated {
            let names: Vec<String> = channels.iter().map(|c| folded_name(&c.name)).collect();
            // The last one, as the name itself can have a separator in it.
            let named = parts.iter().rev().find_map(|&(channel, topic)| {
                let name = fold_for_search(channel);
                names.contains(&name).then_some((name, (channel, topic)))
            });
            if let Some((name, part)) = named {
                exact = Some(name);
                parts = vec![part];
            }
        } else {
            parts = at_spaces(text);
        }
        let query = |text: &str| (!text.is_empty()).then(|| SearchQuery::new(text));
        Some(Self {
            whole: SearchQuery::new(text),
            scopes: parts
                .into_iter()
                .map(|(channel, topic)| Scope {
                    channel: query(channel),
                    topic: query(topic),
                })
                .collect(),
            separated,
            exact,
        })
    }

    /// What of `channel` the filter shows, or `None` to leave the Channel out.
    pub(crate) fn find(&self, tr: Tr, channel: &ChannelRow) -> Option<Found> {
        let by_name = self.match_whole(&channel.name);
        let scopes: Vec<(&Scope, bool)> = if by_name == Some(false) && !self.separated {
            // `release engineering` is this Channel, not the word `engineering` in its Topics.
            Vec::new()
        } else {
            let scopes = self.scopes.iter();
            scopes
                .filter_map(|scope| Some((scope, self.match_channel(scope, channel)?)))
                .collect()
        };
        let whole_channel = scopes.iter().filter(|(scope, _)| scope.topic.is_none());
        if let Some(has_typos) = whole_channel.map(|(_, typos)| *typos).min() {
            return Some(Found {
                topics: Vec::new(),
                all_topics: true,
                has_typos,
            });
        }
        let match_topic = |name: &str| {
            let in_channel = scopes.iter().filter_map(|(scope, typos)| {
                let found = scope.topic.as_ref()?.match_name(name)?;
                Some(*typos || found.has_typos())
            });
            in_channel.chain(self.match_whole(name)).min()
        };
        let (mut topics, mut close) = (Vec::new(), Vec::new());
        for (i, topic) in channel.topics.iter().enumerate() {
            match match_topic(display_topic(tr, &topic.name)) {
                Some(false) => topics.push(i),
                // The Channel has the name that was typed. One of its Topics that is only close to
                // it must not hide the others.
                Some(true) if by_name != Some(false) => close.push(i),
                _ => {}
            }
        }
        if by_name.is_none() && topics.is_empty() && close.is_empty() {
            return None;
        }
        let has_typos = by_name != Some(false) && topics.is_empty();
        topics.append(&mut close);
        Some(Found {
            topics,
            all_topics: false,
            has_typos,
        })
    }

    /// Whether `name` matches all of the text, and if so whether only with typos. With a separator
    /// it has to have the text in it as typed: it is meant as two names.
    fn match_whole(&self, name: &str) -> Option<bool> {
        if self.separated {
            self.whole.contains(name).then_some(false)
        } else {
            Some(self.whole.match_name(name)?.has_typos())
        }
    }

    /// Whether `scope` is about `channel`, and if so whether only with typos.
    fn match_channel(&self, scope: &Scope, channel: &ChannelRow) -> Option<bool> {
        match (&self.exact, &scope.channel) {
            (Some(exact), _) => (folded_name(&channel.name) == *exact).then_some(false),
            (None, Some(query)) => Some(query.match_name(&channel.name)?.has_typos()),
            (None, None) => Some(false),
        }
    }
}

fn folded_name(name: &str) -> String {
    fold_for_search(without_hash(name.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::TopicRow;
    use zmodel::ChannelId;

    fn channel(id: u64, name: &str, topics: &[&str]) -> ChannelRow {
        ChannelRow {
            id: ChannelId(id),
            name: name.to_owned(),
            unread: 0,
            muted: false,
            color: None,
            expanded: true,
            topics: topics
                .iter()
                .map(|name| TopicRow {
                    name: (*name).to_owned(),
                    unread: 0,
                    muted: false,
                    active: false,
                    has_unsent: false,
                })
                .collect(),
        }
    }

    fn organization() -> Vec<ChannelRow> {
        vec![
            channel(1, "engineering", &["deploy pipeline", "CI/CD", "hiring"]),
            channel(2, "release engineering", &["deploy freeze", "notes"]),
            channel(3, "diseño", &["mockups", "deploy previews", ""]),
            channel(4, "web / mobile", &["deploy keys", "Q3 / Q4 plan"]),
            channel(5, "dev", &["deploy to staging"]),
            channel(6, "devops", &["deploy scripts"]),
        ]
    }

    /// What `text` finds: each Channel by number, with its Topics, `*` for a Channel found on its
    /// own, and `**` for one whose Topics are all asked for. A `~` marks one found with typos only.
    fn found(text: &str) -> Vec<String> {
        let channels = organization();
        let Some(filter) = ChannelFilter::new(text, &channels) else {
            return vec!["no filter".to_owned()];
        };
        let tr = Tr::new("en");
        channels
            .iter()
            .filter_map(|c| {
                let found = filter.find(tr, c)?;
                let names = found.topics.iter().map(|&i| c.topics[i].name.as_str());
                let what = match (found.all_topics, found.topics.is_empty()) {
                    (true, _) => "**".to_owned(),
                    (false, true) => "*".to_owned(),
                    (false, false) => names.collect::<Vec<_>>().join(", "),
                };
                let close = if found.has_typos { "~" } else { "" };
                Some(format!("{close}{}: {what}", c.id.0))
            })
            .collect()
    }

    #[test]
    fn nothing_typed_is_no_filter() {
        for text in ["", "  ", "#", " # "] {
            assert_eq!(found(text), ["no filter"], "{text:?}");
        }
    }

    #[test]
    fn a_separator_scopes_the_search_to_the_channels_before_it() {
        for text in [
            "#engineering > deploy",
            "engineering > deploy",
            "#engineering / deploy",
            "engineering / deploy",
            "  #ENGINEERING  >  Deploy ",
        ] {
            assert_eq!(found(text), ["1: deploy pipeline"], "{text:?}");
        }
        // Without an exact name, every Channel that matches.
        assert_eq!(
            found("engineer > deploy"),
            ["1: deploy pipeline", "2: deploy freeze"]
        );
        assert_eq!(found("dev > deploy"), ["5: deploy to staging"]);
        assert_eq!(
            found("devo > deploy"),
            ["~5: deploy to staging", "6: deploy scripts"]
        );
        assert_eq!(found("DISENO > mock"), ["3: mockups"]);
        assert_eq!(found("diseño > general chat"), ["3: "], "the unnamed Topic");
        assert_eq!(found("engineering > mockups"), Vec::<String>::new());
        assert_eq!(found("nowhere > deploy"), Vec::<String>::new());
    }

    #[test]
    fn a_separator_with_nothing_after_it_asks_for_all_topics() {
        for text in ["#engineering > ", "engineering >", "#engineering /"] {
            assert_eq!(found(text), ["1: **"], "{text:?}");
        }
        assert_eq!(found("engineer > "), ["1: **", "2: **"]);
        assert_eq!(found("> hiring"), ["1: hiring"], "in any Channel");
    }

    #[test]
    fn a_separator_in_a_name_still_finds_the_name() {
        assert_eq!(found("#web / mobile"), ["4: *"]);
        assert_eq!(found("#web / mobile > "), ["4: **"]);
        assert_eq!(found("#web / mobile > keys"), ["4: deploy keys"]);
        assert_eq!(found("Q3 / Q4"), ["4: Q3 / Q4 plan"]);
        assert_eq!(found("CI/CD"), ["1: CI/CD"]);
    }

    #[test]
    fn a_space_can_separate_a_channel_from_its_topic() {
        for text in ["#engineering deploy", "engineering deploy"] {
            assert_eq!(
                found(text),
                ["1: deploy pipeline", "2: deploy freeze"],
                "{text:?}"
            );
        }
        assert_eq!(found("release engineering freeze"), ["2: deploy freeze"]);
        assert_eq!(found("engineering deploy pipeline"), ["1: deploy pipeline"]);
    }

    #[test]
    fn a_space_inside_a_name_is_part_of_it() {
        assert_eq!(found("release engineering"), ["2: *"]);
        assert_eq!(found("deploy pipeline"), ["1: deploy pipeline"]);
        assert_eq!(found("pipeline deploy"), ["1: deploy pipeline"]);
    }

    #[test]
    fn typos_are_found_in_channels_topics_and_both() {
        assert_eq!(found("enginering"), ["~1: *", "~2: *"]);
        assert_eq!(found("mokcups"), ["~3: mockups"]);
        assert_eq!(found("devosp > scirpts"), ["~6: deploy scripts"]);
        assert_eq!(
            found("enginering deploy"),
            ["~1: deploy pipeline", "~2: deploy freeze"]
        );
        // Two letters have to be right.
        assert_eq!(found("dw"), Vec::<String>::new());
    }

    #[test]
    fn a_topic_with_a_typo_goes_last_and_hides_no_others() {
        let channels = [channel(1, "design", &["resign", "design review"])];
        let find = |text: &str| {
            let found = ChannelFilter::new(text, &channels)?.find(Tr::new("en"), &channels[0])?;
            Some((found.topics, found.has_typos))
        };
        assert_eq!(find("design"), Some((vec![1], false)));
        assert_eq!(find("design > design"), Some((vec![1, 0], false)));
        assert_eq!(find("design > resing"), Some((vec![0, 1], true)));
        let named_only = [channel(1, "design", &["resign", "roadmap"])];
        let found = ChannelFilter::new("design", &named_only)
            .and_then(|filter| filter.find(Tr::new("en"), &named_only[0]));
        assert!(found.is_some_and(|found| found.topics.is_empty() && !found.has_typos));
    }

    #[test]
    fn a_pasted_page_is_not_read_word_by_word() {
        let page = "word ".repeat(50_000);
        let filter = ChannelFilter::new(&page, &[]);
        assert!(filter.is_some_and(|filter| filter.scopes.len() <= MAX_CHANNEL_BYTES / 5 + 1));
    }
}
