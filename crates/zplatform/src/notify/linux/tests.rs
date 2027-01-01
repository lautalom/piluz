//! The D-Bus backend against [`MockBus`], a message bus with a notification server on a socket
//! in a temporary directory. Nothing here connects to the session bus.

use std::error::Error as StdError;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};

use rune_dbus::{EncodeBody, EncodedBody, Header, MessageType};

use super::*;
use crate::MemoryNotifier;

type TestResult = Result<(), Box<dyn StdError>>;

const WAIT: Duration = Duration::from_secs(10);
const LINK: &str = "piluz://conversation/acct-1/channel/5/topic/plans";
const DM_LINK: &str = "piluz://conversation/acct-1/dm/10,11";
const SERVER_NAME: &str = ":1.5";

fn request(tag: Option<&str>, deep_link: Option<&str>) -> NotificationRequest {
    NotificationRequest {
        title: "Title".into(),
        body: "Body".into(),
        deep_link: deep_link.map(str::to_owned),
        tag: tag.map(str::to_owned),
        reply_label: Some("Antworten".into()),
    }
}

/// What the fake notification server does from now on.
#[derive(Default)]
struct Desktop {
    /// The unique name that owns the server's name, or `None` when no server runs.
    owner: Option<&'static str>,
    capabilities: Vec<&'static str>,
    /// Sends `NotificationClosed` for the replaced notification before it answers `Notify`.
    closes_replaced: bool,
    refuses_notify: bool,
    last_id: u32,
}

/// The client's side of the bus, once it has connected.
struct MockBus {
    _dir: tempfile::TempDir,
    address: String,
    desktop: Arc<Mutex<Desktop>>,
    stream: Arc<Mutex<Option<UnixStream>>>,
    notified: Receiver<NotifyArgs>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl MockBus {
    fn start(capabilities: &[&'static str]) -> Result<Self, Box<dyn StdError>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("bus");
        let listener = UnixListener::bind(&path)?;
        let desktop = Arc::new(Mutex::new(Desktop {
            owner: Some(SERVER_NAME),
            capabilities: capabilities.to_vec(),
            ..Desktop::default()
        }));
        let stream = Arc::new(Mutex::new(None));
        let (notify_tx, notified) = channel();
        let (state, current) = (Arc::clone(&desktop), Arc::clone(&stream));
        std::thread::spawn(move || {
            for client in listener.incoming().flatten() {
                // Ends when the client disconnects, and the next one can connect.
                let _ = serve_client(client, &state, &current, &notify_tx);
            }
        });
        Ok(Self {
            address: format!("unix:path={}", path.display()),
            _dir: dir,
            desktop,
            stream,
            notified,
        })
    }

    fn connector(&self) -> Connect {
        let address = self.address.clone();
        Box::new(move || Connection::connect_address(&address, CONNECT_TIMEOUT))
    }

    fn signal(
        &self,
        sender: &str,
        path: &str,
        interface: &str,
        member: &str,
        body: &impl EncodeBody,
    ) -> TestResult {
        let message = Message::signal(1, None, path, interface, member, body)?;
        match lock(&self.stream).as_mut() {
            Some(stream) => write_from(stream, sender, message),
            None => Err("no client is connected".into()),
        }
    }

    fn server_signal(&self, member: &str, body: &impl EncodeBody) -> TestResult {
        self.signal(SERVER_NAME, SERVER_PATH, SERVER, member, body)
    }

    /// Replaces the notification server, or stops it.
    fn change_owner(&self, new: Option<&'static str>, capabilities: &[&'static str]) -> TestResult {
        let old = {
            let mut desktop = lock(&self.desktop);
            desktop.capabilities = capabilities.to_vec();
            std::mem::replace(&mut desktop.owner, new)
        };
        let names = (SERVER, old.unwrap_or_default(), new.unwrap_or_default());
        self.signal(BUS, BUS_PATH, BUS, "NameOwnerChanged", &names)
    }

    /// Drops the connection, as a session bus that quits.
    fn hang_up(&self) -> TestResult {
        if let Some(stream) = lock(&self.stream).take() {
            stream.shutdown(std::net::Shutdown::Both)?;
        }
        Ok(())
    }
}

fn write_from(stream: &mut UnixStream, sender: &str, mut message: Message) -> TestResult {
    message.header.sender = Some(sender.to_owned());
    stream.write_all(&message.to_wire_bytes()?)?;
    Ok(())
}

fn serve_client(
    client: UnixStream,
    desktop: &Mutex<Desktop>,
    current: &Mutex<Option<UnixStream>>,
    notified: &Sender<NotifyArgs>,
) -> TestResult {
    let mut reader = BufReader::new(client.try_clone()?);
    let mut writer = client;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Ok(());
        }
        match line.trim_start_matches('\0').trim_end() {
            "BEGIN" => break,
            "NEGOTIATE_UNIX_FD" => writer.write_all(b"ERROR\r\n")?,
            _ => writer.write_all(b"OK 0123456789abcdef0123456789abcdef\r\n")?,
        }
    }
    *lock(current) = Some(writer);
    loop {
        let mut prefix = [0; 16];
        reader.read_exact(&mut prefix)?;
        let (_, length) = Message::parse_frame_lengths(&prefix)?;
        let mut raw = prefix.to_vec();
        raw.resize(length, 0);
        reader.read_exact(&mut raw[16..])?;
        let call = Message::from_wire(&raw, Vec::new(), false)?;
        assert_eq!(call.header.msg_type, MessageType::MethodCall);
        answer(&call, desktop, current, notified)?;
    }
}

fn answer(
    call: &Message,
    desktop: &Mutex<Desktop>,
    current: &Mutex<Option<UnixStream>>,
    notified: &Sender<NotifyArgs>,
) -> TestResult {
    let mut stream = lock(current);
    let Some(stream) = stream.as_mut() else {
        return Err("disconnected".into());
    };
    let Header { serial, .. } = call.header;
    let mut state = lock(desktop);
    let mut reply = |sender: &str, body: EncodedBody| {
        let message = Message::method_return_encoded(serial + 1, serial, None, body);
        write_from(stream, sender, message)
    };
    let member = call.header.member.as_deref().unwrap_or_default();
    let error = |name: &str| Message::error_reply(serial + 1, serial, None, name, "");
    if call.header.destination.as_deref() == Some(BUS) {
        return match member {
            "Hello" => reply(BUS, EncodedBody::encode(&(":1.7",))?),
            "AddMatch" | "RemoveMatch" => reply(BUS, EncodedBody::empty()),
            // `subscribe` asks for the owner of a well-known sender.
            "GetNameOwner" => match state.owner {
                Some(owner) => reply(BUS, EncodedBody::encode(&(owner,))?),
                None => {
                    let unowned = error("org.freedesktop.DBus.Error.NameHasNoOwner")?;
                    write_from(stream, BUS, unowned)
                }
            },
            other => Err(format!("unexpected bus call {other}").into()),
        };
    }
    let Some(owner) = state.owner else {
        let unknown = error("org.freedesktop.DBus.Error.ServiceUnknown")?;
        return write_from(stream, BUS, unknown);
    };
    match member {
        "GetCapabilities" => {
            let names = state.capabilities.clone();
            reply(owner, EncodedBody::encode(&(names,))?)
        }
        "Notify" if state.refuses_notify => {
            let failed = error("org.freedesktop.DBus.Error.Failed")?;
            write_from(stream, owner, failed)
        }
        "Notify" => {
            let args: NotifyArgs = call.decode_body()?;
            let replaces = args.1;
            let id = if replaces == 0 {
                state.last_id += 1;
                state.last_id
            } else {
                replaces
            };
            if state.closes_replaced && replaces != 0 {
                let closed = (replaces, 2u32);
                let signal =
                    Message::signal(9, None, SERVER_PATH, SERVER, "NotificationClosed", &closed)?;
                write_from(stream, owner, signal)?;
            }
            notified.send(args)?;
            let message = Message::method_return_encoded(
                serial + 1,
                serial,
                None,
                EncodedBody::encode(&(id,))?,
            );
            write_from(stream, owner, message)
        }
        other => Err(format!("unexpected server call {other}").into()),
    }
}

/// The notifier on a [`MockBus`], with everything it hands on.
struct Client {
    notifier: LinuxInlineReplyNotifier,
    fallback: MemoryNotifier,
    delivered: Receiver<Delivery>,
}

impl Client {
    fn start(connect: Connect) -> Self {
        let fallback = MemoryNotifier::new();
        fallback.set_available(false);
        let (tx, delivered) = channel();
        let notifier = LinuxInlineReplyNotifier::start(
            Arc::new(fallback.clone()),
            connect,
            Box::new(move |delivery| drop(tx.send(delivery))),
            Duration::from_millis(5),
        );
        Self {
            notifier,
            fallback,
            delivered,
        }
    }

    fn wait_for(&self, status: Status) -> TestResult {
        self.wait_until("the status", || self.notifier.has_status(status))
    }

    fn wait_until(&self, what: &str, done: impl Fn() -> bool) -> TestResult {
        let deadline = Instant::now() + WAIT;
        while !done() {
            if Instant::now() > deadline {
                return Err(format!("timed out waiting for {what}").into());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }

    /// The next delivery, as the kind, the link, and the reply text.
    fn next(&self) -> Result<(&'static str, String, String), RecvTimeoutError> {
        Ok(match self.delivered.recv_timeout(WAIT)? {
            Delivery::Click(link) => ("click", link, String::new()),
            Delivery::Reply(reply) => ("reply", reply.deep_link, reply.text),
        })
    }
}

fn click(link: &str) -> (&'static str, String, String) {
    ("click", link.to_owned(), String::new())
}

fn reply(link: &str, text: &str) -> (&'static str, String, String) {
    ("reply", link.to_owned(), text.to_owned())
}

#[test]
fn a_conversation_gets_a_reply_box_with_the_label_of_the_request() {
    let (app, replaces, icon, title, body, actions, hints, timeout) =
        notify_args(&request(None, Some(LINK)), 7, true);
    assert_eq!((app.as_str(), replaces, icon.as_str()), ("Piluz", 7, ""));
    assert_eq!((title.as_str(), body.as_str()), ("Title", "Body"));
    assert_eq!(actions, ["default", "", "inline-reply", "Antworten"]);
    let entry = hints.get("desktop-entry").and_then(Value::as_str);
    assert_eq!(entry, Some("app.piluz.client"));
    assert_eq!(timeout, -1);

    for label in [None, Some(""), Some("  ")] {
        let mut req = request(None, Some(DM_LINK));
        req.reply_label = label.map(str::to_owned);
        let actions = notify_args(&req, 0, false).5;
        assert_eq!(actions, ["default", "", "inline-reply", "Reply"]);
    }
    for link in [None, Some("piluz://x"), Some("https://zune.test/")] {
        let actions = notify_args(&request(None, link), 0, false).5;
        assert_eq!(actions, ["default", ""], "{link:?}");
    }
}

#[test]
fn the_body_is_escaped_only_for_a_server_that_reads_markup() {
    let mut req = request(None, None);
    req.title = "a < b".into();
    req.body = "<b>&amp;".into();
    let escaped = notify_args(&req, 0, true);
    assert_eq!(escaped.3, "a < b");
    assert_eq!(escaped.4, "&lt;b&gt;&amp;amp;");
    assert_eq!(notify_args(&req, 0, false).4, "<b>&amp;");
}

#[test]
fn shown_notifications_are_replaced_by_tag_and_bounded() {
    let mut shown = Shown::default();
    shown.record(1, Some("a"), Some(LINK));
    shown.record(2, None, Some(DM_LINK));
    shown.record(3, Some(""), None);
    assert_eq!(shown.replaces_id(Some("a")), 1);
    assert_eq!(shown.replaces_id(Some("b")), 0);
    assert_eq!(shown.replaces_id(None), 0);
    assert_eq!(shown.replaces_id(Some("")), 0);
    // The server may answer with another ID than the one to replace.
    shown.record(4, Some("a"), Some(LINK));
    assert_eq!(shown.replaces_id(Some("a")), 4);
    assert_eq!(shown.entries.len(), 3);

    for id in 10..10 + 2 * MAX_SHOWN as u32 {
        shown.record(id, Some(&id.to_string()), Some(LINK));
    }
    assert_eq!(shown.entries.len(), MAX_SHOWN);
    assert_eq!(shown.replaces_id(Some("a")), 0, "the oldest goes first");

    let last = 9 + 2 * MAX_SHOWN as u32;
    shown.on_signal(ServerSignal::NotificationClosed { id: last });
    assert_eq!(shown.entries.len(), MAX_SHOWN - 1);
    assert_eq!(shown.replaces_id(Some(&last.to_string())), 0);
}

#[test]
fn signals_with_unexpected_arguments_are_ignored() -> TestResult {
    let signal =
        |member: &str| Message::signal(1, None, SERVER_PATH, SERVER, member, &("1", "text"));
    for member in [
        "ActionInvoked",
        "NotificationReplied",
        "NotificationClosed",
        "ActivationToken",
    ] {
        assert!(ServerSignal::parse(&signal(member)?).is_none(), "{member}");
    }
    let replied = (3u32, "text");
    let message = Message::signal(
        1,
        None,
        SERVER_PATH,
        SERVER,
        "NotificationReplied",
        &replied,
    )?;
    assert!(matches!(
        ServerSignal::parse(&message),
        Some(ServerSignal::NotificationReplied { id: 3, text }) if text == "text"
    ));
    Ok(())
}

#[test]
fn flatpak_is_found_by_its_variable_or_file() {
    assert!(in_flatpak(Some(OsStr::new("app.piluz.client")), false));
    assert!(in_flatpak(None, true));
    assert!(!in_flatpak(Some(OsStr::new("")), false));
    assert!(!in_flatpak(None, false));
}

#[test]
fn a_sandbox_posts_through_the_fallback_and_never_connects() -> TestResult {
    let fallback = MemoryNotifier::new();
    let (tx, connected) = channel();
    let connect: Connect = Box::new(move || {
        let _ = tx.send(());
        Err(Error::TimedOut)
    });
    let notifier = with_inline_reply(fallback.clone(), true, connect);
    notifier.notify(request(None, Some(LINK)))?;
    assert_eq!(fallback.len(), 1);
    // The closure and its sender are gone, so nothing can call it any more.
    assert_eq!(
        connected.recv_timeout(WAIT),
        Err(RecvTimeoutError::Disconnected)
    );
    Ok(())
}

#[test]
fn clicks_and_replies_come_back_with_the_link() -> TestResult {
    let bus = MockBus::start(&["actions", "body-markup", "inline-reply"])?;
    let client = Client::start(bus.connector());
    client.wait_for(Status::InlineReply)?;
    assert!(client.notifier.is_available());
    client.notifier.notify(request(Some("a"), Some(LINK)))?;
    client.notifier.notify(request(Some("b"), Some(DM_LINK)))?;
    let first = bus.notified.recv_timeout(WAIT)?;
    assert_eq!(first.5, ["default", "", "inline-reply", "Antworten"]);
    bus.notified.recv_timeout(WAIT)?;

    // Other programs' notifications, other buttons, and other senders deliver nothing. The
    // signals after them show that they were read.
    bus.server_signal("NotificationReplied", &(99u32, "other"))?;
    bus.server_signal("ActionInvoked", &(99u32, "default"))?;
    bus.server_signal("ActionInvoked", &(1u32, "inline-reply"))?;
    let forged = (1u32, "forged");
    bus.signal(":1.66", SERVER_PATH, SERVER, "NotificationReplied", &forged)?;
    bus.server_signal("ActionInvoked", &(1u32, "default"))?;
    assert_eq!(client.next()?, click(LINK));
    bus.server_signal("NotificationReplied", &(2u32, "see you <there> & then"))?;
    assert_eq!(client.next()?, reply(DM_LINK, "see you <there> & then"));

    // A closed notification is forgotten.
    bus.server_signal("NotificationClosed", &(1u32, 2u32))?;
    bus.server_signal("NotificationReplied", &(1u32, "late"))?;
    bus.server_signal("NotificationReplied", &(2u32, "again"))?;
    assert_eq!(client.next()?, reply(DM_LINK, "again"));
    assert!(client.fallback.is_empty());
    Ok(())
}

#[test]
fn a_tag_replaces_its_notification_even_when_the_old_one_was_closed() -> TestResult {
    let bus = MockBus::start(&["inline-reply"])?;
    let client = Client::start(bus.connector());
    let post = |tag| -> Result<u32, Box<dyn StdError>> {
        client.notifier.notify(request(tag, Some(LINK)))?;
        Ok(bus.notified.recv_timeout(WAIT)?.1)
    };
    // Posted before the capabilities are known.
    assert_eq!(post(Some("a"))?, 0);
    assert_eq!(post(Some("b"))?, 0);
    assert_eq!(post(None)?, 0);
    assert_eq!(post(Some("b"))?, 2);

    // This server reports the replaced notification as closed and gives the new one its ID.
    lock(&bus.desktop).closes_replaced = true;
    assert_eq!(post(Some("a"))?, 1);
    assert_eq!(post(Some("a"))?, 1);
    bus.server_signal("NotificationReplied", &(1u32, "still here"))?;
    assert_eq!(client.next()?, reply(LINK, "still here"));
    Ok(())
}

#[test]
fn a_server_without_a_reply_box_is_left_to_the_fallback() -> TestResult {
    let bus = MockBus::start(&["actions", "body"])?;
    let client = Client::start(bus.connector());
    client.wait_for(Status::Fallback)?;
    assert!(!client.notifier.is_available(), "as the fallback says");
    assert!(client.notifier.notify(request(None, None)).is_err());
    client.fallback.set_available(true);
    assert!(client.notifier.is_available());
    client.notifier.notify(request(None, Some(LINK)))?;
    assert_eq!(client.fallback.len(), 1);
    assert!(bus.notified.try_recv().is_err());
    Ok(())
}

#[test]
fn a_restarted_server_is_asked_again() -> TestResult {
    let bus = MockBus::start(&["inline-reply"])?;
    let client = Client::start(bus.connector());
    client.fallback.set_available(true);
    client.wait_for(Status::InlineReply)?;
    client.notifier.notify(request(Some("a"), Some(LINK)))?;
    assert_eq!(bus.notified.recv_timeout(WAIT)?.1, 0);

    bus.change_owner(None, &[])?;
    client.wait_for(Status::Fallback)?;
    client.notifier.notify(request(Some("a"), Some(LINK)))?;
    assert_eq!(client.fallback.len(), 1);

    bus.change_owner(Some(":1.8"), &["actions"])?;
    bus.change_owner(Some(SERVER_NAME), &["inline-reply"])?;
    client.wait_for(Status::InlineReply)?;
    // The IDs of the first server mean nothing to this one.
    client.notifier.notify(request(Some("a"), Some(LINK)))?;
    assert_eq!(bus.notified.recv_timeout(WAIT)?.1, 0);
    assert_eq!(client.fallback.len(), 1);
    Ok(())
}

#[test]
fn a_refused_notification_goes_to_the_fallback() -> TestResult {
    let bus = MockBus::start(&["inline-reply"])?;
    lock(&bus.desktop).refuses_notify = true;
    let client = Client::start(bus.connector());
    client.fallback.set_available(true);
    client.wait_for(Status::InlineReply)?;
    client.notifier.notify(request(None, Some(LINK)))?;
    client.wait_until("the fallback", || client.fallback.len() == 1)
}

#[test]
fn a_lost_bus_is_connected_again() -> TestResult {
    let bus = MockBus::start(&["inline-reply"])?;
    let client = Client::start(bus.connector());
    client.fallback.set_available(true);
    client.wait_for(Status::InlineReply)?;
    // No server at first, so that the state in between can be seen.
    lock(&bus.desktop).owner = None;
    bus.hang_up()?;
    client.wait_for(Status::Fallback)?;
    client.notifier.notify(request(None, Some(LINK)))?;
    client.wait_until("the fallback", || client.fallback.len() == 1)?;
    client.wait_until("a new connection", || lock(&bus.stream).is_some())?;
    // Sent again if it came before the new connection watched the server.
    client.wait_until("the new server", || {
        let _ = bus.change_owner(Some(SERVER_NAME), &["inline-reply"]);
        client.notifier.has_status(Status::InlineReply)
    })
}

#[test]
fn dropping_the_notifier_ends_its_thread() -> TestResult {
    let bus = MockBus::start(&["inline-reply"])?;
    let unreachable: Connect = Box::new(|| Err(Error::TimedOut));
    for (connect, status) in [
        (bus.connector(), Status::InlineReply),
        (unreachable, Status::Fallback),
    ] {
        let client = Client::start(connect);
        client.wait_for(status)?;
        drop(client.notifier);
        // The thread owns the sender.
        let ended = client.delivered.recv_timeout(WAIT).err();
        assert_eq!(ended, Some(RecvTimeoutError::Disconnected));
    }
    Ok(())
}

#[test]
fn installed_handlers_get_clicks_and_replies() {
    let (tx, clicks) = channel();
    crate::install_click_handler(move |link| drop(tx.send(link)));
    let (tx, replies) = channel();
    crate::install_reply_handler(move |reply| drop(tx.send(reply)));
    deliver(Delivery::Click(LINK.into()));
    let sent = NotificationReply {
        deep_link: DM_LINK.into(),
        text: "hi".into(),
    };
    deliver(Delivery::Reply(sent.clone()));
    assert_eq!(clicks.try_recv().as_deref(), Ok(LINK));
    assert_eq!(replies.try_recv(), Ok(sent));
}
