//! Errors returned by [`crate::ZulipClient`].
//!
//! Messages here never carry API keys, `Authorization` headers, email addresses, or message
//! bodies. Server error text goes through [`safe_server_message`] first, and transport errors
//! drop the request URL, which could hold a legacy `?api_key=` parameter.

/// Errors from the Zulip API layer.
#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    /// The server is older than Zulip 9.0 (ADR 0001).
    #[error("server feature level {found} is below the supported minimum {minimum}")]
    UnsupportedFeatureLevel { found: u32, minimum: u32 },
    /// The event queue was garbage-collected; the caller must re-register.
    #[error("event queue {queue_id} expired")]
    BadEventQueueId { queue_id: String },
    #[error("rate limited (retry after {retry_after_secs:?} s)")]
    RateLimited { retry_after_secs: Option<u64> },
    /// The server refused the credentials with Zulip's JSON error body, or the client has no
    /// credentials at all.
    #[error("unauthorized")]
    Unauthorized,
    /// HTTP 401 whose body is not a Zulip error, as a reverse proxy or gateway sends. It says
    /// nothing about the Account's API key.
    #[error("HTTP 401 from something other than Zulip")]
    ProxyUnauthorized,
    /// A 3xx answer, which is never followed. The `Location` header is left out: it may name a
    /// host the server wants credentials sent to, or carry a signed token.
    #[error("refusing to follow HTTP {status} redirect")]
    Redirect { status: u16 },
    /// A response body over the size limit for its kind of request.
    #[error("response body exceeds {limit} bytes")]
    BodyTooLarge { limit: usize },
    #[error("HTTP {status} ({code:?}): {message}")]
    Http {
        status: u16,
        code: Option<String>,
        message: String,
    },
    /// No connection to the server could be made, so it never saw the request.
    #[error("could not connect: {0}")]
    Connect(String),
    /// The connection failed or the answer could not be read. The server may have acted on the
    /// request.
    #[error("transport error: {0}")]
    Transport(String),
    #[error("invalid URL: {0}")]
    InvalidUrl(String),
}

#[cfg(feature = "client")]
impl From<reqwest::Error> for ApiError {
    fn from(err: reqwest::Error) -> Self {
        // A request that could not be built was not sent either.
        let unsent = err.is_connect() || err.is_builder();
        let message = err.without_url().to_string();
        if unsent {
            ApiError::Connect(message)
        } else {
            ApiError::Transport(message)
        }
    }
}

/// Words in server error text that are replaced with `[REDACTED]` when they contain one of
/// these, compared ignoring ASCII case.
const SECRET_MARKERS: &[&str] = &[
    "@",
    "%40",
    "api_key=",
    "password=",
    "otp=",
    "token=",
    "sig=",
    "signature=",
    "secret=",
    "http://",
    "https://",
    "zulip://",
    "piluz://",
    "%3a%2f%2f",
    "/user_uploads/temporary/",
    "%2fuser_uploads%2ftemporary%2f",
];

/// Whole words that introduce an echo of a request's narrow, compared ignoring ASCII case. A
/// narrow holds search text and Topic names with spaces in them, so the rest of the message goes too.
const NARROW_MARKERS: &[&str] = &["narrow", "operand"];

/// Longest server error message, in bytes, kept in an [`ApiError`].
pub(crate) const MAX_SERVER_MESSAGE_BYTES: usize = 512;

/// Shortest run of ASCII letters and digits treated as a secret (Zulip API keys have 32).
const MIN_TOKEN_RUN: usize = 32;

/// True when `token` has one of [`NARROW_MARKERS`] as a whole word. Punctuation separates
/// words, so `'narrow':` and compact JSON such as `{"operand":"x"}` match and `narrowed` does
/// not.
fn starts_narrow_echo(token: &str) -> bool {
    token
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| NARROW_MARKERS.iter().any(|m| word.eq_ignore_ascii_case(m)))
}

fn looks_secret(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    if SECRET_MARKERS.iter().any(|m| lower.contains(m)) {
        return true;
    }
    let mut run = 0;
    for b in word.bytes() {
        run = if b.is_ascii_alphanumeric() {
            run + 1
        } else {
            0
        };
        if run >= MIN_TOKEN_RUN {
            return true;
        }
    }
    false
}

/// Replaces each whitespace-separated word that may hold personal data or a secret with
/// `[REDACTED]`: words containing one of [`SECRET_MARKERS`] (email addresses, `key=value`
/// secrets, URLs, temporary upload paths), and words with a run of 32 or more ASCII letters and
/// digits (API keys, one-time pads). Everything from the first word containing one of
/// [`NARROW_MARKERS`] on becomes a single `[REDACTED]`. Server error text such as "Invalid
/// user: someone@example.com" therefore cannot carry these into logs. Words are rejoined with
/// single spaces.
fn scrub_server_message(message: &str) -> String {
    let mut words = Vec::new();
    for word in message.split_whitespace() {
        if starts_narrow_echo(word) {
            words.push("[REDACTED]");
            break;
        }
        words.push(if looks_secret(word) {
            "[REDACTED]"
        } else {
            word
        });
    }
    words.join(" ")
}

/// The longest prefix of `text` that fits in `max` bytes without splitting a character.
fn utf8_prefix(text: &str, max: usize) -> &str {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// `message` cut to [`MAX_SERVER_MESSAGE_BYTES`] and scrubbed by [`scrub_server_message`].
///
/// The cut comes first, so a huge message is never scanned or copied whole. A word split by the
/// cut is left out: half of an email address or key would not look like one any more.
#[cfg_attr(not(feature = "client"), allow(dead_code))]
pub(crate) fn safe_server_message(message: &str) -> String {
    let mut head = utf8_prefix(message, MAX_SERVER_MESSAGE_BYTES);
    let cut_inside_word = message[head.len()..]
        .chars()
        .next()
        .is_some_and(|c| !c.is_whitespace());
    if cut_inside_word {
        head = head
            .rfind(char::is_whitespace)
            .map_or("", |last_space| &head[..last_space]);
    }
    let mut scrubbed = scrub_server_message(head);
    // `[REDACTED]` can be longer than the word it replaces.
    let len = utf8_prefix(&scrubbed, MAX_SERVER_MESSAGE_BYTES).len();
    scrubbed.truncate(len);
    scrubbed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrubs_emails_from_server_messages() {
        assert_eq!(
            scrub_server_message("Invalid user: someone@example.com, try again"),
            "Invalid user: [REDACTED] try again"
        );
    }

    #[test]
    fn scrubs_encoded_emails_and_secrets() {
        let cases = [
            (
                "no user someone%40example.com here",
                "no user [REDACTED] here",
            ),
            ("no user someone%40EXAMPLE.com", "no user [REDACTED]"),
            ("bad ?api_key=abc&x=1 given", "bad [REDACTED] given"),
            ("PASSWORD=hunter2 rejected", "[REDACTED] rejected"),
            ("otp=ff00 token=xyz", "[REDACTED] [REDACTED]"),
            (
                "key abcdEFGH1234ijklMNOP5678qrstUVWX invalid",
                "key [REDACTED] invalid",
            ),
            (
                "pad 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef.",
                "pad [REDACTED]",
            ),
            ("line\nbreak user@x.test", "line break [REDACTED]"),
            (
                "Stream 'general' does not exist",
                "Stream 'general' does not exist",
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(scrub_server_message(input), expected, "{input}");
        }
        for word in [
            "http://chat.zune.test/x",
            "(https://chat.zune.test/x)",
            "ZULIP://login?x",
            "piluz://conversation/1",
            "next=https%3A%2F%2Fchat.zune.test",
            "/user_uploads/temporary/T0k3n/a.png",
            "next=%2Fuser_uploads%2Ftemporary%2FT0k3n",
            "?sig=s1g",
            "Signature=s1g",
            "client_secret=s1g",
        ] {
            assert_eq!(
                scrub_server_message(&format!("bad {word} given")),
                "bad [REDACTED] given",
                "{word}"
            );
        }
        // 31 characters is below the token threshold.
        let short = "a".repeat(31);
        assert_eq!(scrub_server_message(&short), short);
    }

    #[test]
    fn scrubs_narrow_echoes_to_the_end() {
        for (input, expected) in [
            (
                r#"Invalid narrow operator: [["search","my secret plan"]]"#,
                "Invalid [REDACTED]",
            ),
            (
                r#"Bad value {"operand": "my secret plan", "operator": "search"}"#,
                "Bad value [REDACTED]",
            ),
            (
                r#"Bad value [{"negated":false,"operand":"my secret plan"}]"#,
                "Bad value [REDACTED]",
            ),
            ("Invalid narrow: secret", "Invalid [REDACTED]"),
            ("Invalid NARROW=[secret plan]", "Invalid [REDACTED]"),
            ("'narrow' operand secret", "[REDACTED]"),
            ("Bad Operand, secret plan", "Bad [REDACTED]"),
            (
                "Results were narrowed by narrower operands",
                "Results were narrowed by narrower operands",
            ),
        ] {
            assert_eq!(scrub_server_message(input), expected);
        }
    }

    #[test]
    fn server_messages_are_cut_before_scrubbing_without_splitting_words() {
        let short = "Stream 'general' does not exist";
        assert_eq!(safe_server_message(short), short);
        let exact = "ab ".repeat(170) + "cd";
        assert_eq!(exact.len(), MAX_SERVER_MESSAGE_BYTES);
        assert_eq!(safe_server_message(&exact), exact);

        // Cut at every offset inside a secret: no part of it is kept.
        let secrets = [
            "someone@example.com",
            "k3yk3yk3yk3yk3yk3yk3yk3yk3yk3yk3yk3y",
        ];
        for secret in secrets {
            for pad in MAX_SERVER_MESSAGE_BYTES - 40..=MAX_SERVER_MESSAGE_BYTES {
                let message = format!("{} {secret} tail", "x ".repeat(pad / 2));
                let out = safe_server_message(&message);
                assert!(!out.contains(&secret[..2]), "{pad}: {out}");
                assert!(out.len() <= MAX_SERVER_MESSAGE_BYTES);
            }
        }
        // Multi-byte characters across the cut, with and without spaces.
        for message in [
            "é".repeat(4_000),
            "a é✔🎉 ".repeat(1_000),
            "\u{3000}é".repeat(1_000),
        ] {
            assert!(safe_server_message(&message).len() <= MAX_SERVER_MESSAGE_BYTES);
        }
        // Replacements are longer than the words they replace.
        assert!(safe_server_message(&"@ ".repeat(4_000)).len() <= MAX_SERVER_MESSAGE_BYTES);
    }
}
