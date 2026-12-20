//! Errors returned by [`crate::ZulipClient`].
//!
//! Messages here never carry API keys, `Authorization` headers, email addresses, or message
//! bodies. Server error text goes through [`scrub_server_message`] first, and transport errors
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
    #[error("unauthorized")]
    Unauthorized,
    #[error("HTTP {status} ({code:?}): {message}")]
    Http {
        status: u16,
        code: Option<String>,
        message: String,
    },
    #[error("transport error: {0}")]
    Transport(String),
    #[error("invalid URL: {0}")]
    InvalidUrl(String),
}

#[cfg(feature = "client")]
impl From<reqwest::Error> for ApiError {
    fn from(err: reqwest::Error) -> Self {
        ApiError::Transport(err.without_url().to_string())
    }
}

/// Words in server error text that are replaced with `[REDACTED]` when they contain one of
/// these, compared ignoring ASCII case.
const SECRET_MARKERS: &[&str] = &["@", "%40", "api_key=", "password=", "otp=", "token="];

/// Shortest run of ASCII letters and digits treated as a secret (Zulip API keys have 32).
const MIN_TOKEN_RUN: usize = 32;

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
/// `[REDACTED]`: words containing `@` or `%40` (email addresses), `api_key=`, `password=`,
/// `otp=`, or `token=`, and words with a run of 32 or more ASCII letters and digits (API keys,
/// one-time pads). Server error text such as "Invalid user: someone@example.com" therefore
/// cannot carry these into logs. Words are rejoined with single spaces.
#[cfg_attr(not(feature = "client"), allow(dead_code))]
pub(crate) fn scrub_server_message(message: &str) -> String {
    message
        .split_whitespace()
        .map(|word| {
            if looks_secret(word) {
                "[REDACTED]"
            } else {
                word
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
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
        // 31 characters is below the token threshold.
        let short = "a".repeat(31);
        assert_eq!(scrub_server_message(&short), short);
    }
}
