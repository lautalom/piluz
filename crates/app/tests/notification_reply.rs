//! End to end against `zmock`: replies typed into a notification, handed to the host as the
//! platform's reply handler does. Every notification stays in a `MemoryNotifier`.

use std::error::Error;
use std::sync::Arc;
use std::time::{Duration, Instant};

use app::AppHost;
use zapi::{DisplayRecipient, GetMessagesQuery, MessageDto, ZulipClient};
use zmock::{FEATURE_LEVEL_13_5, Fault, MockConfig, MockServer};
use zmodel::{
    AccountId, AccountState, ActiveView, ChannelId, ConnectionState, ConversationKey, DraftKey,
    UiAction, UserId,
};
use zplatform::{MemoryNotifier, MemorySecretStore, NotificationReply};

#[path = "../../../tests/common/mod.rs"]
mod common;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const MESSAGES: &str = "/api/v1/messages";
const CHANNEL: u64 = 5;
const ME: u64 = 10;
const FRIEND: u64 = 11;
const TOPIC: &str = "heron nesting";
const FAILED: &str = "Your reply could not be sent.";
const UNTIL_THE_TEST_ENDS_IT: Duration = Duration::from_secs(3600);

/// A host signed in to two Organizations. `bravo` is active with an open Topic and a Draft in it.
struct Bench {
    host: AppHost,
    notifier: MemoryNotifier,
    alpha: MockServer,
    bravo: MockServer,
    a: AccountId,
    b: AccountId,
    _data: tempfile::TempDir,
    /// Last, so the servers stop inside their runtime.
    rt: tokio::runtime::Runtime,
}

impl Bench {
    fn new() -> TestResult<Self> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let server = |name: &str| {
            let mut config = MockConfig::new(FEATURE_LEVEL_13_5);
            config.username = format!("{name}@zune.test");
            config.poll_wait = Duration::from_millis(200);
            rt.block_on(MockServer::spawn(config))
        };
        let (alpha, bravo) = (server("alpha")?, server("bravo")?);
        let data = tempfile::tempdir()?;
        let notifier = MemoryNotifier::new();
        let secrets = Arc::new(MemorySecretStore::new());
        let host = AppHost::new_offline(data.path().join("piluz"), secrets)
            .with_notifier(Arc::new(notifier.clone()));
        let none = AccountId(String::new());
        let mut bench = Self {
            host,
            notifier,
            alpha,
            bravo,
            a: none.clone(),
            b: none,
            _data: data,
            rt,
        };
        bench.host.start_runtime(Some(Arc::new(|| {})));
        bench.a = bench.sign_in("alpha")?;
        bench.b = bench.sign_in("bravo")?;
        bench.act(UiAction::OpenConversation(topic(TOPIC)));
        bench.host.view.composer.body.replace_text("half a thought");
        bench.host.poll_once();
        Ok(bench)
    }

    fn sign_in(&mut self, name: &str) -> TestResult<AccountId> {
        let server = match name {
            "alpha" => &self.alpha,
            _ => &self.bravo,
        };
        let credentials = server.credentials();
        let before = self.host.app_state.active_account.clone();
        let login = &mut self.host.view.login;
        login.open = true;
        login.realm_url.replace_text(credentials.realm_url.as_str());
        login.email.replace_text(&credentials.username);
        login
            .api_key
            .replace_text(credentials.api_key.expose_secret());
        let submission = login.submission().ok_or("incomplete form")?;
        self.host
            .view
            .push_intent(zui::HostIntent::Login(submission));
        self.wait("the first sync", |h| {
            h.app_state.active_account != before
                && h.app_state.active().is_some_and(|a| {
                    a.connection == ConnectionState::Connected
                        && a.channels.contains_key(&ChannelId(CHANNEL))
                        && a.active_view.is_some()
                })
        })?;
        let id = self.host.app_state.active_account.clone();
        Ok(id.ok_or("no Account")?)
    }

    fn act(&mut self, action: UiAction) {
        self.host.view.push_action(action);
        self.host.poll_once();
    }

    fn wait(&mut self, what: &str, done: impl Fn(&AppHost) -> bool) -> TestResult {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            self.host.poll_once();
            if done(&self.host) {
                return Ok(());
            }
            if Instant::now() > deadline {
                return Err(format!("timed out waiting for {what}").into());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn reply(&mut self, link: &str, text: &str) -> bool {
        self.host.handle_notification_reply(&NotificationReply {
            deep_link: link.to_owned(),
            text: text.to_owned(),
        })
    }

    /// The user's own messages on `server`, oldest first.
    fn sent_to(&self, server: &MockServer) -> TestResult<Vec<MessageDto>> {
        let client = ZulipClient::new(server.credentials())?;
        let query = GetMessagesQuery::newest(Vec::new(), 100);
        let mut messages = self.rt.block_on(client.get_messages(&query))?.messages;
        messages.retain(|m| m.sender_id == ME && m.content.contains("reply:"));
        Ok(messages)
    }

    /// Waits until the user has sent `count` replies to `alpha`.
    fn wait_alpha(&mut self, count: usize) -> TestResult<Vec<MessageDto>> {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            self.host.poll_once();
            let sent = self.sent_to(&self.alpha)?;
            if sent.len() >= count {
                return Ok(sent);
            }
            if Instant::now() > deadline {
                return Err(format!("{} of {count} replies arrived", sent.len()).into());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn account(&self, id: &AccountId) -> TestResult<&AccountState> {
        Ok(self.host.app_state.account(id).ok_or("no Account")?)
    }

    /// The active Account, its view, its Drafts, and the text in the composer.
    fn assert_undisturbed(&self) -> TestResult {
        self.assert_undisturbed_with("half a thought")
    }

    fn assert_undisturbed_with(&self, draft: &str) -> TestResult {
        assert_eq!(self.host.app_state.active_account.as_ref(), Some(&self.b));
        let bravo = self.account(&self.b)?;
        let open = ActiveView::Conversation(topic(TOPIC));
        assert_eq!(bravo.active_view, Some(open));
        let drafts: Vec<_> = bravo
            .drafts
            .iter()
            .map(|(k, t)| (k, t.0.as_str()))
            .collect();
        let key = DraftKey::Conversation(topic(TOPIC));
        assert_eq!(drafts, [(&key, draft)]);
        assert_eq!(self.host.view.composer.body.text, draft);
        assert!(self.account(&self.a)?.drafts.is_empty());
        Ok(())
    }

    fn last_body(&self) -> Option<String> {
        self.notifier.sent().pop().map(|r| r.body)
    }
}

fn topic(name: &str) -> ConversationKey {
    ConversationKey::channel_topic(ChannelId(CHANNEL), name)
}

#[test]
fn replies_reach_the_topic_and_the_dm_of_a_background_account() -> TestResult {
    let logs = common::log_capture();
    let mut b = Bench::new()?;
    let friend = "Mock Friend";
    let html = "<p>question</p>";
    b.alpha
        .post_as(FRIEND, friend, CHANNEL, TOPIC, html, &["mentioned"]);
    let notifier = b.notifier.clone();
    b.wait("the mention", |_| notifier.len() == 1)?;
    b.alpha.post_dm_as(FRIEND, friend, &[ME], html, &[]);
    b.wait("the Direct Message", |_| notifier.len() == 2)?;
    let requests = notifier.sent();
    let label = |r: &zplatform::NotificationRequest| r.reply_label.clone();
    assert!(
        requests
            .iter()
            .all(|r| label(r).as_deref() == Some("Reply"))
    );

    let [mention, dm] = [0, 1].map(|i| requests[i].deep_link.clone().unwrap_or_default());
    assert!(b.reply(&mention, "  reply: in the marsh \n"));
    let sent = b.wait_alpha(1)?;
    assert_eq!(sent[0].stream_id, Some(CHANNEL));
    assert_eq!(sent[0].subject, TOPIC);
    assert!(sent[0].content.contains("reply: in the marsh"));
    assert!(b.reply(&dm, "reply: at noon"));
    let sent = b.wait_alpha(2)?;
    let DisplayRecipient::Users(users) = &sent[1].display_recipient else {
        return Err("not a Direct Message".into());
    };
    let mut users: Vec<u64> = users.iter().map(|u| u.id).collect();
    users.sort_unstable();
    assert_eq!(users, [ME, FRIEND]);
    assert!(sent[1].content.contains("reply: at noon"));

    b.assert_undisturbed()?;
    assert!(b.sent_to(&b.bravo)?.is_empty());
    assert_eq!(notifier.len(), 2);
    drop(b);
    let out = logs.contents();
    for secret in ["marsh", "at noon", "heron", "half a thought", "piluz://"] {
        assert!(!out.contains(secret), "{secret:?} leaked:\n{out}");
    }
    Ok(())
}

#[test]
fn a_reply_leaves_a_running_send_in_the_same_conversation_alone() -> TestResult {
    let mut b = Bench::new()?;
    let link = |id: &AccountId| {
        let (id, topic) = (&id.0, TOPIC.replace(' ', "%20"));
        format!("piluz://conversation/{id}/channel/{CHANNEL}/topic/{topic}")
    };
    // The composer's message is held by the server while the reply is sent and answered.
    b.bravo
        .push_fault_for_method("POST", MESSAGES, Fault::Delay(UNTIL_THE_TEST_ENDS_IT));
    let key = DraftKey::Conversation(topic(TOPIC));
    b.act(UiAction::SendDraft(key));
    let deadline = Instant::now() + Duration::from_secs(10);
    while b.bravo.pending_faults() > 0 {
        assert!(Instant::now() < deadline, "the send did not start");
        std::thread::sleep(Duration::from_millis(1));
    }
    b.host.view.composer.body.replace_text("the other half");
    b.host.poll_once();
    let to = link(&b.b);
    assert!(b.reply(&to, "reply: meanwhile"));
    b.wait("the reply", |h| {
        let rows = &h.view.conversation.messages;
        rows.iter()
            .any(|m| m.body.plain_text().contains("reply: meanwhile"))
    })?;
    // The answer to the reply is in by now or comes within this time.
    let _ = b.wait_alpha(0)?;
    for _ in 0..50 {
        b.host.poll_once();
        std::thread::sleep(Duration::from_millis(2));
    }
    let on_its_way: Vec<_> = b.account(&b.b)?.outbox.iter().map(|e| &e.body).collect();
    assert_eq!(on_its_way, ["half a thought"]);
    assert!(b.account(&b.b)?.send_state.is_sending());
    b.assert_undisturbed_with("the other half")?;

    b.bravo.end_running_delays();
    b.wait("the composer's message", |h| {
        let rows = &h.view.conversation.messages;
        rows.iter()
            .any(|m| m.body.plain_text().contains("half a thought"))
    })?;
    assert!(b.account(&b.b)?.outbox.is_empty());
    b.assert_undisturbed_with("the other half")?;
    assert!(b.notifier.is_empty());
    Ok(())
}

#[test]
fn a_reply_that_cannot_be_sent_is_announced() -> TestResult {
    let mut b = Bench::new()?;
    let dm = ConversationKey::direct_message([UserId(ME), UserId(FRIEND)]);
    let link = format!("piluz://conversation/{}/dm/{ME},{FRIEND}", b.a.0);

    // Nothing to send, or nowhere to send it.
    assert!(!b.reply(&link, " \n\t"));
    for unknown in [
        "piluz://conversation/acct-gone/dm/11",
        "https://zune.test/",
        "",
    ] {
        assert!(!b.reply(unknown, "reply: lost"), "{unknown}");
    }
    assert!(b.notifier.is_empty());
    let no_channel = format!("piluz://conversation/{}/channel/999/topic/x", b.a.0);
    assert!(!b.reply(&no_channel, "reply: lost"));
    assert_eq!(b.last_body().as_deref(), Some(FAILED));

    // The server refuses it. The text is not repeated on screen.
    b.alpha
        .push_fault_for_method("POST", MESSAGES, Fault::Status(400));
    assert!(b.reply(&link, "reply: refused"));
    let notifier = b.notifier.clone();
    b.wait("the refusal", |_| notifier.len() == 2)?;
    let Some(failure) = notifier.sent().pop() else {
        return Err("no notification".into());
    };
    assert_eq!(failure.title, "Piluz Mock: Direct message");
    assert_eq!(failure.body, FAILED);
    assert_eq!(failure.deep_link.as_deref(), Some(link.as_str()));
    assert_eq!(failure.tag, failure.deep_link);

    b.alpha.set_blackout(Some(Fault::DropConnection));
    let a = b.a.clone();
    b.wait("the lost connection", |h| {
        let acct = h.app_state.account(&a);
        acct.is_some_and(|a| a.connection != ConnectionState::Connected)
    })?;
    assert!(!b.reply(&link, "reply: offline"));
    assert_eq!(notifier.len(), 3);
    assert_eq!(b.last_body().as_deref(), Some(FAILED));

    b.host.view.push_intent(zui::HostIntent::Settings(
        zui::SettingsChange::NotificationsMuted(true),
    ));
    b.host.poll_once();
    assert!(!b.reply(&link, "reply: muted"));
    assert_eq!(notifier.len(), 3);

    b.assert_undisturbed()?;
    b.alpha.set_blackout(None);
    b.wait("the connection", |h| {
        let acct = h.app_state.account(&a);
        acct.is_some_and(|a| a.connection == ConnectionState::Connected)
    })?;
    assert!(b.sent_to(&b.alpha)?.is_empty(), "nothing is sent later");
    assert_ne!(b.account(&b.a)?.active_conversation, Some(dm));
    Ok(())
}
