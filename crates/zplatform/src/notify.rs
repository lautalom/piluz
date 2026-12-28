//! System notifications through `rune-notify`, or on Linux straight through D-Bus when the
//! notification server has a reply box, plus the `piluz://` conversation links that notification
//! clicks and replies carry back to the app.
//!
//! Nothing in this module logs a notification's title, body, tag, or deep link, the payload of a
//! click, or the text of a reply. Deep links name an Account and a topic, so [`DeepLinkTarget`]'s
//! `Debug` output redacts both.

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Once};

use rune_notify::{Click, Identity, Notification};

use crate::{NotificationRequest, Notifier, PlatformError};

#[cfg(target_os = "linux")]
mod linux;

/// Reverse-DNS id Piluz registers as its notification identity and Linux desktop entry
/// (`app.piluz.client.desktop`).
pub const APP_IDENTITY_ID: &str = "app.piluz.client";

/// Display name shown on notifications where the platform takes it from the identity.
const APP_DISPLAY_NAME: &str = "Piluz";

/// User-info key holding the `piluz://` link a click should open.
const DEEP_LINK_KEY: &str = "deep_link";

static REGISTER_IDENTITY: Once = Once::new();

/// Ids for notifications without a tag, so an untagged notification never replaces another.
static NEXT_UNTAGGED_ID: AtomicU64 = AtomicU64::new(1);

type AvailableFn = dyn Fn() -> bool + Send + Sync;
type PostFn = dyn Fn(&Notification) -> bool + Send + Sync;
type ClickFn = dyn Fn(String) + Send + Sync;
#[cfg(target_os = "linux")]
type ReplyFn = dyn Fn(NotificationReply) + Send + Sync;

/// [`Notifier`] over `rune-notify`: `UNUserNotificationCenter` on macOS, toasts on Windows, and
/// `org.freedesktop.Notifications` on Linux.
pub struct RuneNotifier {
    available: Box<AvailableFn>,
    post: Box<PostFn>,
}

impl RuneNotifier {
    /// The platform notifier. The first call registers Piluz's identity with the OS; a failed
    /// registration (for example on a headless session) is logged and ignored, and macOS takes
    /// the identity from the app bundle, so unbundled runs only report unavailable. Every call
    /// asks `rune-notify` to start probing the notification server without blocking.
    pub fn system() -> Self {
        REGISTER_IDENTITY.call_once(|| {
            if rune_notify::register(&Identity::new(APP_IDENTITY_ID, APP_DISPLAY_NAME)).is_err() {
                tracing::debug!("notification identity registration failed");
            }
        });
        rune_notify::prepare();
        Self {
            available: Box::new(rune_notify::available),
            post: Box::new(rune_notify::post),
        }
    }

    #[cfg(test)]
    fn with_backend(available: Box<AvailableFn>, post: Box<PostFn>) -> Self {
        Self { available, post }
    }
}

impl fmt::Debug for RuneNotifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RuneNotifier").finish_non_exhaustive()
    }
}

impl Notifier for RuneNotifier {
    fn is_available(&self) -> bool {
        (self.available)()
    }

    fn notify(&self, req: NotificationRequest) -> Result<(), PlatformError> {
        let notification = build_notification(req);
        if (self.post)(&notification) {
            Ok(())
        } else {
            Err(PlatformError::Unavailable("notifications unavailable"))
        }
    }
}

/// Maps a request onto a `rune-notify` notification. The tag becomes the notification id so a
/// newer notification for the same Conversation replaces the older one. The reply label is unused,
/// because this backend shows no reply box.
fn build_notification(req: NotificationRequest) -> Notification {
    let NotificationRequest {
        title,
        body,
        deep_link,
        tag,
        reply_label: _,
    } = req;
    let id = tag.filter(|t| !t.is_empty()).unwrap_or_else(|| {
        let n = NEXT_UNTAGGED_ID.fetch_add(1, Ordering::Relaxed);
        format!("untagged-{n}")
    });
    let notification = Notification::new(id, title).body(body);
    match deep_link {
        Some(link) => notification.info(DEEP_LINK_KEY, link),
        None => notification,
    }
}

/// The `piluz://` link a click carries, if the clicked notification had one.
fn click_deep_link(click: &Click) -> Option<String> {
    click.get(DEEP_LINK_KEY).map(str::to_owned)
}

/// Calls `f` with the deep link of every clicked Piluz notification that has one. Clicks without
/// a link are dropped. `f` may run on any thread, so it should only hand the link to the UI loop.
/// Installing a new handler replaces the previous one.
pub fn install_click_handler(f: impl Fn(String) + Send + Sync + 'static) {
    let f: Arc<ClickFn> = Arc::new(f);
    #[cfg(target_os = "linux")]
    linux::set_click_handler(Arc::clone(&f));
    rune_notify::on_click(move |click| {
        if let Some(link) = click_deep_link(&click) {
            f(link);
        }
    });
}

/// A reply typed into a notification.
#[derive(Clone, PartialEq, Eq)]
pub struct NotificationReply {
    /// The `piluz://` link of the notification, which names the Conversation to reply in.
    pub deep_link: String,
    /// The text as typed, which may be blank.
    pub text: String,
}

impl fmt::Debug for NotificationReply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NotificationReply")
            .field("deep_link", &"[REDACTED]")
            .field("text", &"[REDACTED]")
            .finish()
    }
}

/// Calls `f` with every reply typed into a Piluz notification. Only Linux notification servers
/// with the `inline-reply` capability offer a reply box, so on other systems `f` is never called.
/// `f` may run on any thread, so it should only hand the reply to the UI loop. Installing a new
/// handler replaces the previous one.
pub fn install_reply_handler(f: impl Fn(NotificationReply) + Send + Sync + 'static) {
    #[cfg(target_os = "linux")]
    linux::set_reply_handler(Arc::new(f));
    #[cfg(not(target_os = "linux"))]
    drop(f);
}

/// Whether a Piluz window is in front and focused. Always false on Linux at the pinned Rune
/// revision. Call it on the main thread.
pub fn app_focused() -> bool {
    rune_notify::app_focused()
}

/// Brings the main window forward. Call it on the main thread, never directly inside the click
/// handler.
pub fn bring_to_front() {
    rune_notify::bring_to_front();
}

/// [`Notifier`] that records requests in memory, for headless runs and tests. Clones share the
/// same record.
#[derive(Clone)]
pub struct MemoryNotifier {
    sent: Arc<Mutex<Vec<NotificationRequest>>>,
    available: Arc<AtomicBool>,
}

impl Default for MemoryNotifier {
    fn default() -> Self {
        Self {
            sent: Arc::default(),
            available: Arc::new(AtomicBool::new(true)),
        }
    }
}

impl MemoryNotifier {
    pub fn new() -> Self {
        Self::default()
    }

    /// Makes later [`Notifier::notify`] calls fail with [`PlatformError::Unavailable`] (or
    /// succeed again) without recording anything.
    pub fn set_available(&self, available: bool) {
        self.available.store(available, Ordering::Relaxed);
    }

    /// Every request recorded so far, oldest first.
    pub fn sent(&self) -> Vec<NotificationRequest> {
        self.sent.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// How many requests were recorded.
    pub fn len(&self) -> usize {
        self.sent.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl fmt::Debug for MemoryNotifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemoryNotifier")
            .field("sent", &self.len())
            .finish()
    }
}

impl Notifier for MemoryNotifier {
    fn is_available(&self) -> bool {
        self.available.load(Ordering::Relaxed)
    }

    fn notify(&self, req: NotificationRequest) -> Result<(), PlatformError> {
        if !self.is_available() {
            return Err(PlatformError::Unavailable("notifications unavailable"));
        }
        self.sent
            .lock()
            .map_err(|_| PlatformError::Poisoned)?
            .push(req);
        Ok(())
    }
}

/// The notifier the app uses: system notifications via Rune. On Linux outside Flatpak,
/// notifications of a Conversation get a reply box when the notification server has the
/// `inline-reply` capability. Finding that out does not block. Headless runs must use
/// [`MemoryNotifier`] instead, because this connects to the session bus.
pub fn default_notifier() -> Box<dyn Notifier> {
    let rune = RuneNotifier::system();
    #[cfg(target_os = "linux")]
    let notifier = linux::with_inline_reply(rune, linux::sandboxed(), linux::session_bus());
    #[cfg(not(target_os = "linux"))]
    let notifier = Box::new(rune);
    notifier
}

/// The Conversation a `piluz://` link opens.
///
/// Link forms, with the account id and topic percent-encoded:
///
/// - `piluz://conversation/<account_id>/channel/<channel_id>/topic/<topic>`
/// - `piluz://conversation/<account_id>/dm/<user_id>,<user_id>,...`
///
/// A self-DM lists one user id. Ids are positive decimal integers without leading zeros, and a
/// DM list has no duplicates. An empty topic (Zulip's "general chat") leaves the final segment
/// empty, as in `.../topic/`. Empty account ids have no link form.
#[derive(Clone, PartialEq, Eq, Hash)]
pub enum DeepLinkTarget {
    ChannelTopic {
        account_id: String,
        channel_id: u64,
        topic: String,
    },
    DirectMessage {
        account_id: String,
        user_ids: Vec<u64>,
    },
}

impl fmt::Debug for DeepLinkTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ChannelTopic { channel_id, .. } => f
                .debug_struct("ChannelTopic")
                .field("account_id", &"[REDACTED]")
                .field("channel_id", channel_id)
                .field("topic", &"[REDACTED]")
                .finish(),
            Self::DirectMessage { user_ids, .. } => f
                .debug_struct("DirectMessage")
                .field("account_id", &"[REDACTED]")
                .field("user_count", &user_ids.len())
                .finish(),
        }
    }
}

const LINK_PREFIX: &str = "piluz://conversation/";

/// Upper bound on accepted link length. Real links are far shorter; this caps parsing work on
/// hostile input.
const MAX_LINK_LEN: usize = 8 * 1024;

/// Builds the `piluz://` link for `target`. For every target that has a link form,
/// `parse_deep_link(&format_deep_link(t)) == Some(t)`.
pub fn format_deep_link(target: &DeepLinkTarget) -> String {
    match target {
        DeepLinkTarget::ChannelTopic {
            account_id,
            channel_id,
            topic,
        } => format!(
            "{LINK_PREFIX}{}/channel/{channel_id}/topic/{}",
            percent_encode(account_id),
            percent_encode(topic)
        ),
        DeepLinkTarget::DirectMessage {
            account_id,
            user_ids,
        } => {
            let ids: Vec<String> = user_ids.iter().map(u64::to_string).collect();
            format!(
                "{LINK_PREFIX}{}/dm/{}",
                percent_encode(account_id),
                ids.join(",")
            )
        }
    }
}

/// Parses a link made by [`format_deep_link`]. Returns `None` for any other scheme (including
/// `zulip://` and `http://`), userinfo, ports, queries, fragments, raw characters outside the
/// encoded alphabet, malformed or non-UTF-8 percent-encoding, decoded control characters, empty
/// segments other than an empty topic, invalid or duplicate ids, and unknown paths.
pub fn parse_deep_link(raw: &str) -> Option<DeepLinkTarget> {
    if raw.len() > MAX_LINK_LEN {
        return None;
    }
    let rest = raw.strip_prefix(LINK_PREFIX)?;
    let mut segments = rest.split('/');
    let account_id = decode_segment(segments.next()?)?;
    let target = match segments.next()? {
        "channel" => {
            let channel_id = parse_id(segments.next()?)?;
            if segments.next()? != "topic" {
                return None;
            }
            let topic = decode_text(segments.next()?)?;
            DeepLinkTarget::ChannelTopic {
                account_id,
                channel_id,
                topic,
            }
        }
        "dm" => {
            let user_ids = parse_id_list(segments.next()?)?;
            DeepLinkTarget::DirectMessage {
                account_id,
                user_ids,
            }
        }
        _ => return None,
    };
    if segments.next().is_some() {
        return None;
    }
    Some(target)
}

/// RFC 3986 unreserved characters, the only bytes [`percent_encode`] leaves as they are.
fn is_unreserved(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~')
}

fn percent_encode(text: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(text.len());
    for &b in text.as_bytes() {
        if is_unreserved(b) {
            out.push(char::from(b));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(b >> 4)]));
            out.push(char::from(HEX[usize::from(b & 0x0f)]));
        }
    }
    out
}

fn hex_value(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Decodes one percent-encoded path segment into non-empty UTF-8 text without control
/// characters.
fn decode_segment(segment: &str) -> Option<String> {
    if segment.is_empty() {
        return None;
    }
    decode_text(segment)
}

/// Decodes one percent-encoded path segment, possibly empty, into UTF-8 text without control
/// characters. Raw bytes other than unreserved characters and `%XX` escapes are rejected.
fn decode_text(segment: &str) -> Option<String> {
    let bytes = segment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'%' {
            let hi = hex_value(*bytes.get(i + 1)?)?;
            let lo = hex_value(*bytes.get(i + 2)?)?;
            out.push((hi << 4) | lo);
            i += 3;
        } else if is_unreserved(b) {
            out.push(b);
            i += 1;
        } else {
            return None;
        }
    }
    let text = String::from_utf8(out).ok()?;
    if text.chars().any(char::is_control) {
        return None;
    }
    Some(text)
}

/// Parses a positive decimal id with no sign, no leading zeros, and no overflow.
fn parse_id(segment: &str) -> Option<u64> {
    let first = *segment.as_bytes().first()?;
    if first == b'0' || !segment.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    segment.parse().ok()
}

fn parse_id_list(segment: &str) -> Option<Vec<u64>> {
    let ids = segment
        .split(',')
        .map(parse_id)
        .collect::<Option<Vec<u64>>>()?;
    let mut seen = ids.clone();
    seen.sort_unstable();
    seen.dedup();
    if seen.len() != ids.len() {
        return None;
    }
    Some(ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(tag: Option<&str>, deep_link: Option<&str>) -> NotificationRequest {
        NotificationRequest {
            title: "secret-title".into(),
            body: "secret-body".into(),
            deep_link: deep_link.map(str::to_owned),
            tag: tag.map(str::to_owned),
            reply_label: None,
        }
    }

    fn channel(account_id: &str, channel_id: u64, topic: &str) -> DeepLinkTarget {
        DeepLinkTarget::ChannelTopic {
            account_id: account_id.into(),
            channel_id,
            topic: topic.into(),
        }
    }

    fn dm(account_id: &str, user_ids: &[u64]) -> DeepLinkTarget {
        DeepLinkTarget::DirectMessage {
            account_id: account_id.into(),
            user_ids: user_ids.to_vec(),
        }
    }

    fn assert_round_trip(target: DeepLinkTarget) {
        let link = format_deep_link(&target);
        assert!(link.starts_with("piluz://conversation/"), "{link}");
        assert!(link.is_ascii(), "{link}");
        assert_eq!(parse_deep_link(&link), Some(target));
    }

    #[test]
    fn memory_notifier_records_requests_in_order() -> Result<(), PlatformError> {
        let notifier = MemoryNotifier::new();
        assert!(notifier.is_available());
        assert!(notifier.is_empty());
        notifier.notify(request(Some("t1"), None))?;
        notifier.notify(request(None, Some("piluz://conversation/a/dm/1")))?;
        let sent = notifier.sent();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].tag.as_deref(), Some("t1"));
        assert_eq!(
            sent[1].deep_link.as_deref(),
            Some("piluz://conversation/a/dm/1")
        );
        Ok(())
    }

    #[test]
    fn memory_notifier_clones_share_the_record() -> Result<(), PlatformError> {
        let notifier = MemoryNotifier::new();
        let boxed: Box<dyn Notifier> = Box::new(notifier.clone());
        boxed.notify(request(None, None))?;
        assert_eq!(notifier.len(), 1);
        Ok(())
    }

    #[test]
    fn memory_notifier_unavailable_records_nothing() {
        let notifier = MemoryNotifier::new();
        notifier.set_available(false);
        assert!(!notifier.is_available());
        let result = notifier.notify(request(None, None));
        assert!(matches!(result, Err(PlatformError::Unavailable(_))));
        assert!(notifier.is_empty());
    }

    #[test]
    fn memory_notifier_debug_prints_count_only() -> Result<(), PlatformError> {
        let notifier = MemoryNotifier::new();
        notifier.notify(request(Some("secret-tag"), Some("piluz://secret-link")))?;
        let shown = format!("{notifier:?}");
        assert_eq!(shown, "MemoryNotifier { sent: 1 }");
        Ok(())
    }

    #[test]
    fn build_notification_maps_tag_and_deep_link() {
        let built = build_notification(request(Some("conv-1"), Some("piluz://x")));
        let expected = Notification::new("conv-1", "secret-title")
            .body("secret-body")
            .info("deep_link", "piluz://x");
        assert_eq!(built, expected);
    }

    #[test]
    fn build_notification_without_tag_gets_unique_ids() {
        let a = build_notification(request(None, None));
        let b = build_notification(request(None, None));
        assert_ne!(a, b);
        assert_ne!(a, Notification::new("", "secret-title").body("secret-body"));
    }

    #[test]
    fn build_notification_treats_empty_tag_as_untagged() {
        let a = build_notification(request(Some(""), None));
        let b = build_notification(request(Some(""), None));
        assert_ne!(a, b);
        assert_ne!(a, Notification::new("", "secret-title").body("secret-body"));
    }

    #[test]
    fn click_deep_link_reads_the_deep_link_key() {
        let click = Click {
            id: "conv-1".into(),
            info: vec![("deep_link".into(), "piluz://conversation/a/dm/1".into())],
        };
        assert_eq!(
            click_deep_link(&click).as_deref(),
            Some("piluz://conversation/a/dm/1")
        );
        assert_eq!(click_deep_link(&Click::default()), None);
    }

    #[test]
    fn rune_notifier_posts_through_backend() -> Result<(), PlatformError> {
        let posted: Arc<Mutex<Vec<Notification>>> = Arc::default();
        let sink = Arc::clone(&posted);
        let notifier = RuneNotifier::with_backend(
            Box::new(|| true),
            Box::new(move |n| {
                sink.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(n.clone());
                true
            }),
        );
        assert!(notifier.is_available());
        notifier.notify(request(Some("conv-1"), Some("piluz://x")))?;
        let posted = posted.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(
            posted.as_slice(),
            &[Notification::new("conv-1", "secret-title")
                .body("secret-body")
                .info("deep_link", "piluz://x")]
        );
        Ok(())
    }

    #[test]
    fn rune_notifier_reports_unavailable_when_post_fails() {
        let notifier = RuneNotifier::with_backend(Box::new(|| false), Box::new(|_| false));
        assert!(!notifier.is_available());
        let result = notifier.notify(request(Some("conv-1"), None));
        assert!(matches!(
            result,
            Err(PlatformError::Unavailable("notifications unavailable"))
        ));
    }

    /// Exercises the real constructor and availability probe without posting, which would show
    /// a desktop notification on a machine with a notification server.
    #[test]
    fn rune_notifier_system_is_safe_without_a_desktop() {
        let first = RuneNotifier::system();
        let second = RuneNotifier::system();
        let _ = first.is_available();
        let _ = second.is_available();
        // macOS reads NSApplication here with no main-thread check, so only Linux runs it on a
        // test thread.
        #[cfg(target_os = "linux")]
        let _ = app_focused();
        // On Linux this would start the D-Bus backend on the session bus. `linux::tests` cover it
        // on a bus of their own.
        #[cfg(not(target_os = "linux"))]
        let _ = default_notifier().is_available();
    }

    #[test]
    fn notification_reply_debug_is_redacted() {
        let reply = NotificationReply {
            deep_link: "piluz://conversation/acct-secret/dm/1".into(),
            text: "text-secret".into(),
        };
        let shown = format!("{reply:?} {reply:#?}");
        assert!(!shown.contains("secret"), "{shown}");
        assert!(!shown.contains("piluz://"), "{shown}");
    }

    #[test]
    fn rune_notifier_debug_is_opaque() {
        let notifier = RuneNotifier::with_backend(Box::new(|| true), Box::new(|_| true));
        assert_eq!(format!("{notifier:?}"), "RuneNotifier { .. }");
    }

    #[test]
    fn deep_link_formats_expected_shapes() {
        assert_eq!(
            format_deep_link(&channel("acct-1", 42, "a b/c")),
            "piluz://conversation/acct-1/channel/42/topic/a%20b%2Fc"
        );
        assert_eq!(
            format_deep_link(&dm("acct-1", &[7, 3, 9])),
            "piluz://conversation/acct-1/dm/7,3,9"
        );
    }

    #[test]
    fn deep_link_round_trips_channel_topics() {
        for topic in [
            "release planning",
            "café ☕ 日本語",
            "a/b/c",
            "why?",
            "issue #12",
            "100% done",
            "a,b",
            "..",
            "~tilde_dash-dot.",
            "emoji 🎉🚀",
            "+plus &amp=eq",
        ] {
            assert_round_trip(channel("acct-1", 42, topic));
        }
        assert_round_trip(channel("user@example.com|https://chat.example", 1, "t"));
        assert_round_trip(channel("acct", u64::MAX, "t"));
    }

    #[test]
    fn deep_link_round_trips_empty_topic() {
        let target = channel("acct-1", 42, "");
        assert_eq!(
            format_deep_link(&target),
            "piluz://conversation/acct-1/channel/42/topic/"
        );
        assert_round_trip(target);
    }

    #[test]
    fn deep_link_round_trips_direct_messages() {
        assert_round_trip(dm("acct-1", &[12]));
        assert_round_trip(dm("acct-1", &[12, 34, 56]));
        assert_round_trip(dm("acct/with?odd#chars", &[1, 2]));
    }

    #[test]
    fn deep_link_accepts_lowercase_escapes() {
        assert_eq!(
            parse_deep_link("piluz://conversation/a/channel/1/topic/%c3%a9"),
            Some(channel("a", 1, "é"))
        );
    }

    #[test]
    fn deep_link_rejects_other_schemes() {
        for raw in [
            "zulip://conversation/a/dm/1",
            "http://conversation/a/dm/1",
            "https://conversation/a/dm/1",
            "PILUZ://conversation/a/dm/1",
            "piluz:conversation/a/dm/1",
            "piluz:///conversation/a/dm/1",
            " piluz://conversation/a/dm/1",
            "javascript:alert(1)",
            "",
        ] {
            assert_eq!(parse_deep_link(raw), None, "{raw}");
        }
    }

    #[test]
    fn deep_link_rejects_authority_query_and_fragment() {
        for raw in [
            "piluz://user@conversation/a/dm/1",
            "piluz://user:pw@conversation/a/dm/1",
            "piluz://conversation:80/a/dm/1",
            "piluz://evil.example/a/dm/1",
            "piluz://conversation/a/dm/1?x=1",
            "piluz://conversation/a/dm/1#frag",
            "piluz://conversation/a@b/dm/1",
            "piluz://conversation/a/channel/1/topic/a?b",
            "piluz://conversation/a/channel/1/topic/a#b",
        ] {
            assert_eq!(parse_deep_link(raw), None, "{raw}");
        }
    }

    #[test]
    fn deep_link_rejects_control_characters_and_raw_text() {
        for raw in [
            "piluz://conversation/a/channel/1/topic/a\0b",
            "piluz://conversation/a/channel/1/topic/a\nb",
            "piluz://conversation/a/channel/1/topic/%00",
            "piluz://conversation/a/channel/1/topic/%0A",
            "piluz://conversation/a/channel/1/topic/%7F",
            "piluz://conversation/a/channel/1/topic/%C2%85",
            "piluz://conversation/%00/dm/1",
            "piluz://conversation/a/channel/1/topic/a b",
            "piluz://conversation/a/channel/1/topic/café",
            "piluz://conversation/a/channel/1/topic/a,b",
            "piluz://conversation/a/dm/1\0",
        ] {
            assert_eq!(parse_deep_link(raw), None, "{raw:?}");
        }
    }

    #[test]
    fn deep_link_rejects_malformed_percent_encoding() {
        for raw in [
            "piluz://conversation/a/channel/1/topic/%",
            "piluz://conversation/a/channel/1/topic/%4",
            "piluz://conversation/a/channel/1/topic/%zz",
            "piluz://conversation/a/channel/1/topic/%%41",
            "piluz://conversation/a/channel/1/topic/%C3",
            "piluz://conversation/a/channel/1/topic/%FF%FE",
            "piluz://conversation/%G1/dm/1",
        ] {
            assert_eq!(parse_deep_link(raw), None, "{raw}");
        }
    }

    #[test]
    fn deep_link_rejects_invalid_ids() {
        for raw in [
            "piluz://conversation/a/channel/0/topic/t",
            "piluz://conversation/a/channel/01/topic/t",
            "piluz://conversation/a/channel/-1/topic/t",
            "piluz://conversation/a/channel/+1/topic/t",
            "piluz://conversation/a/channel/1.5/topic/t",
            "piluz://conversation/a/channel/18446744073709551616/topic/t",
            "piluz://conversation/a/channel/abc/topic/t",
            "piluz://conversation/a/dm/",
            "piluz://conversation/a/dm/0",
            "piluz://conversation/a/dm/1,",
            "piluz://conversation/a/dm/,1",
            "piluz://conversation/a/dm/1,,2",
            "piluz://conversation/a/dm/1,1",
            "piluz://conversation/a/dm/1;2",
            "piluz://conversation/a/dm/%31",
        ] {
            assert_eq!(parse_deep_link(raw), None, "{raw}");
        }
    }

    #[test]
    fn deep_link_rejects_empty_segments_and_unknown_paths() {
        for raw in [
            "piluz://conversation/",
            "piluz://conversation//dm/1",
            "piluz://conversation//channel/1/topic/",
            "piluz://conversation//channel/1/topic/t",
            "piluz://conversation/a",
            "piluz://conversation/a/",
            "piluz://conversation/a/dm",
            "piluz://conversation/a/dm/1/",
            "piluz://conversation/a/dm/1/extra",
            "piluz://conversation/a/channel/1",
            "piluz://conversation/a/channel/1/topic",
            "piluz://conversation/a/channel/1/topic//",
            "piluz://conversation/a/channel/1/topic/t/",
            "piluz://conversation/a/channel/1/subject/t",
            "piluz://conversation/a/stream/1/topic/t",
            "piluz://conversation/a/DM/1",
            "piluz://narrow/a/dm/1",
            "piluz://Conversation/a/dm/1",
        ] {
            assert_eq!(parse_deep_link(raw), None, "{raw}");
        }
    }

    #[test]
    fn deep_link_rejects_oversized_input() {
        let raw = format!(
            "piluz://conversation/a/channel/1/topic/{}",
            "a".repeat(MAX_LINK_LEN)
        );
        assert_eq!(parse_deep_link(&raw), None);
    }

    #[test]
    fn deep_link_debug_redacts_account_and_topic() {
        let shown = format!("{:?}", channel("acct-secret", 42, "topic-secret"));
        assert!(!shown.contains("acct-secret"), "{shown}");
        assert!(!shown.contains("topic-secret"), "{shown}");
        assert!(shown.contains("42"), "{shown}");

        let shown = format!("{:?}", dm("acct-secret", &[111_111, 222_222]));
        assert!(!shown.contains("acct-secret"), "{shown}");
        assert!(!shown.contains("111111"), "{shown}");
        assert!(shown.contains("user_count: 2"), "{shown}");
    }

    #[test]
    fn deep_link_enforces_exact_max_len_boundary_and_rejects_non_canonical_targets() {
        let prefix = "piluz://conversation/a/channel/1/topic/";
        let exact = format!("{prefix}{}", "a".repeat(MAX_LINK_LEN - prefix.len()));
        assert_eq!(exact.len(), MAX_LINK_LEN);
        assert!(
            parse_deep_link(&exact).is_some(),
            "MAX_LINK_LEN should parse"
        );
        let over = format!("{exact}a");
        assert_eq!(over.len(), MAX_LINK_LEN + 1);
        assert_eq!(parse_deep_link(&over), None);
        assert_eq!(parse_deep_link(&format_deep_link(&dm("a", &[2, 2]))), None);
    }
}
