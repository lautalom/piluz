//! Redacting log output.
//!
//! Every line the global subscriber writes passes through [`redact_str`], so a field that
//! slips through code review still cannot put an API key, `Authorization` header, SSO one-time
//! pad, email address, or message body into a log file.

use std::io::{self, Write};

use tracing::level_filters::LevelFilter;
use tracing_subscriber::fmt::MakeWriter;

use crate::PlatformError;

/// Replacement for redacted values.
pub const REDACTED: &str = "[REDACTED]";
/// Replacement for redacted email addresses.
pub const REDACTED_EMAIL: &str = "[REDACTED_EMAIL]";

/// Environment variable read by [`init_redacting_tracing`] to pick the log level
/// (`error`, `warn`, `info`, `debug`, `trace`, or `off`). Defaults to `info`.
pub const LOG_LEVEL_ENV: &str = "ZUNE_LOG";

/// Field names whose values are always redacted, matched case-insensitively at word
/// boundaries in `key=value`, `key: value`, and JSON `"key": value` forms. Longer names come
/// first so `otp_encrypted_api_key` wins over `api_key`.
const SENSITIVE_KEYS: &[&str] = &[
    "prev_rendered_content",
    "otp_encrypted_api_key",
    "rendered_content",
    "mobile_flow_otp",
    "message_body",
    "orig_content",
    "prev_content",
    "password",
    "api_key",
    "content",
    "secret",
    "body",
];

/// Removes secrets and personal data from `input`.
///
/// Covers HTTP `Authorization` header values (Basic, Bearer, or bare), the values of
/// [`SENSITIVE_KEYS`] (`api_key`, `otp_encrypted_api_key`, `mobile_flow_otp`, `?api_key=`
/// query parameters, `password`, and message-body fields such as `content` and `body`), email
/// addresses, and bare tokens shaped like Zulip API keys (32 ASCII letters and digits) or SSO
/// one-time pads (64 hex digits).
pub fn redact_str(input: &str) -> String {
    let s = redact_authorization(input);
    let s = redact_sensitive_keys(&s);
    let s = redact_emails(&s);
    redact_bare_tokens(&s)
}

/// Installs a global `tracing` subscriber that writes to stderr through a [`RedactingWriter`].
///
/// Fails if a global subscriber is already installed.
pub fn init_redacting_tracing() -> Result<(), PlatformError> {
    let level = std::env::var(LOG_LEVEL_ENV)
        .ok()
        .and_then(|v| v.trim().parse::<LevelFilter>().ok())
        .unwrap_or(LevelFilter::INFO);
    tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(level)
        .with_writer(RedactingMakeWriter(io::stderr as fn() -> io::Stderr))
        .try_init()
        .map_err(|e| PlatformError::Logging(e.to_string()))
}

/// Wraps `writer` so everything written to it passes through [`redact_str`] line by line.
pub fn make_redacting_writer<W: Write>(writer: W) -> RedactingWriter<W> {
    RedactingWriter {
        inner: Some(writer),
        pending: Vec::new(),
    }
}

/// An [`io::Write`] adapter that buffers input until a newline, redacts each complete line
/// with [`redact_str`], and forwards it. A trailing partial line is redacted and forwarded on
/// [`flush`](Write::flush), [`into_inner`](RedactingWriter::into_inner), or drop.
pub struct RedactingWriter<W: Write> {
    inner: Option<W>,
    pending: Vec<u8>,
}

impl<W: Write> RedactingWriter<W> {
    /// Flushes any buffered partial line and returns the wrapped writer.
    pub fn into_inner(mut self) -> io::Result<W> {
        self.emit_pending()?;
        self.inner
            .take()
            .ok_or_else(|| io::Error::other("redacting writer already consumed"))
    }

    fn emit(&mut self, bytes: &[u8]) -> io::Result<()> {
        let redacted = redact_str(&String::from_utf8_lossy(bytes));
        match self.inner.as_mut() {
            Some(inner) => inner.write_all(redacted.as_bytes()),
            None => Ok(()),
        }
    }

    fn emit_complete_lines(&mut self) -> io::Result<()> {
        while let Some(pos) = self.pending.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=pos).collect();
            self.emit(&line)?;
        }
        Ok(())
    }

    fn emit_pending(&mut self) -> io::Result<()> {
        self.emit_complete_lines()?;
        if !self.pending.is_empty() {
            let rest = std::mem::take(&mut self.pending);
            self.emit(&rest)?;
        }
        Ok(())
    }
}

impl<W: Write> Write for RedactingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.pending.extend_from_slice(buf);
        self.emit_complete_lines()?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.emit_pending()?;
        match self.inner.as_mut() {
            Some(inner) => inner.flush(),
            None => Ok(()),
        }
    }
}

impl<W: Write> Drop for RedactingWriter<W> {
    fn drop(&mut self) {
        let _ = self.flush();
    }
}

struct RedactingMakeWriter<M>(M);

impl<'a, M: MakeWriter<'a>> MakeWriter<'a> for RedactingMakeWriter<M> {
    type Writer = RedactingWriter<M::Writer>;

    fn make_writer(&'a self) -> Self::Writer {
        make_redacting_writer(self.0.make_writer())
    }
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_value_delimiter(b: u8) -> bool {
    b.is_ascii_whitespace() || matches!(b, b'&' | b',' | b';' | b'}' | b')' | b']' | b'>')
}

fn starts_with_ignore_case(haystack: &[u8], needle: &str) -> bool {
    haystack.len() >= needle.len()
        && haystack[..needle.len()].eq_ignore_ascii_case(needle.as_bytes())
}

fn skip_whitespace(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() && bytes[i] != b'\n' {
        i += 1;
    }
    i
}

/// After a key name ending at `i`, skips an optional closing quote, whitespace, one `=` or
/// `:` separator, and whitespace. Returns the index of the value, or `None` without a
/// separator.
fn skip_separator(bytes: &[u8], mut i: usize) -> Option<usize> {
    if i < bytes.len() && matches!(bytes[i], b'"' | b'\'') {
        i += 1;
    }
    i = skip_whitespace(bytes, i);
    if i < bytes.len() && matches!(bytes[i], b'=' | b':') {
        Some(skip_whitespace(bytes, i + 1))
    } else {
        None
    }
}

/// Finds the end of a quoted string whose opening quote is at `start`. Returns the index of
/// the closing quote, or `bytes.len()` when unterminated.
fn quoted_end(bytes: &[u8], start: usize) -> usize {
    let quote = bytes[start];
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b if b == quote => return i,
            _ => i += 1,
        }
    }
    bytes.len()
}

/// Returns `(value_start, value_end)` for the value at `i`. Quoted values exclude their
/// quotes. Unquoted values run to the next delimiter, treating quoted runs inside them (as in
/// `Some("a b")`) as opaque.
fn value_span(bytes: &[u8], i: usize) -> (usize, usize) {
    if i < bytes.len() && matches!(bytes[i], b'"' | b'\'') {
        return (i + 1, quoted_end(bytes, i).min(bytes.len()));
    }
    let mut j = i;
    while j < bytes.len() && !is_value_delimiter(bytes[j]) {
        if matches!(bytes[j], b'"' | b'\'') {
            j = quoted_end(bytes, j);
        }
        j += 1;
    }
    (i, j.min(bytes.len()))
}

fn redact_authorization(input: &str) -> String {
    const KEY: &str = "authorization";
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        let at_boundary = i == 0 || !is_word_byte(bytes[i - 1]);
        if at_boundary
            && starts_with_ignore_case(&bytes[i..], KEY)
            && bytes.get(i + KEY.len()).is_none_or(|&b| !is_word_byte(b))
            && let Some(mut v) = skip_separator(bytes, i + KEY.len())
        {
            if v < bytes.len() && matches!(bytes[v], b'"' | b'\'') {
                v += 1;
            }
            let mut end = v;
            while end < bytes.len()
                && !is_value_delimiter(bytes[end])
                && !matches!(bytes[end], b'"' | b'\'')
            {
                end += 1;
            }
            let scheme = &bytes[v..end];
            if scheme.eq_ignore_ascii_case(b"basic") || scheme.eq_ignore_ascii_case(b"bearer") {
                end = skip_whitespace(bytes, end);
                while end < bytes.len()
                    && !is_value_delimiter(bytes[end])
                    && !matches!(bytes[end], b'"' | b'\'')
                {
                    end += 1;
                }
            }
            out.extend_from_slice(&bytes[copied..v]);
            out.extend_from_slice(REDACTED.as_bytes());
            copied = end;
            i = end.max(i + 1);
            continue;
        }
        i += 1;
    }
    out.extend_from_slice(&bytes[copied..]);
    String::from_utf8_lossy(&out).into_owned()
}

fn redact_sensitive_keys(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        let at_boundary = i == 0 || !is_word_byte(bytes[i - 1]);
        if at_boundary {
            let matched = SENSITIVE_KEYS.iter().find(|key| {
                starts_with_ignore_case(&bytes[i..], key)
                    && bytes.get(i + key.len()).is_none_or(|&b| !is_word_byte(b))
            });
            if let Some(key) = matched
                && let Some(v) = skip_separator(bytes, i + key.len())
            {
                let (start, end) = value_span(bytes, v);
                if end > start {
                    out.extend_from_slice(&bytes[copied..start]);
                    out.extend_from_slice(REDACTED.as_bytes());
                    copied = end;
                }
                i = end.max(i + 1);
                continue;
            }
        }
        i += 1;
    }
    out.extend_from_slice(&bytes[copied..]);
    String::from_utf8_lossy(&out).into_owned()
}

fn is_email_local_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'%' | b'+' | b'-')
}

fn is_email_domain_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-')
}

fn redact_emails(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'@' {
            i += 1;
            continue;
        }
        let mut start = i;
        while start > copied && is_email_local_byte(bytes[start - 1]) {
            start -= 1;
        }
        let mut end = i + 1;
        while end < bytes.len() && is_email_domain_byte(bytes[end]) {
            end += 1;
        }
        while end > i + 1 && matches!(bytes[end - 1], b'.' | b'-') {
            end -= 1;
        }
        let domain = &bytes[i + 1..end];
        let valid_domain = domain.iter().rposition(|&b| b == b'.').is_some_and(|dot| {
            dot > 0
                && domain.len() > dot + 2
                && domain[dot + 1..].iter().all(|b| b.is_ascii_alphabetic())
        });
        if start < i && valid_domain {
            out.extend_from_slice(&bytes[copied..start]);
            out.extend_from_slice(REDACTED_EMAIL.as_bytes());
            copied = end;
            i = end;
        } else {
            i += 1;
        }
    }
    out.extend_from_slice(&bytes[copied..]);
    String::from_utf8_lossy(&out).into_owned()
}

fn redact_bare_tokens(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_alphanumeric() {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_alphanumeric() {
            i += 1;
        }
        let run = &bytes[start..i];
        let bounded = start == 0 || bytes[start - 1] != b'_';
        let bounded = bounded && bytes.get(i).is_none_or(|&b| b != b'_');
        let api_key_shaped = run.len() == 32
            && run.iter().any(|b| b.is_ascii_alphabetic())
            && run.iter().any(|b| b.is_ascii_digit());
        let otp_shaped = run.len() == 64 && run.iter().all(|b| b.is_ascii_hexdigit());
        if bounded && (api_key_shaped || otp_shaped) {
            out.extend_from_slice(&bytes[copied..start]);
            out.extend_from_slice(REDACTED.as_bytes());
            copied = i;
        }
    }
    out.extend_from_slice(&bytes[copied..]);
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "abcdEFGH1234ijklMNOP5678qrstUVWX";

    fn assert_clean(out: &str, forbidden: &[&str]) {
        for f in forbidden {
            assert!(!out.contains(f), "{f:?} leaked in {out:?}");
        }
    }

    #[test]
    fn redacts_authorization_headers() {
        for input in [
            "Authorization: Basic dXNlckBleGFtcGxlLmNvbTpzZWNyZXQ=",
            "authorization=\"Bearer tok.en-value\"",
            "{\"Authorization\": \"Basic dXNlcjpwYXNz\"}",
        ] {
            let out = redact_str(input);
            assert_clean(
                &out,
                &[
                    "dXNlckBleGFtcGxlLmNvbTpzZWNyZXQ=",
                    "tok.en-value",
                    "dXNlcjpwYXNz",
                ],
            );
            assert!(out.contains(REDACTED), "{out}");
        }
    }

    #[test]
    fn redacts_sensitive_keys_and_query_params() {
        let out = redact_str(&format!(
            "GET /user_uploads/1/a.png?api_key={KEY}&size=2 otp_encrypted_api_key=0a1b mobile_flow_otp: \"ff00\""
        ));
        assert_clean(&out, &[KEY, "0a1b", "ff00"]);
        assert!(out.contains("size=2"), "{out}");
    }

    #[test]
    fn redacts_message_bodies() {
        let out = redact_str(
            r#"event content="hello there, friend" body=Some("a secret plan") {"content": "x y"}"#,
        );
        assert_clean(&out, &["hello there", "secret plan", "x y"]);
        assert!(out.starts_with("event "), "{out}");
    }

    #[test]
    fn redacts_emails() {
        let out = redact_str("login failed for some.one+tag@example.co.uk at 10:00");
        assert_clean(&out, &["some.one", "example.co.uk"]);
        assert!(out.contains(REDACTED_EMAIL));
        assert_eq!(redact_str("@mention and a@b"), "@mention and a@b");
    }

    #[test]
    fn redacts_bare_api_key_shapes() {
        let out = redact_str(&format!("key {KEY} end"));
        assert_eq!(out, format!("key {REDACTED} end"));
    }

    #[test]
    fn leaves_ordinary_text_alone() {
        let input =
            "Registered queue 1517975029:0 at feature level 277; content-type: application/json";
        assert_eq!(redact_str(input), input);
    }

    #[test]
    fn handles_non_ascii_without_panicking() {
        let out = redact_str("tópico ✔ content=\"ünïcode bödy\" 🎉 user@exämple.com");
        assert!(!out.contains("bödy"));
        assert!(out.contains('🎉'));
    }

    #[test]
    fn writer_redacts_lines_and_trailing_partial_line() -> io::Result<()> {
        let mut writer = make_redacting_writer(Vec::new());
        writer.write_all(b"first api_key=")?;
        writer.write_all(KEY.as_bytes())?;
        writer.write_all(b"\nsecond owner@zune.test")?;
        let out = String::from_utf8_lossy(&writer.into_inner()?).into_owned();
        assert_clean(&out, &[KEY, "owner@zune.test"]);
        assert_eq!(out.lines().count(), 2);
        Ok(())
    }
}
