//! Notifications with a reply box on Linux, over `org.freedesktop.Notifications`.
//!
//! `rune-notify` has no reply box on Linux, so [`LinuxInlineReplyNotifier`] talks to the
//! notification server itself through `rune-dbus`. It does so only while the server advertises
//! the `inline-reply` capability, and hands every other notification to a fallback
//! ([`RuneNotifier`](super::RuneNotifier) in the app). All D-Bus calls run on one background
//! thread.
//!
//! [`Shown`] and [`notify_args`] hold the protocol without a connection, and [`Connect`] names the
//! bus, so tests never reach the user's notification server.
//!
//! Log lines here are fixed text. D-Bus errors are not logged, because a server may quote the
//! request in them.

use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsStr;
use std::fmt;
use std::path::Path;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rune_dbus::{
    Connection, Error, MatchRule, Message, PollSource, SubscriptionId, TryRecv, Value,
    WakeReceiver, WakeSender, poll_until, wake_channel,
};

use super::{APP_DISPLAY_NAME, APP_IDENTITY_ID, ClickFn, NotificationReply, ReplyFn};
use crate::{NotificationRequest, Notifier, PlatformError, parse_deep_link};

/// The notification server's bus name, which is also the name of its interface.
const SERVER: &str = "org.freedesktop.Notifications";
const SERVER_PATH: &str = "/org/freedesktop/Notifications";
const BUS: &str = "org.freedesktop.DBus";
const BUS_PATH: &str = "/org/freedesktop/DBus";

/// The capability of a server that shows a text box, and the key of the action that asks for one.
const INLINE_REPLY: &str = "inline-reply";
/// The action a click on the notification itself invokes.
const DEFAULT_ACTION: &str = "default";
/// Labels the reply action when the request names no label.
const DEFAULT_REPLY_LABEL: &str = "Reply";

/// How many notifications are remembered for their signals. The oldest is forgotten first, so a
/// server that never sends `NotificationClosed` cannot make the list grow without end.
const MAX_SHOWN: usize = 256;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const CALL_TIMEOUT: Duration = Duration::from_secs(5);
/// The wait before the first new attempt after a failure. It doubles up to [`RETRY_MAX`].
const RETRY_FIRST: Duration = Duration::from_secs(2);
const RETRY_MAX: Duration = Duration::from_secs(60);
/// How often a server that owns its name but does not answer is asked for its capabilities.
const MAX_PROBES: u32 = 5;

/// Opens a connection to the bus that has the notification server.
pub(super) type Connect = Box<dyn Fn() -> rune_dbus::Result<Connection> + Send>;
type Deliver = Box<dyn Fn(Delivery) + Send>;

static CLICK_HANDLER: Mutex<Option<Arc<ClickFn>>> = Mutex::new(None);
static REPLY_HANDLER: Mutex<Option<Arc<ReplyFn>>> = Mutex::new(None);

pub(super) fn set_click_handler(f: Arc<ClickFn>) {
    *CLICK_HANDLER.lock().unwrap_or_else(|e| e.into_inner()) = Some(f);
}

pub(super) fn set_reply_handler(f: Arc<ReplyFn>) {
    *REPLY_HANDLER.lock().unwrap_or_else(|e| e.into_inner()) = Some(f);
}

/// Runs the installed handler. It is cloned first, so that it may install another one.
fn deliver(delivery: Delivery) {
    match delivery {
        Delivery::Click(link) => {
            let handler = CLICK_HANDLER
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(f) = handler {
                f(link);
            }
        }
        Delivery::Reply(reply) => {
            let handler = REPLY_HANDLER
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(f) = handler {
                f(reply);
            }
        }
    }
}

/// Whether this process runs in a Flatpak sandbox.
pub(super) fn sandboxed() -> bool {
    in_flatpak(
        std::env::var_os("FLATPAK_ID").as_deref(),
        Path::new("/.flatpak-info").exists(),
    )
}

fn in_flatpak(flatpak_id: Option<&OsStr>, has_info_file: bool) -> bool {
    flatpak_id.is_some_and(|id| !id.is_empty()) || has_info_file
}

pub(super) fn session_bus() -> Connect {
    Box::new(|| Connection::session_timeout(CONNECT_TIMEOUT))
}

/// `fallback` with a reply box where the notification server has one. In a sandbox this is
/// `fallback` alone, which posts through the notification portal, and `connect` is never called.
pub(super) fn with_inline_reply(
    fallback: impl Notifier + 'static,
    sandboxed: bool,
    connect: Connect,
) -> Box<dyn Notifier> {
    if sandboxed {
        return Box::new(fallback);
    }
    Box::new(LinuxInlineReplyNotifier::start(
        Arc::new(fallback),
        connect,
        Box::new(deliver),
        RETRY_FIRST,
    ))
}

/// What the background thread knows about the server.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Status {
    /// Not known yet. Requests wait for the answer on the background thread.
    Probing,
    /// The server has the capability.
    InlineReply,
    /// It does not, or there is no server or no bus.
    Fallback,
}

/// [`Notifier`] that adds a reply box to notifications of a Conversation.
pub(super) struct LinuxInlineReplyNotifier {
    status: Arc<AtomicU8>,
    /// Dropping it ends the background thread. `None` when that thread did not start.
    requests: Option<WakeSender<NotificationRequest>>,
    fallback: Arc<dyn Notifier>,
}

impl LinuxInlineReplyNotifier {
    fn start(
        fallback: Arc<dyn Notifier>,
        connect: Connect,
        deliver: Deliver,
        retry: Duration,
    ) -> Self {
        let status = Arc::new(AtomicU8::new(Status::Probing as u8));
        let requests = wake_channel().ok().and_then(|(sender, receiver)| {
            let worker = Worker {
                requests: receiver,
                status: Arc::clone(&status),
                fallback: Arc::clone(&fallback),
                connect,
                deliver,
                retry,
            };
            std::thread::Builder::new()
                .name("piluz-notify".to_owned())
                .spawn(move || worker.run())
                .ok()
                .map(|_| sender)
        });
        Self {
            status,
            requests,
            fallback,
        }
    }

    fn has_status(&self, status: Status) -> bool {
        self.status.load(Ordering::Acquire) == status as u8
    }
}

impl fmt::Debug for LinuxInlineReplyNotifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LinuxInlineReplyNotifier")
            .finish_non_exhaustive()
    }
}

impl Notifier for LinuxInlineReplyNotifier {
    fn is_available(&self) -> bool {
        self.has_status(Status::InlineReply) || self.fallback.is_available()
    }

    fn notify(&self, req: NotificationRequest) -> Result<(), PlatformError> {
        let req = match &self.requests {
            Some(requests) if !self.has_status(Status::Fallback) => match requests.send(req) {
                Ok(()) => return Ok(()),
                Err(req) => req,
            },
            _ => req,
        };
        self.fallback.notify(req)
    }
}

/// The background thread's side of [`LinuxInlineReplyNotifier`].
struct Worker {
    requests: WakeReceiver<NotificationRequest>,
    status: Arc<AtomicU8>,
    fallback: Arc<dyn Notifier>,
    connect: Connect,
    deliver: Deliver,
    retry: Duration,
}

impl Drop for Worker {
    /// Later requests go to the fallback, after a panic too.
    fn drop(&mut self) {
        self.set_status(Status::Fallback);
    }
}

impl Worker {
    fn set_status(&self, status: Status) {
        self.status.store(status as u8, Ordering::Release);
    }

    /// Serves one bus connection after another until the notifier is dropped.
    fn run(self) {
        let mut delay = self.retry;
        loop {
            if let Ok(conn) = (self.connect)()
                && self.serve(&conn, &mut delay).is_ok()
            {
                return;
            }
            self.set_status(Status::Fallback);
            if !self.wait(delay) {
                return;
            }
            delay = (delay * 2).min(RETRY_MAX);
        }
    }

    /// Waits without a bus. Returns false once the notifier is dropped.
    fn wait(&self, delay: Duration) -> bool {
        let deadline = Instant::now() + delay;
        loop {
            self.requests.clear_wakeup();
            loop {
                match self.requests.try_recv() {
                    TryRecv::Item(req) => self.fall_back(req),
                    TryRecv::Empty => break,
                    TryRecv::Closed => return false,
                }
            }
            let mut sources = [PollSource::read(self.requests.as_fd())];
            match poll_until(&mut sources, Some(deadline)) {
                Ok(true) => {}
                Ok(false) => return true,
                Err(_) => return false,
            }
        }
    }

    fn fall_back(&self, req: NotificationRequest) {
        if self.fallback.notify(req).is_err() {
            tracing::debug!("could not show a notification");
        }
    }

    /// Serves `conn` until the notifier is dropped, or returns the error that ended the
    /// connection. A connection that got as far as watching the server resets `delay`.
    fn serve(&self, conn: &Connection, delay: &mut Duration) -> rune_dbus::Result<()> {
        let owners = conn.subscribe(
            MatchRule::signal()
                .sender(BUS)
                .path(BUS_PATH)
                .interface(BUS)
                .member("NameOwnerChanged")
                .arg(0, SERVER),
            CONNECT_TIMEOUT,
        )?;
        *delay = self.retry;
        let mut server: Option<Server> = None;
        let mut probe = Some(Probe::new(self.retry));
        loop {
            // A call reads signals off the socket too, so after one everything is looked at again
            // before the thread sleeps.
            let mut called = false;

            // Only the last owner counts, and it may be the one that is connected already: asking
            // for the capabilities starts a server that was not running.
            if let Some(owner) = last_owner(conn, owners)
                && server.as_ref().map_or("", |s| s.owner.as_str()) != owner
            {
                if let Some(signals) = server.take().and_then(|s| s.signals) {
                    conn.unsubscribe(signals);
                }
                probe = (!owner.is_empty()).then(|| Probe::new(self.retry));
                self.set_status(match probe {
                    Some(_) => Status::Probing,
                    None => Status::Fallback,
                });
            }

            if let Some(due) = probe.take_if(|p| p.at <= Instant::now()) {
                called = true;
                match Server::connect(conn) {
                    Ok(found) => {
                        let inline_reply = found.signals.is_some();
                        tracing::debug!(inline_reply, "notification server answered");
                        self.set_status(if inline_reply {
                            Status::InlineReply
                        } else {
                            Status::Fallback
                        });
                        server = Some(found);
                    }
                    Err(err) if err.is_disconnect() => return Err(err),
                    Err(err) => {
                        self.set_status(Status::Fallback);
                        // Without a server, the next one is announced by `NameOwnerChanged`.
                        if !err.is_service_unavailable() {
                            probe = due.next();
                        }
                    }
                }
            }

            if let Some(server) = &mut server {
                server.read_signals(conn, &self.deliver);
            }

            self.requests.clear_wakeup();
            loop {
                match self.requests.try_recv() {
                    TryRecv::Item(req) => {
                        called = true;
                        self.post(conn, server.as_mut(), req);
                    }
                    TryRecv::Empty => break,
                    TryRecv::Closed => return Ok(()),
                }
            }
            if called {
                continue;
            }

            let mut sources = [
                PollSource::read(self.requests.as_fd()),
                PollSource::read(conn.as_fd()),
            ];
            poll_until(&mut sources, probe.as_ref().map(|p| p.at))?;
            if sources[1].is_readable() {
                conn.pump_incoming()?;
            }
        }
    }

    fn post(&self, conn: &Connection, server: Option<&mut Server>, req: NotificationRequest) {
        let Some(server) = server.filter(|s| s.signals.is_some()) else {
            self.fall_back(req);
            return;
        };
        match server.post(conn, &req, &self.deliver) {
            Ok(()) => {}
            // It may be on screen, so the fallback could show it twice.
            Err(Error::TimedOut) => tracing::debug!("the notification server did not answer"),
            Err(_) => self.fall_back(req),
        }
    }
}

/// The owner after the last `NameOwnerChanged` read so far, empty when the name has none. `None`
/// when no such signal came.
fn last_owner(conn: &Connection, owners: SubscriptionId) -> Option<String> {
    let mut last = None;
    while let Some(message) = conn.try_next_signal(owners) {
        if message.header.sender.as_deref() == Some(BUS)
            && let Ok((name, _, owner)) = message.decode_body::<(String, String, String)>()
            && name == SERVER
        {
            last = Some(owner);
        }
    }
    last
}

/// The next time to ask a server for its capabilities.
struct Probe {
    at: Instant,
    left: u32,
    delay: Duration,
}

impl Probe {
    fn new(delay: Duration) -> Self {
        Self {
            at: Instant::now(),
            left: MAX_PROBES,
            delay,
        }
    }

    fn next(self) -> Option<Self> {
        let left = self.left.checked_sub(1).filter(|left| *left > 0)?;
        Some(Self {
            at: Instant::now() + self.delay,
            left,
            delay: (self.delay * 2).min(RETRY_MAX),
        })
    }
}

/// The notification server that owns the name at the moment.
struct Server {
    /// Its unique bus name. A signal from any other sender is not the server's.
    owner: String,
    /// The server's signals, when it has the `inline-reply` capability.
    signals: Option<SubscriptionId>,
    /// The server reads the body as markup.
    markup: bool,
    shown: Shown,
}

impl Server {
    fn connect(conn: &Connection) -> rune_dbus::Result<Self> {
        let answer = conn.call_message_with_options(
            Some(SERVER),
            SERVER_PATH,
            Some(SERVER),
            "GetCapabilities",
            &(),
            CONNECT_TIMEOUT,
            None,
            false,
        )?;
        let capabilities: Vec<String> = answer.decode_body()?;
        let has = |name: &str| capabilities.iter().any(|c| c == name);
        // The bus fills in the sender. An answer without one matches no signal.
        let owner = answer.header.sender.clone().unwrap_or_default();
        let signals = if has(INLINE_REPLY) {
            let rule = MatchRule::signal()
                .sender(SERVER)
                .path(SERVER_PATH)
                .interface(SERVER);
            Some(conn.subscribe(rule, CONNECT_TIMEOUT)?)
        } else {
            None
        };
        Ok(Self {
            owner,
            signals,
            markup: has("body-markup"),
            shown: Shown::default(),
        })
    }

    /// Handles the signals read so far. The bus filters broadcasts by sender but passes on any
    /// signal another program addresses to this connection, and a forged reply would be sent as
    /// the user's message, so the sender is compared here.
    fn read_signals(&mut self, conn: &Connection, deliver: &Deliver) {
        let Some(signals) = self.signals else {
            return;
        };
        while let Some(message) = conn.try_next_signal(signals) {
            if message.header.sender.as_deref() == Some(self.owner.as_str())
                && let Some(signal) = ServerSignal::parse(&message)
                && let Some(delivery) = self.shown.on_signal(signal)
            {
                deliver(delivery);
            }
        }
    }

    fn post(
        &mut self,
        conn: &Connection,
        req: &NotificationRequest,
        deliver: &Deliver,
    ) -> rune_dbus::Result<()> {
        let args = notify_args(req, self.shown.replaces_id(req.tag.as_deref()), self.markup);
        let id: u32 = conn.call(
            Some(SERVER),
            SERVER_PATH,
            Some(SERVER),
            "Notify",
            &args,
            CALL_TIMEOUT,
        )?;
        // What the server sent before its answer is about the notification this one replaces.
        // Read later, its `NotificationClosed` would remove the new one, which has the same ID.
        self.read_signals(conn, deliver);
        self.shown
            .record(id, req.tag.as_deref(), req.deep_link.as_deref());
        Ok(())
    }
}

/// A signal of the notification server that this module acts on.
enum ServerSignal {
    ActionInvoked { id: u32, key: String },
    NotificationReplied { id: u32, text: String },
    NotificationClosed { id: u32 },
}

impl ServerSignal {
    fn parse(message: &Message) -> Option<Self> {
        match message.header.member.as_deref()? {
            "ActionInvoked" => {
                let (id, key) = message.decode_body().ok()?;
                Some(Self::ActionInvoked { id, key })
            }
            "NotificationReplied" => {
                let (id, text) = message.decode_body().ok()?;
                Some(Self::NotificationReplied { id, text })
            }
            "NotificationClosed" => {
                let (id, _reason) = message.decode_body::<(u32, u32)>().ok()?;
                Some(Self::NotificationClosed { id })
            }
            _ => None,
        }
    }
}

/// What the user did with a notification. It has no `Debug`, because it holds the link and the
/// typed text.
enum Delivery {
    Click(String),
    Reply(NotificationReply),
}

struct ShownEntry {
    id: u32,
    tag: Option<String>,
    deep_link: Option<String>,
}

/// The notifications on screen, oldest first and at most [`MAX_SHOWN`]. Notifications of other
/// programs, whose signals arrive here too, are not in it.
#[derive(Default)]
struct Shown {
    entries: VecDeque<ShownEntry>,
}

impl Shown {
    /// The ID to pass as `replaces_id`: that of the notification with the same tag, or 0 for a
    /// new one.
    fn replaces_id(&self, tag: Option<&str>) -> u32 {
        let Some(tag) = tag.filter(|t| !t.is_empty()) else {
            return 0;
        };
        self.entries
            .iter()
            .find(|e| e.tag.as_deref() == Some(tag))
            .map_or(0, |e| e.id)
    }

    fn record(&mut self, id: u32, tag: Option<&str>, deep_link: Option<&str>) {
        let tag = tag.filter(|t| !t.is_empty());
        self.entries
            .retain(|e| e.id != id && (tag.is_none() || e.tag.as_deref() != tag));
        if self.entries.len() >= MAX_SHOWN {
            self.entries.pop_front();
        }
        self.entries.push_back(ShownEntry {
            id,
            tag: tag.map(str::to_owned),
            deep_link: deep_link.map(str::to_owned),
        });
    }

    fn on_signal(&mut self, signal: ServerSignal) -> Option<Delivery> {
        let deep_link = |id: u32| {
            let entry = self.entries.iter().find(|e| e.id == id)?;
            entry.deep_link.clone()
        };
        match signal {
            ServerSignal::ActionInvoked { id, key } if key == DEFAULT_ACTION => {
                deep_link(id).map(Delivery::Click)
            }
            ServerSignal::ActionInvoked { .. } => None,
            ServerSignal::NotificationReplied { id, text } => deep_link(id)
                .map(|deep_link| Delivery::Reply(NotificationReply { deep_link, text })),
            ServerSignal::NotificationClosed { id } => {
                self.entries.retain(|e| e.id != id);
                None
            }
        }
    }
}

/// `app_name`, `replaces_id`, `app_icon`, `summary`, `body`, `actions`, `hints`,
/// `expire_timeout`.
type NotifyArgs = (
    String,
    u32,
    String,
    String,
    String,
    Vec<String>,
    BTreeMap<String, Value>,
    i32,
);

/// The arguments of `Notify` for `req`. The reply action is there when the link names a
/// Conversation. The hints are those `rune-notify` sends: normal urgency and no sound.
fn notify_args(req: &NotificationRequest, replaces_id: u32, markup: bool) -> NotifyArgs {
    let mut actions = vec![DEFAULT_ACTION.to_owned(), String::new()];
    if req.deep_link.as_deref().and_then(parse_deep_link).is_some() {
        let label = req.reply_label.as_deref().filter(|l| !l.trim().is_empty());
        actions.push(INLINE_REPLY.to_owned());
        actions.push(label.unwrap_or(DEFAULT_REPLY_LABEL).to_owned());
    }
    let body = if markup {
        escape_markup(&req.body)
    } else {
        req.body.clone()
    };
    let hints = BTreeMap::from([
        ("desktop-entry".to_owned(), Value::from(APP_IDENTITY_ID)),
        ("suppress-sound".to_owned(), Value::from(true)),
        ("urgency".to_owned(), Value::from(1u8)),
    ]);
    (
        APP_DISPLAY_NAME.to_owned(),
        replaces_id,
        String::new(),
        req.title.clone(),
        body,
        actions,
        hints,
        -1,
    )
}

fn escape_markup(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests;
