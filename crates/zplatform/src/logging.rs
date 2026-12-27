//! Redacting log output.
//!
//! Every line the global subscriber writes passes through [`redact_str`], so a field that
//! slips through code review still cannot put an API key, `Authorization` header, SSO one-time
//! pad, email address, or message body into a log file.

use std::fmt;
use std::io::{self, Write};

use tracing::field::{Field, Visit};
use tracing::level_filters::LevelFilter;
use tracing::subscriber::Interest;
use tracing::{Dispatch, Event, Metadata, Subscriber, span};
use tracing_subscriber::field::RecordFields;
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::{FormatFields, MakeWriter};

use crate::PlatformError;

/// Replacement for redacted values.
pub const REDACTED: &str = "[REDACTED]";
/// Replacement for redacted email addresses.
pub const REDACTED_EMAIL: &str = "[REDACTED_EMAIL]";

/// Written by [`RedactingWriter`] in place of the rest of a line that passed 64 KiB.
pub const TRUNCATED: &str = "[TRUNCATED]";

/// Environment variable read by [`init_redacting_tracing`] to pick the log level
/// (`error`, `warn`, `info`, `debug`, `trace`, or `off`). Defaults to `info`. Other crates' lines
/// stop at `warn` whatever it says.
pub const LOG_LEVEL_ENV: &str = "PILUZ_LOG";

/// The crates whose lines go up to the requested level. A target is one of these, or one of these
/// followed by `::`.
const PILUZ_TARGETS: &[&str] = &[
    "piluz",
    "app",
    "zapi",
    "zmodel",
    "zstore",
    "zsync",
    "zplatform",
    "zrender",
    "zui",
];

/// Field names whose values are always redacted, matched case-insensitively against whole
/// words (ASCII letters, digits, and `_`) in `key=value`, `key: value`, and JSON
/// `"key": value` forms, including Rust `Debug`-escaped JSON (`\"key\": \"value\"`).
const SENSITIVE_KEYS: &[&str] = &[
    "prev_rendered_content",
    "otp_encrypted_api_key",
    "proxy_authorization",
    "rendered_content",
    "mobile_flow_otp",
    "refresh_token",
    "message_body",
    "orig_content",
    "prev_content",
    "access_token",
    "set_cookie",
    "signature",
    "username",
    "password",
    "api_key",
    "content",
    "cookie",
    "secret",
    "token",
    "email",
    "draft",
    "body",
    "pass",
    "key",
    "otp",
    "sig",
];

/// Name suffixes that make any key or field sensitive (`sender_email`, `user_api_key`).
const SENSITIVE_SUFFIXES: &[&str] = &[
    "_api_key",
    "_token",
    "_email",
    "_password",
    "_secret",
    "_cookie",
];

/// Keys holding message text. An unquoted value of one of these runs to the end of the text
/// being redacted, across line breaks, because message text has spaces and newlines in it.
const BODY_KEYS: &[&str] = &[
    "prev_rendered_content",
    "rendered_content",
    "message_body",
    "orig_content",
    "prev_content",
    "content",
    "draft",
    "body",
];

/// HTTP header names whose whole value is a credential. An unquoted value runs to the end of
/// the line, so `Digest`, `Token`, and multi-cookie values (`a=1; b=2`) are covered in full.
/// `proxy-authorization` and `set-cookie` match through their last word.
const HEADER_KEYS: &[&str] = &[
    "authorization",
    "proxy_authorization",
    "cookie",
    "set_cookie",
];

/// Most bytes [`RedactingWriter`] buffers while waiting for a newline. A longer partial line
/// is cut off.
const MAX_PENDING_BYTES: usize = 64 * 1024;

/// Removes secrets and personal data from `input`.
///
/// Covers `Authorization`, `Proxy-Authorization`, `Cookie`, and `Set-Cookie` header values
/// (any scheme, every cookie), the values of [`SENSITIVE_KEYS`] and of keys ending in
/// [`SENSITIVE_SUFFIXES`] (`api_key`, `otp_encrypted_api_key`, `?api_key=` and `?signature=`
/// query parameters, `password`, and message-body fields such as `content` and `body`), the
/// token in `/user_uploads/temporary/<token>/` URLs, email addresses (including `%40` and
/// punycode `xn--` domains), and every run of 32 or more ASCII letters and digits, which covers
/// bare Zulip API keys and SSO one-time pads. Every query value and the fragment of a
/// `zulip://` URL (the desktop SSO redirect carrying `otp_encrypted_api_key`, `email`,
/// `user_id`, and `realm`) are redacted wherever the URL appears, and so is everything after a
/// percent-encoded `zulip%3A%2F%2F`. Sensitive keys followed by a percent-encoded `=` (`%3D` or
/// `%253D`), as in `next=%2F%3Fmobile_flow_otp%3D...`, are redacted too.
pub fn redact_str(input: &str) -> String {
    redact(input, false)
}

/// [`redact_str`], optionally leaving `key=[REDACTED]` values written by
/// [`RedactingFieldFormatter`] alone. The writer in [`build_redacting_subscriber`] keeps them,
/// so a structured message body field does not swallow the fields after it. [`redact_str`] and
/// [`make_redacting_writer`] do not, so text that itself starts with `[REDACTED]` cannot shield
/// the rest of a body.
fn redact(input: &str, keep_markers: bool) -> String {
    let s = redact_headers(input, keep_markers);
    let s = redact_temporary_uploads(&s);
    let s = redact_standalone_schemes(&s);
    let s = redact_sensitive_keys(&s, keep_markers);
    let s = redact_zulip_urls(&s);
    let s = redact_encoded_params(&s);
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
    let subscriber = build_redacting_subscriber(io::stderr as fn() -> io::Stderr, level);
    tracing::subscriber::set_global_default(subscriber)
        .map_err(|e| PlatformError::Logging(e.to_string()))
}

/// Builds the subscriber that [`init_redacting_tracing`] installs, writing to `writer`.
///
/// Two layers defend against leaks. [`RedactingFieldFormatter`] drops the value of every
/// sensitive field before it is formatted, and the [`RedactingWriter`] around `writer` runs
/// [`redact_str`] over each finished line.
///
/// Neither knows a server's hostname from any other word, and HTTP libraries log the ones they
/// connect to at `debug` and `trace`. So other crates' spans and events stop at `warn`, and only
/// Piluz's own go up to `level`.
pub fn build_redacting_subscriber<W>(writer: W, level: LevelFilter) -> impl Subscriber + Send + Sync
where
    W: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    let inner = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(level)
        .fmt_fields(RedactingFieldFormatter)
        .with_writer(RedactingMakeWriter(writer))
        .finish();
    TargetFilter { inner, level }
}

/// Whether `target` belongs to one of [`PILUZ_TARGETS`].
fn is_piluz_target(target: &str) -> bool {
    let krate = target.split_once("::").map_or(target, |(krate, _)| krate);
    PILUZ_TARGETS.contains(&krate)
}

/// Passes on to `inner` what Piluz logs up to `level`, and what other crates log up to `level` or
/// `warn`, whichever says less.
///
/// Two methods keep their defaults. Overriding `downcast_raw` takes `unsafe`, and nothing looks for
/// another subscriber inside this one. `tracing` does not re-export the type that `current_span`
/// returns, so `Span::current()` is no span at all, which only code that opens spans would notice.
struct TargetFilter<S> {
    inner: S,
    level: LevelFilter,
}

impl<S> TargetFilter<S> {
    fn allows(&self, metadata: &Metadata<'_>) -> bool {
        let most = if is_piluz_target(metadata.target()) {
            self.level
        } else {
            self.level.min(LevelFilter::WARN)
        };
        *metadata.level() <= most
    }
}

impl<S: Subscriber> Subscriber for TargetFilter<S> {
    fn on_register_dispatch(&self, subscriber: &Dispatch) {
        self.inner.on_register_dispatch(subscriber);
    }

    fn register_callsite(&self, metadata: &'static Metadata<'static>) -> Interest {
        if self.allows(metadata) {
            self.inner.register_callsite(metadata)
        } else {
            Interest::never()
        }
    }

    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        self.allows(metadata) && self.inner.enabled(metadata)
    }

    fn max_level_hint(&self) -> Option<LevelFilter> {
        self.inner.max_level_hint()
    }

    fn new_span(&self, span: &span::Attributes<'_>) -> span::Id {
        self.inner.new_span(span)
    }

    fn record(&self, span: &span::Id, values: &span::Record<'_>) {
        self.inner.record(span, values);
    }

    fn record_follows_from(&self, span: &span::Id, follows: &span::Id) {
        self.inner.record_follows_from(span, follows);
    }

    fn event_enabled(&self, event: &Event<'_>) -> bool {
        self.allows(event.metadata()) && self.inner.event_enabled(event)
    }

    fn event(&self, event: &Event<'_>) {
        self.inner.event(event);
    }

    fn enter(&self, span: &span::Id) {
        self.inner.enter(span);
    }

    fn exit(&self, span: &span::Id) {
        self.inner.exit(span);
    }

    fn clone_span(&self, id: &span::Id) -> span::Id {
        self.inner.clone_span(id)
    }

    fn try_close(&self, id: span::Id) -> bool {
        self.inner.try_close(id)
    }
}

/// A `tracing` field formatter that writes `[REDACTED]` in place of sensitive field values
/// and passes every other value through [`redact_str`].
///
/// Redacting by field name means a multi-line or unquoted `Display` value such as
/// `body = %text` cannot leak past the line-based scan in [`redact_str`].
#[derive(Debug, Clone, Copy, Default)]
pub struct RedactingFieldFormatter;

impl<'writer> FormatFields<'writer> for RedactingFieldFormatter {
    fn format_fields<R: RecordFields>(&self, writer: Writer<'writer>, fields: R) -> fmt::Result {
        let mut visitor = RedactingVisitor {
            writer,
            first: true,
            result: Ok(()),
        };
        fields.record(&mut visitor);
        visitor.result
    }
}

fn has_sensitive_suffix(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    SENSITIVE_SUFFIXES.iter().any(|s| lower.ends_with(s))
}

fn is_sensitive_field(name: &str) -> bool {
    let bytes = name.as_bytes();
    word_in(bytes, SENSITIVE_KEYS) || word_in(bytes, HEADER_KEYS) || has_sensitive_suffix(name)
}

struct RedactingVisitor<'writer> {
    writer: Writer<'writer>,
    first: bool,
    result: fmt::Result,
}

impl Visit for RedactingVisitor<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if self.result.is_err() {
            return;
        }
        let name = field.name();
        let sensitive = is_sensitive_field(name);
        let text = if sensitive {
            REDACTED.to_owned()
        } else {
            redact_str(&format!("{value:?}"))
        };
        let sep = if self.first { "" } else { " " };
        self.first = false;
        self.result = if name == "message" {
            write!(self.writer, "{sep}{text}")
        } else {
            write!(self.writer, "{sep}{name}={text}")
        };
    }
}

/// Wraps `writer` so everything written to it passes through [`redact_str`] line by line.
pub fn make_redacting_writer<W: Write>(writer: W) -> RedactingWriter<W> {
    RedactingWriter {
        inner: Some(writer),
        pending: Vec::new(),
        discarding: false,
        keep_markers: false,
    }
}

/// [`make_redacting_writer`] for lines from [`RedactingFieldFormatter`], whose
/// `key=[REDACTED]` markers are left alone. Only [`RedactingMakeWriter`] may use it: in any
/// other text the marker can be forged to shield the secret after it.
fn make_marker_keeping_writer<W: Write>(writer: W) -> RedactingWriter<W> {
    let mut writer = make_redacting_writer(writer);
    writer.keep_markers = true;
    writer
}

/// An [`io::Write`] adapter that buffers input until a newline and forwards everything up to
/// the last newline through [`redact_str`] in one piece, so a multi-line event is redacted as a
/// whole and a message body cannot continue unredacted on its next line. A trailing partial
/// line is redacted and forwarded on [`flush`](Write::flush),
/// [`into_inner`](RedactingWriter::into_inner), or drop.
///
/// Once a partial line exceeds 64 KiB, its complete words up to there are redacted and forwarded,
/// followed by [`TRUNCATED`], and the rest is dropped up to the next newline. Text after the cut
/// could otherwise continue a body or a key whose start is no longer there to identify it.
pub struct RedactingWriter<W: Write> {
    inner: Option<W>,
    pending: Vec<u8>,
    /// Whether the current line was cut off and the rest of it is still to be dropped.
    discarding: bool,
    /// Passed to [`redact`].
    keep_markers: bool,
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
        let redacted = redact(&String::from_utf8_lossy(bytes), self.keep_markers);
        self.emit_raw(redacted.as_bytes())
    }

    fn emit_complete_lines(&mut self) -> io::Result<()> {
        if let Some(pos) = self.pending.iter().rposition(|&b| b == b'\n') {
            let lines: Vec<u8> = self.pending.drain(..=pos).collect();
            self.emit(&lines)?;
        }
        if self.pending.len() > MAX_PENDING_BYTES {
            self.discarding = true;
            let line = std::mem::take(&mut self.pending);
            let head = &line[..MAX_PENDING_BYTES];
            // Half of a key or an email address would not look like one, so the word at the cut
            // goes too. This also leaves no split UTF-8 character.
            let end = head
                .iter()
                .rposition(u8::is_ascii_whitespace)
                .map_or(0, |i| i + 1);
            self.emit(&head[..end])?;
            self.emit_raw(TRUNCATED.as_bytes())?;
        }
        Ok(())
    }

    fn emit_raw(&mut self, bytes: &[u8]) -> io::Result<()> {
        match self.inner.as_mut() {
            Some(inner) => inner.write_all(bytes),
            None => Ok(()),
        }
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
        let mut rest = buf;
        if self.discarding {
            let Some(newline) = buf.iter().position(|&b| b == b'\n') else {
                return Ok(buf.len());
            };
            self.discarding = false;
            // The newline still ends the truncated line.
            rest = &buf[newline..];
        }
        self.pending.extend_from_slice(rest);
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
        make_marker_keeping_writer(self.0.make_writer())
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

fn is_quote(b: u8) -> bool {
    matches!(b, b'"' | b'\'')
}

/// Length of the quote at `i`: 1 for `"` or `'`, 2 for a `Debug`-escaped `\"` or `\'`.
fn quote_len(bytes: &[u8], i: usize) -> Option<usize> {
    match bytes.get(i) {
        Some(&b) if is_quote(b) => Some(1),
        Some(b'\\') if bytes.get(i + 1).is_some_and(|&b| is_quote(b)) => Some(2),
        _ => None,
    }
}

/// After a key name ending at `i`, skips an optional closing quote (plain or
/// `Debug`-escaped), whitespace, one `=` or `:` separator, and whitespace. Returns the index
/// of the value, or `None` without a separator.
fn skip_separator(bytes: &[u8], mut i: usize) -> Option<usize> {
    if let Some(len) = quote_len(bytes, i) {
        i += len;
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

/// Finds the end of a `Debug`-escaped quoted string (`\"...\"`) whose opening backslash is at
/// `start`, such as a JSON string inside a `{:?}`-formatted string.
///
/// The backslashes before each quote decide what it is. One (or five, nine, ...) closes the
/// inner string: returns the index of that closing backslash. Three (or seven, ...) is an
/// escaped quote inside the inner string (`\\\"`, from JSON `\"`), which is skipped. An even
/// number ends the outer `Debug` string itself: returns the index of that quote. Returns
/// `bytes.len()` when unterminated.
fn escaped_quoted_end(bytes: &[u8], start: usize) -> usize {
    let quote = bytes[start + 1];
    let content = start + 2;
    for i in content..bytes.len() {
        if bytes[i] != quote {
            continue;
        }
        let run = bytes[content..i]
            .iter()
            .rev()
            .take_while(|&&b| b == b'\\')
            .count();
        match run % 4 {
            1 => return i - 1,
            3 => {}
            _ => return i,
        }
    }
    bytes.len()
}

/// Span of a quoted value at `i`, excluding its quotes, if one starts there.
fn quoted_span(bytes: &[u8], i: usize) -> Option<(usize, usize)> {
    match quote_len(bytes, i)? {
        1 => Some((i + 1, quoted_end(bytes, i).min(bytes.len()))),
        _ => Some((i + 2, escaped_quoted_end(bytes, i))),
    }
}

/// End of the text at `i` with any trailing line terminator left out.
fn text_end(bytes: &[u8], i: usize) -> usize {
    let mut end = bytes.len();
    while end > i && matches!(bytes[end - 1], b'\n' | b'\r') {
        end -= 1;
    }
    end
}

/// End of the line containing `i`.
fn line_end(bytes: &[u8], i: usize) -> usize {
    bytes[i..]
        .iter()
        .position(|&b| matches!(b, b'\n' | b'\r'))
        .map_or(bytes.len(), |p| i + p)
}

/// Returns `(value_start, value_end)` for the value at `i`. Quoted values exclude their
/// quotes. Unquoted values run to the next delimiter, treating quoted runs inside them (as in
/// `Some("a b")`) as opaque.
fn value_span(bytes: &[u8], i: usize) -> (usize, usize) {
    if let Some(span) = quoted_span(bytes, i) {
        return span;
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

/// The word (ASCII letters, digits, `_`) starting at `i`, if `i` is at a word boundary.
fn word_at(bytes: &[u8], i: usize) -> Option<&[u8]> {
    if i > 0 && is_word_byte(bytes[i - 1]) {
        return None;
    }
    let len = bytes[i..].iter().take_while(|&&b| is_word_byte(b)).count();
    (len > 0).then(|| &bytes[i..i + len])
}

fn word_in(word: &[u8], names: &[&str]) -> bool {
    names
        .iter()
        .any(|n| word.eq_ignore_ascii_case(n.as_bytes()))
}

fn is_sensitive_key(word: &[u8]) -> bool {
    word_in(word, SENSITIVE_KEYS) || has_sensitive_suffix(&String::from_utf8_lossy(word))
}

/// If the value at `v` is a `[REDACTED]` marker written by an earlier pass (the field
/// formatter), returns the index after it.
fn already_redacted(bytes: &[u8], v: usize) -> Option<usize> {
    let start = v + quote_len(bytes, v).unwrap_or(0);
    bytes[start..]
        .starts_with(REDACTED.as_bytes())
        .then(|| start + REDACTED.len())
}

fn header_marker_boundary(bytes: &[u8], after: usize, v: usize, next: usize, end: usize) -> bool {
    let tail = &bytes[next.min(end)..end];
    if tail
        .iter()
        .all(|b| b.is_ascii_whitespace() || matches!(b, b'"' | b'\'' | b'}' | b','))
    {
        return true;
    }
    if &bytes[after..v] != b"=" {
        return false;
    }
    match bytes.get(next) {
        None | Some(b'}' | b',') => true,
        Some(b' ') => {
            let start = next + 1;
            let mut k = start;
            while k < bytes.len()
                && (bytes[k].is_ascii_alphanumeric() || matches!(bytes[k], b'_' | b'.'))
            {
                k += 1;
            }
            k > start && bytes.get(k) == Some(&b'=')
        }
        _ => false,
    }
}

fn redact_key_values(
    input: &str,
    keep_markers: bool,
    whole_value_marker: bool,
    span_for: impl Fn(&[u8], &[u8], usize) -> Option<(usize, usize)>,
) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        if let Some(word) = word_at(bytes, i) {
            let after = i + word.len();
            if let Some(v) = skip_separator(bytes, after)
                && let Some((start, end)) = span_for(bytes, word, v)
            {
                if keep_markers
                    && let Some(next) = already_redacted(bytes, v)
                    && (!whole_value_marker || header_marker_boundary(bytes, after, v, next, end))
                {
                    i = next;
                    continue;
                }
                if end > start {
                    out.extend_from_slice(&bytes[copied..start]);
                    out.extend_from_slice(REDACTED.as_bytes());
                    copied = end;
                }
                i = end.max(after);
                continue;
            }
            i = after;
            continue;
        }
        i += 1;
    }
    out.extend_from_slice(&bytes[copied..]);
    String::from_utf8_lossy(&out).into_owned()
}

fn redact_headers(input: &str, keep_markers: bool) -> String {
    redact_key_values(input, keep_markers, true, |bytes, word, v| {
        word_in(word, HEADER_KEYS)
            .then(|| quoted_span(bytes, v).unwrap_or_else(|| (v, line_end(bytes, v))))
    })
}

/// Redacts the token segment of Zulip's temporary upload URLs,
/// `/user_uploads/temporary/<token>/<file>`, also when percent-encoded in a query string.
fn redact_temporary_uploads(input: &str) -> String {
    const MARKERS: &[&str] = &["/user_uploads/temporary/", "%2fuser_uploads%2ftemporary%2f"];
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        let Some(marker) = MARKERS
            .iter()
            .find(|m| starts_with_ignore_case(&bytes[i..], m))
        else {
            i += 1;
            continue;
        };
        // The token is URL-safe text; a `[REDACTED]` left by an earlier pass is not.
        let start = i + marker.len();
        let mut end = start;
        while end < bytes.len()
            && (bytes[end].is_ascii_alphanumeric()
                || matches!(bytes[end], b'-' | b'_' | b'.' | b'~'))
        {
            end += 1;
        }
        if end > start {
            out.extend_from_slice(&bytes[copied..start]);
            out.extend_from_slice(REDACTED.as_bytes());
            copied = end;
        }
        i = end;
    }
    out.extend_from_slice(&bytes[copied..]);
    String::from_utf8_lossy(&out).into_owned()
}

fn redact_sensitive_keys(input: &str, keep_markers: bool) -> String {
    redact_key_values(input, keep_markers, false, |bytes, word, v| {
        // Header values were handled in full by `redact_headers`.
        (is_sensitive_key(word) && !word_in(word, HEADER_KEYS)).then(|| {
            match quoted_span(bytes, v) {
                Some(span) => span,
                None if word_in(word, BODY_KEYS) => (v, text_end(bytes, v)),
                None => value_span(bytes, v),
            }
        })
    })
}

/// Bytes that end a URL embedded in free-form text: whitespace, quotes, angle brackets, a
/// backtick, and the backslash of a `Debug`-escaped quote.
fn ends_embedded_url(b: u8) -> bool {
    b.is_ascii_whitespace() || matches!(b, b'"' | b'\'' | b'<' | b'>' | b'`' | b'\\')
}

/// Redacts the query values and fragment of every `zulip://` URL, matching the scheme
/// case-insensitively. Parameter names made of ASCII letters, digits, `_`, `.`, and `-` are
/// kept (`email=[REDACTED]`); any other parameter is replaced whole. For a percent-encoded
/// `zulip%3A%2F%2F` everything after the marker is replaced, since its `&` and `=` are encoded
/// too.
fn redact_zulip_urls(input: &str) -> String {
    const PLAIN: &str = "zulip://";
    const ENCODED: &[&str] = &["zulip%3a%2f%2f", "zulip%253a%252f%252f"];
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        let at_boundary = i == 0 || !is_word_byte(bytes[i - 1]);
        let rest = &bytes[i..];
        let marker_len = if !at_boundary {
            None
        } else if starts_with_ignore_case(rest, PLAIN) {
            Some((PLAIN.len(), false))
        } else {
            ENCODED
                .iter()
                .find(|m| starts_with_ignore_case(rest, m))
                .map(|m| (m.len(), true))
        };
        let Some((len, encoded)) = marker_len else {
            i += 1;
            continue;
        };
        let start = i + len;
        let mut end = start;
        while end < bytes.len() && !ends_embedded_url(bytes[end]) {
            end += 1;
        }
        if encoded {
            if end > start {
                out.extend_from_slice(&bytes[copied..start]);
                out.extend_from_slice(REDACTED.as_bytes());
                copied = end;
            }
        } else {
            let auth_end = bytes[start..end]
                .iter()
                .position(|&b| matches!(b, b'/' | b'?' | b'#'))
                .map_or(end, |p| start + p);
            if let Some(at) = bytes[start..auth_end]
                .iter()
                .rposition(|&b| b == b'@')
                .map(|p| start + p)
            {
                out.extend_from_slice(&bytes[copied..start]);
                out.extend_from_slice(REDACTED.as_bytes());
                out.push(b'@');
                copied = at + 1;
            }
            if let Some(q) = bytes[start..end]
                .iter()
                .position(|&b| matches!(b, b'?' | b'#'))
                .map(|p| start + p)
            {
                out.extend_from_slice(&bytes[copied..=q]);
                out.extend_from_slice(redact_query(&bytes[q + 1..end]).as_bytes());
                copied = end;
            }
        }
        i = end.max(i + 1);
    }
    out.extend_from_slice(&bytes[copied..]);
    String::from_utf8_lossy(&out).into_owned()
}

/// `query` with every value replaced by `[REDACTED]`. Parameters are split on `&` and `;`.
fn redact_query(query: &[u8]) -> String {
    let is_name_byte = |b: &u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-');
    let mut out = String::with_capacity(query.len());
    let mut start = 0;
    for (idx, &b) in query.iter().chain(std::iter::once(&b'&')).enumerate() {
        if !matches!(b, b'&' | b';') {
            continue;
        }
        let param = &query[start..idx.min(query.len())];
        match param.iter().position(|&c| c == b'=') {
            Some(eq) if eq > 0 && param[..eq].iter().all(is_name_byte) => {
                out.push_str(&String::from_utf8_lossy(&param[..=eq]));
                out.push_str(REDACTED);
            }
            _ if param.is_empty() => {}
            _ => out.push_str(REDACTED),
        }
        if idx < query.len() {
            out.push(b as char);
        }
        start = idx + 1;
    }
    out
}

/// Redacts values of sensitive keys written with a percent-encoded `=`, as when a login URL is
/// itself a query parameter: `next=%2F%3Fmobile_flow_otp%3D<otp>%26x%3D1`. The key may follow a
/// percent-encoded `?` or `&` (single or double encoded). The value runs to the next `&`,
/// encoded `&`, or end of the embedded URL.
fn redact_encoded_params(input: &str) -> String {
    const EQUALS: &[&str] = &["%3d", "%253d"];
    const AMPERSANDS: &[&str] = &["%26", "%2526"];
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        let Some(sep) = EQUALS
            .iter()
            .find(|m| starts_with_ignore_case(&bytes[i..], m))
        else {
            i += 1;
            continue;
        };
        let mut word_start = i;
        while word_start > copied && is_word_byte(bytes[word_start - 1]) {
            word_start -= 1;
        }
        // Skip the hex digits of an escape such as `%3F` or `%253F` glued to the key.
        let mut name_start = word_start;
        if word_start > 0 && bytes[word_start - 1] == b'%' {
            if starts_with_ignore_case(&bytes[word_start..i], "25") {
                name_start += 2;
            }
            name_start = (name_start + 2).min(i);
        }
        let start = i + sep.len();
        if !is_sensitive_key(&bytes[name_start..i]) {
            i = start;
            continue;
        }
        let mut end = start;
        while end < bytes.len()
            && bytes[end] != b'&'
            && !ends_embedded_url(bytes[end])
            && !AMPERSANDS
                .iter()
                .any(|m| starts_with_ignore_case(&bytes[end..], m))
        {
            end += 1;
        }
        if end > start {
            out.extend_from_slice(&bytes[copied..start]);
            out.extend_from_slice(REDACTED.as_bytes());
            copied = end;
        }
        i = end.max(start);
    }
    out.extend_from_slice(&bytes[copied..]);
    String::from_utf8_lossy(&out).into_owned()
}

fn is_email_local_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-')
}

fn is_email_domain_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '.' | '-')
}

/// Length of the `@` marker at the start of `s`: 1 for `@`, 3 for `%40`, 5 for `%2540`.
fn at_marker_len(s: &str) -> Option<usize> {
    if s.starts_with('@') {
        Some(1)
    } else if s.starts_with("%40") {
        Some(3)
    } else if s.starts_with("%2540") {
        Some(5)
    } else {
        None
    }
}

/// An IDNA label such as `xn--p1ai`: `xn--` followed by ASCII letters, digits, and `-`.
fn is_punycode_label(label: &str) -> bool {
    label.len() > 4
        && label.as_bytes()[..4].eq_ignore_ascii_case(b"xn--")
        && label[4..]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn redact_emails(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut copied = 0;
    let mut i = 0;
    while i < input.len() {
        let Some(marker) = at_marker_len(&input[i..]) else {
            i += input[i..].chars().next().map_or(1, char::len_utf8);
            continue;
        };
        let mut start = i;
        for (idx, c) in input[copied..i].char_indices().rev() {
            if !is_email_local_char(c) {
                break;
            }
            start = copied + idx;
        }
        let domain_start = i + marker;
        let mut end = domain_start;
        for (idx, c) in input[domain_start..].char_indices() {
            if !is_email_domain_char(c) {
                break;
            }
            end = domain_start + idx + c.len_utf8();
        }
        end = domain_start + input[domain_start..end].trim_end_matches(['.', '-']).len();
        let domain = &input[domain_start..end];
        let valid_domain = domain.rfind('.').is_some_and(|dot| {
            let tld = &domain[dot + 1..];
            dot > 0
                && tld.chars().count() >= 2
                && (tld.chars().all(char::is_alphabetic) || is_punycode_label(tld))
        });
        if start < i && valid_domain {
            out.push_str(&input[copied..start]);
            out.push_str(REDACTED_EMAIL);
            copied = end;
            i = end;
        } else {
            i += marker;
        }
    }
    out.push_str(&input[copied..]);
    out
}

fn is_base64_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'-' | b'_')
}

fn is_bearer_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'~' | b'+' | b'/' | b'=' | b'-' | b'_')
}

/// Redacts `Basic <base64>` and `Bearer <token>` credentials that are not preceded by an
/// `Authorization` key. Tokens shorter than 8 bytes are left alone.
fn redact_standalone_schemes(input: &str) -> String {
    const MIN_TOKEN_LEN: usize = 8;
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        let at_boundary = i == 0 || !is_word_byte(bytes[i - 1]);
        if at_boundary {
            let rest = &bytes[i..];
            let scheme = if starts_with_ignore_case(rest, "basic") {
                Some(("basic", is_base64_byte as fn(u8) -> bool))
            } else if starts_with_ignore_case(rest, "bearer") {
                Some(("bearer", is_bearer_byte as fn(u8) -> bool))
            } else {
                None
            };
            if let Some((name, is_token_byte)) = scheme {
                let after = i + name.len();
                let token_start = skip_whitespace(bytes, after);
                if token_start > after {
                    let mut end = token_start;
                    while end < bytes.len() && is_token_byte(bytes[end]) {
                        end += 1;
                    }
                    if end - token_start >= MIN_TOKEN_LEN {
                        out.extend_from_slice(&bytes[copied..token_start]);
                        out.extend_from_slice(REDACTED.as_bytes());
                        copied = end;
                        i = end;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }
    out.extend_from_slice(&bytes[copied..]);
    String::from_utf8_lossy(&out).into_owned()
}

/// Shortest run of ASCII letters and digits redacted as a token: the length of a Zulip API key.
/// `zapi::error` uses the same rule. A run may have no digit, as 1 in 278 random keys do, and may
/// be longer than a key when one sits next to other letters or digits.
const MIN_TOKEN_RUN: usize = 32;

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
        // Runs are split at `_` too, so `prefix_<key>` is caught.
        if i - start >= MIN_TOKEN_RUN {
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

        let letters = "abcdefghijklmnopqrstuvwxyzABCDEF";
        assert_eq!(letters.len(), MIN_TOKEN_RUN);
        for token in [
            letters.to_owned(),
            "0123456789".repeat(4),
            format!("id7{KEY}"),
            format!("{KEY}x"),
            format!("{KEY}{KEY}"),
        ] {
            let out = redact_str(&format!("key {token}, end"));
            assert_eq!(out, format!("key {REDACTED}, end"), "{token}");
        }
        let short = &letters[1..];
        assert_eq!(redact_str(short), short);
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
    fn redacts_non_ascii_emails() {
        for input in ["user@exämple.com", "josé@büro.de", "a%40b.org"] {
            assert_eq!(redact_str(input), REDACTED_EMAIL, "{input}");
        }
        assert_eq!(redact_str("x josé@büro.de."), "x [REDACTED_EMAIL].");
    }

    #[test]
    fn redacts_standalone_basic_and_bearer() {
        let out = redact_str("sent Basic dXNlcjpwYXNz and bearer abc.def-ghi_jkl=");
        assert_eq!(out, "sent Basic [REDACTED] and bearer [REDACTED]");
        assert_eq!(redact_str("Basic idea"), "Basic idea");
    }

    #[test]
    fn redacts_login_deep_link() {
        let out = redact_str(
            "zulip://login?otp_encrypted_api_key=0a1b2c&email=owner%40zune.test&user_id=1&realm=x",
        );
        assert_eq!(
            out,
            "zulip://login?otp_encrypted_api_key=[REDACTED]&email=[REDACTED]&user_id=[REDACTED]&realm=[REDACTED]"
        );
    }

    #[test]
    fn redacts_login_deep_link_in_free_form_text_in_any_order() {
        let otp = "9f8E7d6C5b4A39281706f5e4d3c2b1a09f8e7d6c5b4a39281706f5e4d3c2b1a0";
        for query in [
            format!(
                "realm=https%3A%2F%2Fchat.zune.test&user_id=42&email=owner%40zune.test&otp_encrypted_api_key={otp}"
            ),
            format!(
                "user_id=42&otp_encrypted_api_key={otp}&realm=https%3A%2F%2Fchat.zune.test&email=owner%40zune.test"
            ),
            format!(
                "email=owner@zune.test;realm=https://chat.zune.test/;user_id=42;otp_encrypted_api_key={otp}"
            ),
        ] {
            for scheme in ["zulip", "ZULIP", "Zulip"] {
                let input = format!("opening {scheme}://login?{query} from the browser (ok)");
                let out = redact_str(&input);
                assert_clean(&out, &[otp, "owner", "zune.test", "42"]);
                assert!(
                    out.starts_with(&format!("opening {scheme}://login?")),
                    "{out}"
                );
                assert!(out.ends_with(" from the browser (ok)"), "{out}");
                for name in ["otp_encrypted_api_key=", "user_id=", "realm="] {
                    assert!(
                        out.contains(&format!("{name}[REDACTED]")),
                        "{name} in {out}"
                    );
                }
            }
        }
        // Quoted, Debug-escaped, and fragment forms.
        let out = redact_str(r#"link: "zulip://login?user_id=7&realm=r1""#);
        assert_eq!(
            out,
            r#"link: "zulip://login?user_id=[REDACTED]&realm=[REDACTED]""#
        );
        let out = redact_str(r#"event: "{\"url\": \"zulip://login?user_id=7&realm=r1\"}""#);
        assert_clean(&out, &["=7", "r1"]);
        let out = redact_str("zulip://login#user_id=7&realm=r1");
        assert_eq!(out, "zulip://login#user_id=[REDACTED]&realm=[REDACTED]");
        // Odd parameters are replaced whole; the path and other URLs stay readable.
        let out = redact_str("zulip://login?bare&%75ser_id=7&=x https://z.test/?user_id=7");
        assert_eq!(
            out,
            "zulip://login?[REDACTED]&[REDACTED]&[REDACTED] https://z.test/?user_id=7"
        );
        assert_eq!(redact_str("zulip://login"), "zulip://login");
        assert_eq!(
            redact_str("notzulip://x?user_id=1"),
            "notzulip://x?user_id=1"
        );
    }

    #[test]
    fn redacts_percent_encoded_login_urls() {
        let out = redact_str("redirect=zulip%3A%2F%2Flogin%3Fuser_id%3D5%26realm%3Dr1 done");
        assert_eq!(out, "redirect=zulip%3A%2F%2F[REDACTED] done");
        let out = redact_str("next=zulip%253A%252F%252Flogin%253Femail%253Da%252540b.test");
        assert_eq!(out, "next=zulip%253A%252F%252F[REDACTED]");
    }

    #[test]
    fn redacts_mobile_flow_otp_everywhere() {
        let lower = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let upper = lower.to_ascii_uppercase();
        let short = "a1B2c3";
        for otp in [lower, upper.as_str(), short] {
            for input in [
                format!("GET /accounts/login/sso/?mobile_flow_otp={otp}&next=%2F"),
                format!("GET /accounts/login/sso/?next=%2F&mobile_flow_otp={otp}"),
                format!("GET /accounts/login/sso/?next=%2F&MOBILE_FLOW_OTP={otp}&x=1"),
                format!("sso start mobile_flow_otp: {otp} for owner%40zune.test"),
                format!("next=%2Faccounts%2Flogin%2F%3Fmobile_flow_otp%3D{otp}%26x%3D1"),
                format!("next=%2F%3Fx%3D1%26Mobile_Flow_Otp%3d{otp}"),
                format!("u=%252F%253Fmobile_flow_otp%253D{otp}%2526x%253D1"),
                format!(r#"{{"mobile_flow_otp": "{otp}", "email": "owner%40zune.test"}}"#),
            ] {
                let out = redact_str(&input);
                assert_clean(&out, &[otp, "owner"]);
                assert!(out.contains(REDACTED), "{input} -> {out}");
            }
        }
        // The rest of an encoded query survives.
        let out = redact_str(&format!("next=%2F%3Fmobile_flow_otp%3D{short}%26x%3D1"));
        assert_eq!(out, "next=%2F%3Fmobile_flow_otp%3D[REDACTED]%26x%3D1");
        // Non-sensitive encoded keys are left alone.
        let out = redact_str("next=%2F%3Fstream%3Dgeneral%26topic%3Dhi");
        assert_eq!(out, "next=%2F%3Fstream%3Dgeneral%26topic%3Dhi");
    }

    #[test]
    fn writer_redacts_login_deep_links() -> io::Result<()> {
        let mut writer = make_redacting_writer(Vec::new());
        writer.write_all(b"INFO sso: opened zulip://login?user_id=9&realm=r9 ok\n")?;
        let out = String::from_utf8_lossy(&writer.into_inner()?).into_owned();
        assert_eq!(
            out,
            "INFO sso: opened zulip://login?user_id=[REDACTED]&realm=[REDACTED] ok\n"
        );
        Ok(())
    }

    #[test]
    fn redacts_temporary_upload_tokens() {
        let out = redact_str(
            "GET /user_uploads/temporary/AbC123xyzToken/a.png and https://z.test/user_uploads/temporary/T0k3n?x=1",
        );
        assert_eq!(
            out,
            "GET /user_uploads/temporary/[REDACTED]/a.png and https://z.test/user_uploads/temporary/[REDACTED]?x=1"
        );
        let out = redact_str("next=%2Fuser_uploads%2Ftemporary%2FsecretTok%2Fa.png");
        assert_eq!(out, "next=%2Fuser_uploads%2Ftemporary%2F[REDACTED]%2Fa.png");
    }

    #[test]
    fn redacts_new_keys_and_suffixes() {
        for (input, leak) in [
            ("url?sig=s1g&x=1", "s1g"),
            ("signature=abc123", "abc123"),
            ("access_token: at-1", "at-1"),
            ("refresh_token=rt-1", "rt-1"),
            ("key=k-1", "k-1"),
            ("otp=0011", "0011"),
            ("pass=hunter2", "hunter2"),
            ("set_cookie=sc-1", "sc-1"),
            ("proxy_authorization=pa-1", "pa-1"),
            ("sender_email=x-at-y", "x-at-y"),
            ("user_api_key=uk-1", "uk-1"),
            ("CSRF_TOKEN=ct-1", "ct-1"),
            ("db_password=dp-1", "dp-1"),
            ("client_secret=cs-1", "cs-1"),
            ("session_cookie=sc-2", "sc-2"),
        ] {
            let out = redact_str(input);
            assert_clean(&out, &[leak]);
            assert!(out.contains(REDACTED), "{input} -> {out}");
        }
        assert!(is_sensitive_field("Sender_Email"));
        assert!(is_sensitive_field("signature"));
        assert!(!is_sensitive_field("queue_id"));
        assert_eq!(redact_str("monkey=1 keystore=2"), "monkey=1 keystore=2");
    }

    #[test]
    fn redacts_debug_escaped_json() {
        let out = redact_str(r#"payload: "{\"api_key\": \"k-1 x\", \"note\": \"ok\"}""#);
        assert_clean(&out, &["k-1"]);
        assert!(out.contains(r#"\"note\": \"ok\""#), "{out}");
    }

    #[test]
    fn header_values_run_to_end_of_line_or_quote() {
        for input in [
            "Cookie: session=s3ss; csrftoken=csrf9",
            "set-cookie: session=s3ss; Path=/; HttpOnly csrf9",
            "Authorization: Digest username=\"u\", response=\"s3ss\" csrf9",
            "authorization: Token s3ss csrf9",
            "Proxy-Authorization: Basic s3ss csrf9",
        ] {
            let out = redact_str(&format!("{input}\nnext line"));
            assert_clean(&out, &["s3ss", "csrf9"]);
            assert!(out.ends_with("\nnext line"), "{out}");
        }
        let out = redact_str(r#"{"cookie": "a=s3ss; b=csrf9", "host": "z.test"}"#);
        assert_eq!(out, r#"{"cookie": "[REDACTED]", "host": "z.test"}"#);
    }

    #[test]
    fn unquoted_bodies_run_across_lines() {
        let out = redact_str("event content=hello secret plan\nline two\n");
        assert_eq!(out, "event content=[REDACTED]\n");
        // A body that starts with the marker cannot shield the rest.
        let out = redact_str("content=[REDACTED] secret plan");
        assert_clean(&out, &["secret"]);
    }

    #[test]
    fn redacts_punycode_domains_and_underscore_tokens() {
        assert_eq!(
            redact_str("to user@example.xn--p1ai now"),
            "to [REDACTED_EMAIL] now"
        );
        assert_eq!(
            redact_str("to user@xn--bcher-kva.example"),
            "to [REDACTED_EMAIL]"
        );
        assert_eq!(
            redact_str(&format!("prefix_{KEY}_suffix")),
            "prefix_[REDACTED]_suffix"
        );
    }

    #[test]
    fn writer_redacts_multi_line_events_as_a_whole() -> io::Result<()> {
        let mut writer = make_redacting_writer(Vec::new());
        writer.write_all(b"INFO content=hello secret\nline two of the body\n")?;
        let out = String::from_utf8_lossy(&writer.into_inner()?).into_owned();
        assert_eq!(out, "INFO content=[REDACTED]\n");
        Ok(())
    }

    #[test]
    fn writer_ignores_forged_markers() -> io::Result<()> {
        let mut writer = make_redacting_writer(Vec::new());
        writer.write_all(b"content=[REDACTED] secret body\n")?;
        writer.write_all(b"Cookie: [REDACTED]; sid=s3cr3t\n")?;
        writer.write_all(b"content=\"[REDACTED]\" ok\n")?;
        let out = String::from_utf8_lossy(&writer.into_inner()?).into_owned();
        assert_clean(&out, &["secret body", "s3cr3t"]);
        assert_eq!(
            out,
            "content=[REDACTED]\nCookie: [REDACTED]\ncontent=\"[REDACTED]\" ok\n"
        );
        Ok(())
    }

    #[test]
    fn escaped_json_strings_end_at_the_right_quote() {
        let debug = format!("{:?}", r#"{"password": "abc\"TAIL", "note": "ok"}"#);
        let out = redact_str(&debug);
        assert_clean(&out, &["abc", "TAIL"]);
        assert!(out.contains(r#"\"note\": \"ok\""#), "{out}");
        // An inner string left open ends with the outer Debug string.
        let out = redact_str(r#"x "{\"password\": \"abc" tail"#);
        assert_eq!(out, r#"x "{\"password\": \"[REDACTED]" tail"#);
    }

    #[test]
    fn writer_never_splits_a_character_at_the_cap() -> io::Result<()> {
        let mut writer = make_redacting_writer(Vec::new());
        // The cap falls in the middle of a 4-byte character.
        let pad = "a ".repeat(MAX_PENDING_BYTES / 2 - 1);
        writer.write_all(pad.as_bytes())?;
        let emoji = "\u{1f389}".as_bytes();
        writer.write_all(&emoji[..3])?;
        writer.write_all(&emoji[3..])?;
        writer.write_all(b"\nnext \xf0\x9f\x8e\x89\n")?;
        let out = String::from_utf8_lossy(&writer.into_inner()?).into_owned();
        assert_eq!(out, format!("{pad}{TRUNCATED}\nnext \u{1f389}\n"));
        Ok(())
    }

    #[test]
    fn writer_caps_partial_lines() -> io::Result<()> {
        let mut writer = make_redacting_writer(Vec::new());
        let chunk = format!("{KEY} ").repeat(1000);
        for _ in 0..4 {
            writer.write_all(chunk.as_bytes())?;
            assert!(writer.pending.len() <= MAX_PENDING_BYTES);
        }
        writer.flush()?;
        writer.write_all(b"still the same line\nnext line")?;
        let out = String::from_utf8_lossy(&writer.into_inner()?).into_owned();
        assert_clean(&out, &[&KEY[..8], "same line"]);
        assert_eq!(out.matches(TRUNCATED).count(), 1);
        assert!(out.ends_with(&format!("{TRUNCATED}\nnext line")), "{out}");
        Ok(())
    }

    #[test]
    fn writer_drops_what_follows_the_cap() -> io::Result<()> {
        // Each secret starts before the cap and ends after it.
        for (label, secret) in [
            ("content=", "hello secret plan of the owner"),
            ("content=\"", "hello secret plan of the owner\""),
            ("api_key=", KEY),
            ("bare ", KEY),
            ("mail ", "some.one@example.co.uk"),
        ] {
            for before_cap in [0, 7, 12] {
                let pad = ". ".repeat(MAX_PENDING_BYTES);
                let pad = &pad[..MAX_PENDING_BYTES - label.len() - before_cap];
                let line = format!("{pad}{label}{secret} tail");
                for chunk_len in [1000, line.len()] {
                    let mut writer = make_redacting_writer(Vec::new());
                    for chunk in line.as_bytes().chunks(chunk_len) {
                        writer.write_all(chunk)?;
                    }
                    writer.write_all(b"\nnext\n")?;
                    let out = String::from_utf8_lossy(&writer.into_inner()?).into_owned();
                    let end = &out[out.len() - 60..];
                    let leaks = ["hello", "secret", "plan", "owner", "abcd", "some", "tail"];
                    assert_clean(end, &leaks);
                    assert!(end.ends_with(&format!("{TRUNCATED}\nnext\n")), "{end}");
                }
            }
        }
        Ok(())
    }

    #[test]
    fn writer_keeps_a_long_line_written_at_once() -> io::Result<()> {
        let mut writer = make_redacting_writer(Vec::new());
        let words = "word ".repeat(MAX_PENDING_BYTES / 4);
        writer.write_all(format!("{words}{KEY} end\n").as_bytes())?;
        let out = String::from_utf8_lossy(&writer.into_inner()?).into_owned();
        assert_eq!(out, format!("{words}{REDACTED} end\n"));
        Ok(())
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

    /// Answering `never` is what keeps a filtered line from being looked at again.
    #[test]
    fn filtered_callsites_are_never_of_interest() {
        let everything = tracing_subscriber::fmt()
            .with_max_level(LevelFilter::TRACE)
            .with_writer(io::sink)
            .finish();
        let (own, other, warning) = tracing::subscriber::with_default(everything, || {
            (
                tracing::debug_span!(target: "zsync::events", "own"),
                tracing::debug_span!(target: "hyper_util::client", "other"),
                tracing::warn_span!(target: "hyper_util::client", "warning"),
            )
        });
        let filter = TargetFilter {
            inner: tracing_subscriber::fmt()
                .with_max_level(LevelFilter::DEBUG)
                .with_writer(io::sink)
                .finish(),
            level: LevelFilter::DEBUG,
        };
        let never = |span: &tracing::Span| {
            let metadata = span.metadata().map(|m| filter.register_callsite(m));
            metadata.map(|interest| interest.is_never())
        };
        assert_eq!(never(&own), Some(false));
        assert_eq!(never(&other), Some(true));
        assert_eq!(never(&warning), Some(false));
    }

    #[test]
    fn only_whole_crate_names_are_piluz_targets() {
        for target in PILUZ_TARGETS {
            assert!(is_piluz_target(target));
            assert!(is_piluz_target(&format!("{target}::module::inner")));
        }
        for target in [
            "",
            "::app",
            "apps",
            "app_core::net",
            "hyper::app",
            "zapi:x",
            "rune",
        ] {
            assert!(!is_piluz_target(target), "{target:?}");
        }
    }

    #[test]
    fn redacts_zulip_url_userinfo_and_double_encoded_emails() {
        for (input, forbidden) in [
            ("zulip://alice:hunter2@login", &["alice", "hunter2"][..]),
            (
                "zulip://alice:hunter2@login?email=owner%40zune.test",
                &["alice", "hunter2", "owner", "zune.test"],
            ),
            (
                "redirect=https%3A%2F%2Fzune.test%2F%3Fwho%3Downer%2540zune.test",
                &["owner", "zune.test"],
            ),
        ] {
            let out = redact_str(input);
            for secret in forbidden {
                assert!(!out.contains(secret), "{secret} leaked in {out:?}");
            }
        }
    }

    #[test]
    fn writer_drops_oversized_line_without_ascii_whitespace() -> io::Result<()> {
        for sep in ["_", "\u{3000}"] {
            let chunk = format!("secret_prefix{sep}{}", "a".repeat(70 * 1024));
            let mut writer = make_redacting_writer(Vec::<u8>::new());
            writer.write_all(chunk.as_bytes())?;
            writer.write_all(b"\nnext=ok\n")?;
            let out = String::from_utf8_lossy(&writer.into_inner()?).into_owned();
            assert!(!out.contains("secret_prefix"), "{out}");
            assert!(out.contains(&format!("{TRUNCATED}\nnext=ok\n")), "{out}");
        }
        Ok(())
    }

    #[test]
    fn redact_headers_requires_marker_to_cover_whole_value() {
        assert_eq!(
            redact_headers("Cookie: [REDACTED]; sid=supersecret", true),
            "Cookie: [REDACTED]"
        );
        assert_eq!(
            redact_headers("Cookie: [REDACTED]", true),
            "Cookie: [REDACTED]"
        );
        assert_eq!(
            redact_headers("authorization=[REDACTED] secret", true),
            "authorization=[REDACTED]"
        );
        assert_eq!(
            redact_headers("authorization=[REDACTED] queue_id=\"q1\"", true),
            "authorization=[REDACTED] queue_id=\"q1\""
        );
    }
}
