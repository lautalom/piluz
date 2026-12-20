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

/// Replaces any whitespace-separated word containing `@` with `[REDACTED]`, so server error
/// text such as "Invalid user: someone@example.com" cannot carry an email address into logs.
#[cfg_attr(not(feature = "client"), allow(dead_code))]
pub(crate) fn scrub_server_message(message: &str) -> String {
    message
        .split(' ')
        .map(|word| {
            if word.contains('@') {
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
}
