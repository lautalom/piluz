//! Search box parsing: Zulip search operators to narrow terms for the server, and to a filter and
//! an FTS5 query for the local SQLite cache.

use std::collections::BTreeSet;
use std::fmt;

use zapi::NarrowTerm;

use crate::{AccountState, ChannelId, ConversationKey, UserId, VisibilityPolicy};

/// The flags of a message that mentions the user, one of their groups, or everyone.
const MENTION_FLAGS: &[&str] = &[
    "mentioned",
    "wildcard_mentioned",
    "stream_wildcard_mentioned",
    "topic_wildcard_mentioned",
];

/// What Zulip calls the Topic with an empty name.
const GENERAL_CHAT: &str = "general chat";

/// A parsed search box query.
///
/// `terms` holds the narrow for `GET /messages`, ending with a `search` term when the query
/// has free text. The other fields say the same to the local cache: `fts_query` is the free text
/// as an FTS5 `MATCH` expression, or `None` without a plain word. `fts_excluded` is then the
/// `MATCH` expression of the negated words, which FTS5 cannot search for on their own. `filter`
/// holds the operators. `ignored_operators` says that the cache cannot tell what some of them
/// match, as with `sender:` and an email address, so `filter` leaves those out.
///
/// `Debug` prints counts and lengths only.
#[derive(Clone, Default, PartialEq)]
pub struct ParsedSearch {
    pub terms: Vec<NarrowTerm>,
    pub fts_query: Option<String>,
    pub fts_excluded: Option<String>,
    pub filter: LocalFilter,
    pub ignored_operators: bool,
    /// Positions in `terms` of the ones that name a Channel or user the Account does not have.
    absent: Vec<usize>,
}

impl ParsedSearch {
    /// Whether there is anything to look for in the local cache. Without words and operators that
    /// it understands, every cached message would match.
    pub fn searches_cache(&self) -> bool {
        self.fts_query.is_some() || self.fts_excluded.is_some() || !self.filter.is_empty()
    }

    /// The narrow for one of several Organizations that get the same query, or `None` when it asks
    /// for a Channel or user that this one does not have: the server would refuse it, and nothing
    /// there matches. Leaving such a Channel or user out with `-` leaves nothing out, so that term
    /// is dropped.
    pub fn cross_org_terms(&self) -> Option<Vec<NarrowTerm>> {
        let is_absent = |i: usize| self.absent.contains(&i);
        let terms = || self.terms.iter().enumerate();
        (!terms().any(|(i, t)| is_absent(i) && !t.negated)).then(|| {
            terms()
                .filter(|(i, _)| !is_absent(*i))
                .map(|(_, t)| t.clone())
                .collect()
        })
    }
}

impl fmt::Debug for ParsedSearch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ParsedSearch")
            .field("terms_len", &self.terms.len())
            .field("fts_query_len", &self.fts_query.as_ref().map(String::len))
            .field(
                "fts_excluded_len",
                &self.fts_excluded.as_ref().map(String::len),
            )
            .field("filter", &self.filter)
            .field("ignored_operators", &self.ignored_operators)
            .finish_non_exhaustive()
    }
}

/// What a cached row says about its message, for [`LocalFilter::matches`].
pub struct CachedMessage<'a> {
    pub conversation: &'a ConversationKey,
    pub sender_id: UserId,
    pub sender_name: &'a str,
    pub flags: &'a [String],
    pub content_html: &'a str,
    pub has_reactions: bool,
}

/// The operators of a query as tests on a cached message. IDs in it are those of the Account the
/// query was parsed for. `Debug` prints the number of tests only.
#[derive(Clone, Default, PartialEq)]
pub struct LocalFilter {
    tests: Vec<LocalTest>,
}

impl fmt::Debug for LocalFilter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "LocalFilter({})", self.tests.len())
    }
}

#[derive(Clone, PartialEq)]
struct LocalTest {
    negated: bool,
    operand: LocalOperand,
}

#[derive(Clone, PartialEq)]
enum LocalOperand {
    /// Any of these Channels; none when no Channel has the name.
    Channel(Vec<ChannelId>),
    /// A lowercased Topic name.
    Topic(String),
    /// Any of these users, or the lowercased name on the message.
    Sender {
        ids: Vec<UserId>,
        name: Option<String>,
    },
    /// The Direct Message of `me` with one user out of each set.
    Dm {
        me: UserId,
        others: Vec<BTreeSet<UserId>>,
    },
    Direct,
    Starred,
    Unread,
    Mentioned,
    Alerted,
    Followed,
    Muted,
    Link,
    Image,
    Attachment,
    Reaction,
}

/// A condition that every message a [`LocalFilter`] accepts meets, simple enough for SQL to drop
/// other rows before they are decoded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowCondition {
    /// In one of these Channels.
    Channel(Vec<ChannelId>),
    /// From one of these users.
    Sender(Vec<UserId>),
    /// In this Conversation.
    Conversation(ConversationKey),
    /// A Direct Message, or with `false` a Channel message.
    Direct(bool),
    /// Has this flag, or with `false` lacks it.
    Flag(&'static str, bool),
    /// Has reactions, or with `false` has none.
    Reactions(bool),
    /// Has this text in its HTML.
    Html(&'static str),
}

impl LocalFilter {
    pub fn is_empty(&self) -> bool {
        self.tests.is_empty()
    }

    /// Whether `message` of `acct` passes every operator. `acct` supplies the mute and follow
    /// settings, which change without the query.
    pub fn matches(&self, acct: &AccountState, message: &CachedMessage<'_>) -> bool {
        self.tests
            .iter()
            .all(|t| t.operand.matches(acct, message) != t.negated)
    }

    /// Conditions that the accepted messages have in common. They are necessary and not
    /// sufficient: [`matches`](Self::matches) still decides.
    pub fn row_conditions(&self) -> Vec<RowCondition> {
        self.tests
            .iter()
            .filter_map(|t| t.operand.row_condition(t.negated))
            .collect()
    }
}

impl LocalOperand {
    fn matches(&self, acct: &AccountState, m: &CachedMessage<'_>) -> bool {
        let flag = |name: &str| m.flags.iter().any(|f| f == name);
        let topic = match m.conversation {
            ConversationKey::ChannelTopic { channel_id, topic } => Some((*channel_id, topic)),
            ConversationKey::DirectMessage(_) => None,
        };
        match self {
            Self::Channel(ids) => topic.is_some_and(|(channel, _)| ids.contains(&channel)),
            Self::Topic(wanted) => topic.is_some_and(|(_, topic)| {
                topic.to_lowercase() == *wanted
                    // The name Zulip shows for the Topic without one.
                    || topic.is_empty() && wanted == GENERAL_CHAT
            }),
            Self::Sender { ids, name } => {
                ids.contains(&m.sender_id)
                    || name
                        .as_ref()
                        .is_some_and(|name| m.sender_name.to_lowercase() == *name)
            }
            Self::Dm { me, others } => match m.conversation {
                ConversationKey::DirectMessage(users) if others.is_empty() => users == &[*me],
                ConversationKey::DirectMessage(users) => {
                    others.iter().all(|c| users.iter().any(|u| c.contains(u)))
                        && users
                            .iter()
                            .all(|u| u == me || others.iter().any(|c| c.contains(u)))
                }
                ConversationKey::ChannelTopic { .. } => false,
            },
            Self::Direct => topic.is_none(),
            Self::Starred => flag("starred"),
            Self::Unread => !flag("read"),
            Self::Mentioned => MENTION_FLAGS.iter().any(|name| flag(name)),
            Self::Alerted => flag("has_alert_word"),
            Self::Followed => topic.is_some_and(|(channel, topic)| {
                acct.unread.topic_policy(channel, topic) == VisibilityPolicy::Followed
            }),
            Self::Muted => {
                topic.is_some_and(|(channel, topic)| acct.unread.is_topic_muted(channel, topic))
            }
            Self::Link => zrender::content_features(m.content_html).link,
            Self::Image => zrender::content_features(m.content_html).image,
            Self::Attachment => zrender::content_features(m.content_html).attachment,
            Self::Reaction => m.has_reactions,
        }
    }

    fn row_condition(&self, negated: bool) -> Option<RowCondition> {
        Some(match self {
            Self::Direct => RowCondition::Direct(!negated),
            Self::Starred => RowCondition::Flag("starred", !negated),
            Self::Unread => RowCondition::Flag("read", negated),
            Self::Alerted => RowCondition::Flag("has_alert_word", !negated),
            Self::Reaction => RowCondition::Reactions(!negated),
            _ if negated => return None,
            Self::Channel(ids) => RowCondition::Channel(ids.clone()),
            Self::Sender { ids, name: None } => RowCondition::Sender(ids.clone()),
            Self::Dm { me, others } => {
                let mut users = vec![*me];
                for candidates in others {
                    let [only] = candidates.iter().copied().collect::<Vec<_>>()[..] else {
                        return Some(RowCondition::Direct(true));
                    };
                    users.push(only);
                }
                RowCondition::Conversation(ConversationKey::direct_message(users))
            }
            Self::Topic(_) | Self::Followed | Self::Muted => RowCondition::Direct(false),
            Self::Link => RowCondition::Html("<a"),
            Self::Image => RowCondition::Html("<img"),
            Self::Attachment => RowCondition::Html("user_uploads/"),
            Self::Sender { .. } | Self::Mentioned => return None,
        })
    }
}

/// One whitespace-separated piece of the query.
#[derive(Debug, PartialEq, Eq)]
struct Token {
    /// A leading `-` that was not the whole token.
    negated: bool,
    /// The text before the first `:` outside quotes, if any.
    operator: Option<String>,
    value: String,
    /// Whether any part of the value was in double quotes.
    quoted: bool,
}

impl Token {
    /// The token as free text, without a leading `-`: a quoted phrase's contents, or the
    /// token as typed with its `operator:` prefix restored.
    fn text(&self) -> String {
        if self.quoted && self.operator.is_none() {
            return self.value.clone();
        }
        let mut out = String::new();
        if let Some(op) = &self.operator {
            out.push_str(op);
            out.push(':');
        }
        out.push_str(&self.value);
        out
    }
}

/// Splits `input` on whitespace outside double quotes. Inside quotes, `\"` and `\\` stand
/// for `"` and `\`. An unclosed quote runs to the end of the input.
fn tokenize(input: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut chars = input.chars().peekable();
    loop {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        let Some(&first) = chars.peek() else {
            break;
        };
        let mut token = Token {
            negated: false,
            operator: None,
            value: String::new(),
            quoted: false,
        };
        if first == '-' {
            chars.next();
            if chars.peek().is_none_or(|c| c.is_whitespace()) {
                token.value.push('-');
                tokens.push(token);
                continue;
            }
            token.negated = true;
        }
        let mut in_quote = false;
        while let Some(c) = chars.next() {
            if in_quote {
                match c {
                    '\\' => match chars.next_if(|n| *n == '"' || *n == '\\') {
                        Some(escaped) => token.value.push(escaped),
                        None => token.value.push('\\'),
                    },
                    '"' => in_quote = false,
                    _ => token.value.push(c),
                }
                continue;
            }
            match c {
                c if c.is_whitespace() => break,
                '"' => {
                    in_quote = true;
                    token.quoted = true;
                }
                ':' if token.operator.is_none() && !token.quoted && !token.value.is_empty() => {
                    token.operator = Some(std::mem::take(&mut token.value));
                }
                _ => token.value.push(c),
            }
        }
        tokens.push(token);
    }
    tokens
}

/// The user with this numeric ID or this full name (case-insensitive, only if unique). A name
/// shared with an inactive user means the active one.
fn resolve_user(acct: &AccountState, value: &str) -> Option<UserId> {
    let value = value.trim();
    if let Ok(id) = value.parse::<u64>() {
        return Some(UserId(id));
    }
    if value.eq_ignore_ascii_case("me") {
        return acct.user_id;
    }
    let wanted = value.to_lowercase();
    let matches: Vec<_> = acct
        .users
        .values()
        .filter(|u| u.full_name.to_lowercase() == wanted)
        .collect();
    let mut active = matches.iter().filter(|u| u.is_active);
    match (active.next(), active.next(), matches.as_slice()) {
        (Some(user), None, _) => Some(user.id),
        (None, _, [user]) => Some(user.id),
        _ => None,
    }
}

/// Whether `value` reads as an email address. The Account knows its users by name and ID only, so
/// it cannot tell whose address it is.
fn is_email(value: &str) -> bool {
    value.contains('@') && !value.trim().contains(char::is_whitespace)
}

/// The users `value` can mean: the one [`resolve_user`] finds, else everyone with that full name.
/// `None` when only the server can tell.
fn user_candidates(acct: &AccountState, value: &str) -> Option<BTreeSet<UserId>> {
    if let Some(id) = resolve_user(acct, value) {
        return Some(BTreeSet::from([id]));
    }
    let wanted = value.trim().to_lowercase();
    let named: BTreeSet<UserId> = acct
        .users
        .values()
        .filter(|u| u.full_name.to_lowercase() == wanted)
        .map(|u| u.id)
        .collect();
    (!named.is_empty() || !is_email(value) && wanted != "me").then_some(named)
}

/// One `operator:value` token, for the server and for the cache.
struct Operator {
    term: NarrowTerm,
    /// `None` when the cache cannot tell what the operator matches.
    local: Option<LocalOperand>,
    /// It names a Channel or user that the Account does not have.
    absent: bool,
}

impl Operator {
    fn new(term: NarrowTerm, local: LocalOperand) -> Self {
        Self {
            term,
            local: Some(local),
            absent: false,
        }
    }
}

fn channel_operator(acct: &AccountState, value: &str) -> Operator {
    let wanted = value.trim().to_lowercase();
    let named = || {
        acct.channels
            .values()
            .filter(|c| c.name.to_lowercase() == wanted)
    };
    if let Some(c) = named().find(|c| c.subscribed) {
        return Operator::new(
            NarrowTerm::channel(c.id.0),
            LocalOperand::Channel(vec![c.id]),
        );
    }
    let ids: Vec<ChannelId> = named().map(|c| c.id).collect();
    if let ([], Ok(id)) = (&ids[..], wanted.parse().map(ChannelId)) {
        let known = acct.channels.contains_key(&id);
        return Operator {
            term: if known {
                NarrowTerm::channel(id.0)
            } else {
                NarrowTerm::channel_name(value)
            },
            local: Some(LocalOperand::Channel(vec![id])),
            absent: !known && !acct.channels.is_empty(),
        };
    }
    Operator {
        term: NarrowTerm::channel_name(value),
        absent: ids.is_empty() && !acct.channels.is_empty(),
        local: Some(LocalOperand::Channel(ids)),
    }
}

/// Whether nobody among `candidates` is a user the Account knows. Without a list of users there is
/// no telling.
fn nobody_known(acct: &AccountState, candidates: &BTreeSet<UserId>) -> bool {
    let known = |id: &UserId| acct.users.contains_key(id) || acct.user_id == Some(*id);
    !acct.users.is_empty() && !candidates.iter().any(known)
}

fn sender_operator(acct: &AccountState, value: &str) -> Operator {
    let resolved = resolve_user(acct, value);
    let candidates = user_candidates(acct, value);
    Operator {
        term: match resolved {
            Some(id) => NarrowTerm::sender_id(id.0),
            None => NarrowTerm::sender_email(value),
        },
        absent: candidates.as_ref().is_some_and(|c| nobody_known(acct, c)),
        local: candidates.map(|ids| LocalOperand::Sender {
            ids: ids.into_iter().collect(),
            // The sender may have left, or been renamed since the message was cached.
            name: resolved.is_none().then(|| value.trim().to_lowercase()),
        }),
    }
}

fn dm_operator(acct: &AccountState, value: &str) -> Operator {
    let names = || value.split(',').filter(|s| !s.trim().is_empty());
    let ids: Option<Vec<u64>> = names()
        .map(|s| resolve_user(acct, s).map(|u| u.0))
        .collect();
    let term = match ids {
        Some(mut ids) if !ids.is_empty() => {
            ids.sort_unstable();
            ids.dedup();
            // The narrow names the other participants; the user alone is a self-DM.
            if let Some(me) = acct.user_id.filter(|_| ids.len() > 1) {
                ids.retain(|id| *id != me.0);
            }
            NarrowTerm::dm(&ids)
        }
        // Comma-separated emails, which the server also accepts.
        _ => NarrowTerm::new("dm", value),
    };
    let candidates: Option<Vec<BTreeSet<UserId>>> =
        names().map(|s| user_candidates(acct, s)).collect();
    let absent = candidates
        .iter()
        .flatten()
        .any(|users| nobody_known(acct, users));
    let local = candidates
        .filter(|c| !c.is_empty())
        .zip(acct.user_id)
        .map(|(mut others, me)| {
            others.retain(|users| *users != BTreeSet::from([me]));
            LocalOperand::Dm { me, others }
        });
    Operator {
        term,
        local,
        absent,
    }
}

/// One `operator:value` token, or `None` when the operator or operand is not supported and the
/// token should be searched as text.
fn parse_operator(acct: &AccountState, operator: &str, value: &str) -> Option<Operator> {
    let lowered = value.trim().to_lowercase();
    Some(match operator.to_lowercase().as_str() {
        "channel" | "stream" => channel_operator(acct, value),
        "topic" => Operator::new(NarrowTerm::topic(value), LocalOperand::Topic(lowered)),
        "sender" | "from" => sender_operator(acct, value),
        "dm" => dm_operator(acct, value),
        "is" => {
            let local = match lowered.as_str() {
                "starred" => LocalOperand::Starred,
                "mentioned" => LocalOperand::Mentioned,
                "unread" => LocalOperand::Unread,
                "dm" | "private" => LocalOperand::Direct,
                "alerted" => LocalOperand::Alerted,
                "followed" => LocalOperand::Followed,
                "muted" => LocalOperand::Muted,
                _ => return None,
            };
            Operator::new(NarrowTerm::is(lowered), local)
        }
        "has" => {
            let local = match lowered.as_str() {
                "link" => LocalOperand::Link,
                "image" => LocalOperand::Image,
                "attachment" => LocalOperand::Attachment,
                "reaction" => LocalOperand::Reaction,
                _ => return None,
            };
            Operator::new(NarrowTerm::has(lowered), local)
        }
        _ => return None,
    })
}

fn strip_control(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect()
}

/// `s` as one FTS5 string: double-quoted with inner quotes doubled, so FTS5 reads it as a
/// literal phrase whatever it contains.
fn fts5_string(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

/// Parses a search box query.
///
/// Recognised operators (case-insensitive, optionally negated with a leading `-`):
/// `channel:`/`stream:`, `topic:`, `sender:`, `dm:`, `is:`, and `has:`. Values may be
/// double-quoted, as in `channel:"my chan"`. Channel names resolve to subscribed Channel IDs
/// and user names to user IDs where `acct` knows them. Every Organization has its own, so parse the
/// query again for each Account.
///
/// Every other word and quoted phrase is free text. Together they become one `search` term
/// for the server, and each word or phrase negated with a leading `-` becomes a negated
/// `search` term of its own. The FTS5 query quotes every word and phrase as a string, so no
/// input can produce an FTS5 syntax error, and appends `NOT "phrase"` for each negated one.
/// FTS5 cannot match on negations alone, so without a plain word `fts_query` is `None` and the
/// negated ones go to `fts_excluded`.
pub fn parse_search_query(input: &str, acct: &AccountState) -> ParsedSearch {
    let mut terms = Vec::new();
    let mut server_words: Vec<String> = Vec::new();
    let mut fts_words: Vec<String> = Vec::new();
    let mut negated_terms: Vec<NarrowTerm> = Vec::new();
    let mut fts_negated: Vec<String> = Vec::new();
    let mut filter = LocalFilter::default();
    let mut ignored_operators = false;
    let mut absent = Vec::new();
    for token in tokenize(input) {
        if let Some(operator) = &token.operator {
            let value = strip_control(&token.value);
            if value.trim().is_empty() {
                continue;
            }
            if let Some(op) = parse_operator(acct, operator, &value) {
                match op.local {
                    Some(operand) => filter.tests.push(LocalTest {
                        negated: token.negated,
                        operand,
                    }),
                    None => ignored_operators = true,
                }
                if op.absent {
                    absent.push(terms.len());
                }
                terms.push(if token.negated {
                    op.term.negated()
                } else {
                    op.term
                });
                continue;
            }
        }
        let text = strip_control(&token.text());
        if text.trim().is_empty() {
            continue;
        }
        let server_word = if token.quoted {
            format!("\"{}\"", text.replace('"', ""))
        } else {
            text.clone()
        };
        if token.negated {
            negated_terms.push(NarrowTerm::search(server_word).negated());
            fts_negated.push(fts5_string(&text));
        } else {
            server_words.push(server_word);
            fts_words.push(fts5_string(&text));
        }
    }
    let (fts_query, fts_excluded) = if fts_words.is_empty() {
        let excluded = (!fts_negated.is_empty()).then(|| fts_negated.join(" OR "));
        (None, excluded)
    } else {
        fts_words.extend(fts_negated.iter().map(|word| format!("NOT {word}")));
        (Some(fts_words.join(" ")), None)
    };
    if !server_words.is_empty() {
        terms.push(NarrowTerm::search(server_words.join(" ")));
    }
    terms.extend(negated_terms);
    ParsedSearch {
        terms,
        fts_query,
        fts_excluded,
        filter,
        ignored_operators,
        absent,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AccountId, ChannelId, ChannelSummary, UserSummary};

    fn acct() -> AccountState {
        let mut acct = AccountState::new(AccountId("a".to_owned()), "https://chat.zune.test");
        acct.user_id = Some(UserId(1));
        for (id, name, subscribed) in [
            (9, "My Chan", true),
            (10, "offtopic", true),
            (11, "Archive", false),
        ] {
            acct.channels.insert(
                ChannelId(id),
                ChannelSummary {
                    id: ChannelId(id),
                    name: name.to_owned(),
                    subscribed,
                    muted: false,
                    pinned: false,
                    color: None,
                    description: String::new(),
                    invite_only: false,
                },
            );
        }
        for (id, name, is_active) in [
            (1, "Me Myself", true),
            (5, "Alice Smith", true),
            (6, "Bob", true),
            (7, "Bob", true),
            (8, "Alice Smith", false),
            (12, "Gone User", false),
        ] {
            acct.users.insert(
                UserId(id),
                UserSummary {
                    id: UserId(id),
                    full_name: name.to_owned(),
                    is_bot: false,
                    is_active,
                    avatar_url: None,
                },
            );
        }
        acct
    }

    #[test]
    fn inactive_users_resolve_unless_an_active_user_has_the_name() {
        let acct = acct();
        assert_eq!(resolve_user(&acct, "alice smith"), Some(UserId(5)));
        assert_eq!(resolve_user(&acct, "Gone User"), Some(UserId(12)));
        assert_eq!(resolve_user(&acct, "Bob"), None);
        assert_eq!(resolve_user(&acct, "Nobody"), None);
    }

    fn parse(input: &str) -> ParsedSearch {
        parse_search_query(input, &acct())
    }

    #[test]
    fn tokenizer_respects_quotes_and_escapes() {
        let tokens = tokenize(r#"channel:"my chan" "say \"hi\" \\ now" plain"#);
        assert_eq!(tokens.len(), 3);
        assert_eq!(tokens[0].operator.as_deref(), Some("channel"));
        assert_eq!(tokens[0].value, "my chan");
        assert_eq!(tokens[1].value, r#"say "hi" \ now"#);
        assert!(tokens[1].quoted && tokens[1].operator.is_none());
        assert_eq!(tokens[2].value, "plain");
    }

    #[test]
    fn unclosed_quotes_and_stray_characters_do_not_panic() {
        for input in [
            "\"",
            "topic:\"release",
            "-",
            "- -",
            ":",
            "::x",
            "\"\\",
            "a\"b\"c",
            "-\"neg phrase",
            "\u{0}\u{7}",
        ] {
            let parsed = parse(input);
            if let Some(q) = &parsed.fts_query {
                assert!(!q.chars().any(char::is_control), "{input:?} -> {q:?}");
            }
        }
        let parsed = parse("topic:\"release notes");
        assert_eq!(parsed.terms, vec![NarrowTerm::topic("release notes")]);
        assert_eq!(parsed.fts_query, None);
    }

    #[test]
    fn channel_names_resolve_case_insensitively_to_subscribed_ids() {
        assert_eq!(
            parse("channel:\"my chan\"").terms,
            vec![NarrowTerm::channel(9)]
        );
        assert_eq!(
            parse("STREAM:OFFTOPIC").terms,
            vec![NarrowTerm::channel(10)]
        );
        // Not subscribed, or unknown: sent by name.
        assert_eq!(
            parse("channel:archive").terms,
            vec![NarrowTerm::channel_name("archive")]
        );
        assert_eq!(
            parse("channel:nowhere").terms,
            vec![NarrowTerm::channel_name("nowhere")]
        );
    }

    #[test]
    fn negation_applies_to_operators() {
        assert_eq!(
            parse("-is:muted -channel:offtopic -topic:spam").terms,
            vec![
                NarrowTerm::is("muted").negated(),
                NarrowTerm::channel(10).negated(),
                NarrowTerm::topic("spam").negated(),
            ]
        );
    }

    #[test]
    fn sender_resolves_unique_names_and_ids_else_email() {
        assert_eq!(
            parse("sender:\"alice smith\"").terms,
            vec![NarrowTerm::sender_id(5)]
        );
        assert_eq!(parse("sender:42").terms, vec![NarrowTerm::sender_id(42)]);
        assert_eq!(parse("sender:me").terms, vec![NarrowTerm::sender_id(1)]);
        // Two users are called Bob.
        assert_eq!(
            parse("sender:bob").terms,
            vec![NarrowTerm::sender_email("bob")]
        );
    }

    #[test]
    fn operator_values_strip_control_chars_and_dm_normalizes_duplicates() {
        let mut a = acct();
        a.user_id = Some(UserId(1));
        for input in ["topic:\"a\nb\"", "channel:\"eng\0\""] {
            let parsed = parse_search_query(input, &a);
            for term in &parsed.terms {
                if let Some(s) = term.operand.as_str() {
                    assert!(
                        !s.chars().any(char::is_control),
                        "{input:?} leaked control char in {term:?}"
                    );
                }
            }
        }
        assert_eq!(
            parse_search_query("dm:me,me", &a).terms,
            vec![NarrowTerm::dm(&[1])]
        );
        assert_eq!(
            parse_search_query("dm:1", &a).terms,
            vec![NarrowTerm::dm(&[1])]
        );
        assert_eq!(
            parse_search_query("dm:5,5", &a).terms,
            vec![NarrowTerm::dm(&[5])]
        );
        assert_eq!(
            parse_search_query("dm:5,", &a).terms,
            vec![NarrowTerm::dm(&[5])]
        );
        assert_eq!(
            parse("sender:x@y.test").terms,
            vec![NarrowTerm::sender_email("x@y.test")]
        );
    }

    #[test]
    fn dm_resolves_when_every_participant_does() {
        assert_eq!(
            parse("dm:\"Alice Smith\",3").terms,
            vec![NarrowTerm::dm(&[3, 5])]
        );
        assert_eq!(
            parse("dm:alice@y.test,3").terms,
            vec![NarrowTerm::new("dm", "alice@y.test,3")]
        );
    }

    #[test]
    fn dm_leaves_out_the_user_except_for_a_self_dm() {
        assert_eq!(
            parse("dm:me,\"alice smith\"").terms,
            vec![NarrowTerm::dm(&[5])]
        );
        assert_eq!(parse("dm:1,5,6").terms, vec![NarrowTerm::dm(&[5, 6])]);
        assert_eq!(parse("dm:me").terms, vec![NarrowTerm::dm(&[1])]);
    }

    #[test]
    fn negated_free_text_becomes_negated_search_terms() {
        let parsed = parse("deploy -\"exact phrase\" -noise is:starred");
        assert_eq!(
            parsed.terms,
            vec![
                NarrowTerm::is("starred"),
                NarrowTerm::search("deploy"),
                NarrowTerm::search("\"exact phrase\"").negated(),
                NarrowTerm::search("noise").negated(),
            ]
        );
        assert_eq!(
            parsed.fts_query.as_deref(),
            Some("\"deploy\" NOT \"exact phrase\" NOT \"noise\"")
        );
        // FTS5 cannot match on a negation alone.
        let parsed = parse("-\"exact phrase\"");
        assert_eq!(
            parsed.terms,
            vec![NarrowTerm::search("\"exact phrase\"").negated()]
        );
        assert_eq!(parsed.fts_query, None);
        // An unknown operator keeps its prefix as text.
        assert_eq!(
            parse("-foo:bar").terms,
            vec![NarrowTerm::search("foo:bar").negated()]
        );
    }

    #[test]
    fn is_and_has_pass_known_operands_lowercased() {
        assert_eq!(
            parse("IS:Starred has:LINK is:mentioned has:reaction").terms,
            vec![
                NarrowTerm::is("starred"),
                NarrowTerm::has("link"),
                NarrowTerm::is("mentioned"),
                NarrowTerm::has("reaction"),
            ]
        );
        // Unknown operands and operators fall back to free text.
        let parsed = parse("is:bogus foo:bar");
        assert_eq!(parsed.terms, vec![NarrowTerm::search("is:bogus foo:bar")]);
        assert_eq!(
            parsed.fts_query.as_deref(),
            Some("\"is:bogus\" \"foo:bar\"")
        );
    }

    #[test]
    fn free_text_becomes_search_term_and_fts5_query() {
        let parsed = parse("topic:\"release notes\" deploy \"exact phrase\" is:unread");
        assert_eq!(
            parsed.terms,
            vec![
                NarrowTerm::topic("release notes"),
                NarrowTerm::is("unread"),
                NarrowTerm::search("deploy \"exact phrase\""),
            ]
        );
        assert_eq!(
            parsed.fts_query.as_deref(),
            Some("\"deploy\" \"exact phrase\"")
        );
        assert_eq!(parse("").fts_query, None);
        assert_eq!(parse("   ").terms, Vec::new());
    }

    #[test]
    fn fts5_operators_and_quotes_are_neutralised() {
        let parsed = parse(r#"NEAR(a b) OR x* "she said \"no\"" col:val^ a"b"#);
        assert_eq!(
            parsed.fts_query.as_deref(),
            Some(r#""NEAR(a" "b)" "OR" "x*" "she said ""no""" "col:val^" "ab""#)
        );
        // Control characters are dropped from both queries.
        let parsed = parse("ta\u{1}b");
        assert_eq!(parsed.fts_query.as_deref(), Some("\"tab\""));
        assert_eq!(parsed.terms, vec![NarrowTerm::search("tab")]);
    }

    #[test]
    fn debug_prints_lengths_only() {
        let parsed = parse("sender:owner@zune.test swordfish");
        let out = format!("{parsed:?}");
        assert_eq!(
            out,
            "ParsedSearch { terms_len: 2, fts_query_len: Some(11), fts_excluded_len: None, \
             filter: LocalFilter(0), ignored_operators: true, .. }"
        );
    }

    /// Only an operator that the cache cannot tell the meaning of is reported as ignored.
    #[test]
    fn ignored_operators_are_the_ones_the_cache_cannot_apply() {
        for (query, ignored, searches) in [
            ("walrus", false, true),
            ("channel:plans walrus", false, true),
            ("walrus -sender:nobody", false, true),
            ("is:starred", false, true),
            ("-topic:\"release notes\"", false, true),
            ("-walrus", false, true),
            // Searched as text, so nothing is left out.
            ("is:bogus foo:bar", false, true),
            // An operator without a value is dropped from both searches.
            ("channel: walrus", false, true),
            ("channel:", false, false),
            ("", false, false),
            // The Account knows no email addresses.
            ("sender:x@y.test", true, false),
            ("-from:x@y.test walrus", true, true),
            ("dm:x@y.test,5", true, false),
            ("dm:x@y.test is:unread", true, true),
        ] {
            let parsed = parse(query);
            assert_eq!(parsed.ignored_operators, ignored, "{query:?}");
            assert_eq!(parsed.searches_cache(), searches, "{query:?}");
        }
        // Nor who "me" is before the first sign-in.
        let mut nobody = acct();
        nobody.user_id = None;
        for query in ["sender:me", "dm:5"] {
            assert!(
                parse_search_query(query, &nobody).ignored_operators,
                "{query}"
            );
        }
    }

    struct Row {
        conversation: ConversationKey,
        sender: (u64, &'static str),
        flags: Vec<String>,
        html: &'static str,
        has_reactions: bool,
    }

    /// Message 1 of the tests: a read one from Alice in "My Chan".
    fn row() -> Row {
        Row {
            conversation: ConversationKey::channel_topic(ChannelId(9), "Release Notes"),
            sender: (5, "Alice Smith"),
            flags: vec!["read".to_owned()],
            html: "<p>hi</p>",
            has_reactions: false,
        }
    }

    fn dm_row(users: &[u64]) -> Row {
        Row {
            conversation: ConversationKey::direct_message(users.iter().copied().map(UserId)),
            ..row()
        }
    }

    fn flagged(flags: &[&str]) -> Row {
        Row {
            flags: flags.iter().map(|f| (*f).to_owned()).collect(),
            ..row()
        }
    }

    /// Whether `row` meets a condition, as the SQL of `zstore` has it.
    fn meets(condition: &RowCondition, row: &Row) -> bool {
        match condition {
            RowCondition::Channel(ids) => matches!(&row.conversation,
                ConversationKey::ChannelTopic { channel_id, .. } if ids.contains(channel_id)),
            RowCondition::Sender(ids) => ids.contains(&UserId(row.sender.0)),
            RowCondition::Conversation(key) => *key == row.conversation,
            RowCondition::Direct(direct) => {
                matches!(row.conversation, ConversationKey::DirectMessage(_)) == *direct
            }
            RowCondition::Flag(name, set) => row.flags.iter().any(|f| f == name) == *set,
            RowCondition::Reactions(some) => row.has_reactions == *some,
            RowCondition::Html(text) => row.html.contains(text),
        }
    }

    /// Asserts whether the filter of `query` accepts `row`, and that `-` in front of a single
    /// operator turns that around. Every accepted row has to meet the row conditions.
    fn check(acct: &AccountState, query: &str, row: &Row, expected: bool) {
        for (query, expected) in [
            (query.to_owned(), expected),
            (format!("-{query}"), !expected),
        ] {
            let filter = parse_search_query(&query, acct).filter;
            assert!(!filter.is_empty(), "{query}");
            let message = CachedMessage {
                conversation: &row.conversation,
                sender_id: UserId(row.sender.0),
                sender_name: row.sender.1,
                flags: &row.flags,
                content_html: row.html,
                has_reactions: row.has_reactions,
            };
            let matched = filter.matches(acct, &message);
            assert_eq!(matched, expected, "{query} in {:?}", row.conversation);
            if matched {
                for condition in filter.row_conditions() {
                    assert!(meets(&condition, row), "{query}: {condition:?}");
                }
            }
        }
    }

    #[test]
    fn channels_match_by_name_or_id() {
        let mut acct = acct();
        let archive = Row {
            conversation: ConversationKey::channel_topic(ChannelId(11), "x"),
            ..row()
        };
        for (query, here, in_archive) in [
            ("channel:\"MY chan\"", true, false),
            ("stream:9", true, false),
            // Not subscribed, but known.
            ("channel:archive", false, true),
            ("channel:11", false, true),
            ("channel:nowhere", false, false),
            ("channel:404", false, false),
        ] {
            check(&acct, query, &row(), here);
            check(&acct, query, &archive, in_archive);
            check(&acct, query, &dm_row(&[1, 5]), false);
        }
        // The same name means another Channel in another Account.
        for ch in acct.channels.values_mut() {
            ch.name = if ch.id == ChannelId(11) {
                "My Chan"
            } else {
                "other"
            }
            .to_owned();
        }
        check(&acct, "channel:\"my chan\"", &row(), false);
        check(&acct, "channel:\"my chan\"", &archive, true);
    }

    #[test]
    fn topics_match_whatever_their_case() {
        let acct = acct();
        check(&acct, "topic:\"release NOTES\"", &row(), true);
        check(&acct, "topic:release", &row(), false);
        check(&acct, "topic:release", &dm_row(&[1, 5]), false);
        let nameless = Row {
            conversation: ConversationKey::channel_topic(ChannelId(9), ""),
            ..row()
        };
        check(&acct, "topic:\"general chat\"", &nameless, true);
        check(&acct, "topic:\"release notes\"", &nameless, false);
    }

    #[test]
    fn senders_match_by_id_name_or_the_name_on_the_message() {
        let acct = acct();
        let from = |id, name| Row {
            sender: (id, name),
            ..row()
        };
        for (query, sender, expected) in [
            ("sender:5", from(5, "Alice Smith"), true),
            ("from:\"alice SMITH\"", from(5, "Old Name"), true),
            // The inactive namesake is someone else.
            ("sender:\"alice smith\"", from(8, "Alice Smith"), false),
            ("sender:me", from(1, "Me Myself"), true),
            ("sender:me", from(5, "me"), false),
            // Both Bobs, since the name does not say which.
            ("sender:bob", from(6, "Bob"), true),
            ("sender:bob", from(7, "Bob"), true),
            ("sender:bob", from(5, "Alice Smith"), false),
            // Someone who is no longer listed.
            ("sender:ghost", from(99, "Ghost"), true),
            ("sender:ghost", from(5, "Alice Smith"), false),
        ] {
            check(&acct, query, &sender, expected);
        }
    }

    #[test]
    fn direct_messages_match_by_their_participants() {
        let acct = acct();
        for (query, users, expected) in [
            ("dm:\"alice smith\"", &[1, 5][..], true),
            ("dm:5,me", &[1, 5], true),
            ("dm:5", &[1, 5, 6], false),
            ("dm:5,6", &[1, 5, 6], true),
            ("dm:5,6", &[1, 5], false),
            ("dm:me", &[1], true),
            ("dm:me", &[1, 5], false),
            ("dm:5", &[1], false),
            ("dm:bob", &[1, 7], true),
            ("dm:bob,5", &[1, 5, 6], true),
            ("dm:bob", &[1, 5], false),
            ("dm:nobody", &[1, 5], false),
        ] {
            check(&acct, query, &dm_row(users), expected);
            check(&acct, query, &row(), false);
        }
    }

    #[test]
    fn is_operands_read_flags_and_the_kind_of_conversation() {
        let acct = acct();
        for (query, flags, expected) in [
            ("is:starred", &["read", "starred"][..], true),
            ("is:starred", &["read"], false),
            ("is:unread", &["starred"], true),
            ("is:unread", &["read"], false),
            ("is:mentioned", &["mentioned"], true),
            ("is:mentioned", &["wildcard_mentioned"], true),
            ("is:mentioned", &["stream_wildcard_mentioned"], true),
            ("is:mentioned", &["topic_wildcard_mentioned"], true),
            ("is:mentioned", &["has_alert_word"], false),
            ("is:alerted", &["has_alert_word"], true),
            ("is:alerted", &["mentioned"], false),
        ] {
            check(&acct, query, &flagged(flags), expected);
        }
        for query in ["is:dm", "is:private"] {
            check(&acct, query, &row(), false);
            check(&acct, query, &dm_row(&[1, 5]), true);
        }
    }

    /// The same rules as for the unread counts.
    #[test]
    fn followed_and_muted_come_from_the_settings_of_the_account() {
        use VisibilityPolicy::{Followed, Muted, None, Unmuted};
        for (channel_muted, policy, muted) in [
            (false, None, false),
            (false, Muted, true),
            (false, Unmuted, false),
            (false, Followed, false),
            (true, None, true),
            (true, Muted, true),
            (true, Unmuted, false),
            (true, Followed, false),
        ] {
            let mut acct = acct();
            acct.unread.set_channel_muted(ChannelId(9), channel_muted);
            acct.unread
                .set_topic_policy(ChannelId(9), "release notes", policy);
            check(&acct, "is:muted", &row(), muted);
            check(&acct, "is:followed", &row(), policy == Followed);
            check(&acct, "is:muted", &dm_row(&[1, 5]), false);
            check(&acct, "is:followed", &dm_row(&[1, 5]), false);
        }
    }

    #[test]
    fn has_operands_read_the_content() {
        let acct = acct();
        let html = |html| Row { html, ..row() };
        let link = html("<p><a href=\"https://zulip.com\">z</a></p>");
        let file = html("<p><a href=\"/user_uploads/2/a.pdf\">a.pdf</a></p>");
        let image = html("<p><img class=\"inline-image\" src=\"https://a.test/x\"></p>");
        for (query, matching, other) in [
            ("has:link", &link, &image),
            ("has:attachment", &file, &link),
            ("has:image", &image, &file),
        ] {
            check(&acct, query, matching, true);
            check(&acct, query, other, false);
            check(&acct, query, &row(), false);
        }
        let reacted = Row {
            has_reactions: true,
            ..row()
        };
        check(&acct, "has:reaction", &reacted, true);
        check(&acct, "has:reaction", &row(), false);
    }

    #[test]
    fn negated_words_alone_are_left_to_fts5() {
        let parsed = parse("-\"exact phrase\" -noise");
        assert_eq!(parsed.fts_query, None);
        assert_eq!(
            parsed.fts_excluded.as_deref(),
            Some("\"exact phrase\" OR \"noise\"")
        );
        // With a plain word, `fts_query` has them.
        assert_eq!(parse("deploy -noise").fts_excluded, None);
    }

    #[test]
    fn an_organization_is_not_asked_for_what_it_does_not_have() {
        let terms = |query: &str| parse(query).cross_org_terms();
        assert_eq!(
            terms("channel:\"my chan\" sender:5 walrus"),
            Some(vec![
                NarrowTerm::channel(9),
                NarrowTerm::sender_id(5),
                NarrowTerm::search("walrus"),
            ])
        );
        for query in [
            "channel:nowhere",
            "channel:404",
            "sender:nobody",
            "sender:404",
            "dm:5,nobody",
        ] {
            assert_eq!(terms(&format!("walrus {query}")), None, "{query}");
            // There is nothing to leave out.
            assert_eq!(
                terms(&format!("walrus -{query}")),
                Some(vec![NarrowTerm::search("walrus")]),
                "{query}"
            );
        }
        // Only the server knows email addresses.
        assert_eq!(
            terms("sender:x@y.test"),
            Some(vec![NarrowTerm::sender_email("x@y.test")])
        );
        // Without the lists there is no telling.
        let empty = AccountState::new(AccountId("a".to_owned()), "https://chat.zune.test");
        for query in ["channel:nowhere", "sender:404"] {
            let parsed = parse_search_query(query, &empty);
            assert_eq!(parsed.cross_org_terms(), Some(parsed.terms.clone()));
        }
    }
}
