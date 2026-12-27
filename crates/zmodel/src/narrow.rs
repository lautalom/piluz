//! Search box parsing: Zulip search operators to narrow terms, and the free text to a local
//! SQLite FTS5 query.

use std::fmt;

use zapi::NarrowTerm;

use crate::{AccountState, UserId};

/// `is:` operands passed to the server.
const IS_OPERANDS: &[&str] = &[
    "starred",
    "mentioned",
    "unread",
    "dm",
    "private",
    "alerted",
    "followed",
    "muted",
];

/// `has:` operands passed to the server.
const HAS_OPERANDS: &[&str] = &["link", "image", "attachment", "reaction"];

/// A parsed search box query.
///
/// `terms` holds the narrow for `GET /messages`, ending with a `search` term when the query
/// has free text. `fts_query` is that free text as an FTS5 `MATCH` expression for searching
/// the local cache, or `None` when there is no free text. `has_operators` says that the query
/// has terms, such as `channel:plans`, that `fts_query` leaves out.
///
/// `Debug` prints counts and lengths only.
#[derive(Clone, Default, PartialEq)]
pub struct ParsedSearch {
    pub terms: Vec<NarrowTerm>,
    pub fts_query: Option<String>,
    pub has_operators: bool,
}

impl fmt::Debug for ParsedSearch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ParsedSearch")
            .field("terms_len", &self.terms.len())
            .field("fts_query_len", &self.fts_query.as_ref().map(String::len))
            .field("has_operators", &self.has_operators)
            .finish()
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

/// The narrow term for one `operator:value` token, or `None` when the operator or operand
/// is not supported and the token should be searched as text.
fn operator_term(acct: &AccountState, operator: &str, value: &str) -> Option<NarrowTerm> {
    let term = match operator.to_lowercase().as_str() {
        "channel" | "stream" => {
            let wanted = value.to_lowercase();
            acct.channels
                .values()
                .find(|c| c.subscribed && c.name.to_lowercase() == wanted)
                .map_or_else(
                    || NarrowTerm::channel_name(value),
                    |c| NarrowTerm::channel(c.id.0),
                )
        }
        "topic" => NarrowTerm::topic(value),
        "sender" | "from" => match resolve_user(acct, value) {
            Some(id) => NarrowTerm::sender_id(id.0),
            None => NarrowTerm::sender_email(value),
        },
        "dm" => {
            let ids: Option<Vec<u64>> = value
                .split(',')
                .filter(|s| !s.trim().is_empty())
                .map(|s| resolve_user(acct, s).map(|u| u.0))
                .collect();
            match ids {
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
            }
        }
        "is" => {
            let operand = value.to_lowercase();
            if !IS_OPERANDS.contains(&operand.as_str()) {
                return None;
            }
            NarrowTerm::is(operand)
        }
        "has" => {
            let operand = value.to_lowercase();
            if !HAS_OPERANDS.contains(&operand.as_str()) {
                return None;
            }
            NarrowTerm::has(operand)
        }
        _ => return None,
    };
    Some(term)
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
/// and user names to user IDs where `acct` knows them.
///
/// Every other word and quoted phrase is free text. Together they become one `search` term
/// for the server, and each word or phrase negated with a leading `-` becomes a negated
/// `search` term of its own. The FTS5 query quotes every word and phrase as a string, so no
/// input can produce an FTS5 syntax error, and appends `NOT "phrase"` for each negated one.
/// FTS5 cannot match on negations alone, so `fts_query` is `None` without a plain word.
pub fn parse_search_query(input: &str, acct: &AccountState) -> ParsedSearch {
    let mut terms = Vec::new();
    let mut server_words: Vec<String> = Vec::new();
    let mut fts_words: Vec<String> = Vec::new();
    let mut negated_terms: Vec<NarrowTerm> = Vec::new();
    let mut fts_negated: Vec<String> = Vec::new();
    let mut has_operators = false;
    for token in tokenize(input) {
        if let Some(operator) = &token.operator {
            let value = strip_control(&token.value);
            if value.trim().is_empty() {
                continue;
            }
            if let Some(term) = operator_term(acct, operator, &value) {
                has_operators = true;
                terms.push(if token.negated { term.negated() } else { term });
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
            fts_negated.push(format!("NOT {}", fts5_string(&text)));
        } else {
            server_words.push(server_word);
            fts_words.push(fts5_string(&text));
        }
    }
    let fts_query = (!fts_words.is_empty()).then(|| {
        fts_words.extend(fts_negated);
        fts_words.join(" ")
    });
    if !server_words.is_empty() {
        terms.push(NarrowTerm::search(server_words.join(" ")));
    }
    terms.extend(negated_terms);
    ParsedSearch {
        terms,
        fts_query,
        has_operators,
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
            "ParsedSearch { terms_len: 2, fts_query_len: Some(11), has_operators: true }"
        );
    }

    #[test]
    fn operators_are_reported_apart_from_words() {
        for (query, has_operators, has_words) in [
            ("walrus", false, true),
            ("channel:plans walrus", true, true),
            ("walrus -sender:nobody", true, true),
            ("is:starred", true, false),
            ("channel:plans", true, false),
            ("-topic:\"release notes\"", true, false),
            // Searched as text, so nothing is left out.
            ("is:bogus foo:bar", false, true),
            // An operator without a value is dropped from both searches.
            ("channel: walrus", false, true),
            ("-walrus", false, false),
            ("", false, false),
        ] {
            let parsed = parse(query);
            assert_eq!(parsed.has_operators, has_operators, "{query:?}");
            assert_eq!(parsed.fts_query.is_some(), has_words, "{query:?}");
        }
    }
}
