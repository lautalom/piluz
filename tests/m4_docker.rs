//! M4 end to end against the local Docker Zulip `13.5-0` stack behind `docker/zulip/proxy.py`.
//!
//! Bob runs a full `AppHost` signed in through the login form. He sets a muted, a followed,
//! and an unmuted Topic through his host, and Alice posts into those and a normal Topic: in
//! the muted one a plain message, a direct `@**Bob Example**` mention, and an `@**all**`
//! wildcard mention, plus a Direct Message to Bob. Bob's live unread tracker must then match
//! a fresh `POST /register` `unread_msgs` snapshot exactly: total count, mention count,
//! per-Channel and per-Topic IDs, and every unread ID. Marking the Channel read
//! (`POST /messages/flags/narrow`) must clear it, muted Topics included, and match a fresh
//! snapshot again. Bob then searches with `channel:`, `topic:`, `is:starred`, and a unique
//! word, and stars a message into his Starred view. Finally Alice runs a second host, and
//! poll options, votes, todo tasks, and task toggles must travel between the two hosts
//! within 1 s each.
//!
//! Ignored by default; `scripts/m4-docker-demo.sh` boots the stack and runs it with
//! `ZUNE_DOCKER_URL` (default `http://127.0.0.1:19981`), `ZUNE_DOCKER_ALICE_EMAIL`,
//! `ZUNE_DOCKER_ALICE_API_KEY`, `ZUNE_DOCKER_BOB_EMAIL`, and `ZUNE_DOCKER_BOB_API_KEY`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use app::AppHost;
use rune::Waker;
use url::Url;
use zapi::{
    Credentials, MessageDestination, RegisterRequest, SecretString, SendMessageRequest,
    UnreadMsgsDto, ZulipClient,
};
use zmodel::{
    AccountState, ActiveView, ChannelId, ConnectionState, ConversationKey, MessageId, UiAction,
    UserId, VisibilityPolicy, WidgetView,
};
use zplatform::MemorySecretStore;

const DEFAULT_URL: &str = "http://127.0.0.1:19981";
const CHANNEL: &str = "zune-fixtures";
const BOB_NAME: &str = "Bob Example";
const LIVE_BUDGET: Duration = Duration::from_secs(1);
const SETUP_TIMEOUT: Duration = Duration::from_secs(60);
const SYNC_TIMEOUT: Duration = Duration::from_secs(15);

fn env_or(name: &str, default: Option<&str>) -> String {
    match std::env::var(name) {
        Ok(v) if !v.trim().is_empty() => v.trim().to_owned(),
        _ => default
            .map(str::to_owned)
            .unwrap_or_else(|| panic!("{name} must be set; run scripts/m4-docker-demo.sh")),
    }
}

fn client(realm_url: &str, email: &str, api_key: &str) -> ZulipClient {
    ZulipClient::new(Credentials {
        realm_url: Url::parse(realm_url).expect("realm URL"),
        username: email.to_owned(),
        api_key: SecretString::new(api_key.to_owned()),
    })
    .expect("client")
}

fn connection(host: &AppHost) -> ConnectionState {
    host.app_state
        .active()
        .map(|a| a.connection)
        .unwrap_or_default()
}

fn active(host: &AppHost) -> &AccountState {
    host.app_state.active().expect("active account")
}

fn push(host: &mut AppHost, action: UiAction) {
    host.view.push_action(action);
}

/// Signs `email` in through the login form and waits for the Channel list.
fn sign_in(data_dir: &Path, realm_url: &str, email: &str, api_key: &str) -> AppHost {
    let waker: Waker = Arc::new(|| {});
    let mut host = AppHost::new_offline(data_dir.to_path_buf(), Arc::new(MemorySecretStore::new()));
    host.start_runtime(Some(waker));
    let login = &mut host.view.login;
    login.realm_url.replace_text(realm_url);
    login.email.replace_text(email);
    login.api_key.replace_text(api_key);
    let submission = login.submission().expect("form complete");
    login.submitting = true;
    host.view.push_intent(zui::HostIntent::Login(submission));
    let deadline = Instant::now() + SETUP_TIMEOUT;
    while Instant::now() < deadline {
        host.poll_once();
        if host.view.sidebar.channels.iter().any(|c| c.name == CHANNEL)
            && connection(&host) == ConnectionState::Connected
        {
            return host;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!(
        "channels did not load: login error {:?}",
        host.view.login.error
    );
}

fn poll_until(host: &mut AppHost, timeout: Duration, done: impl Fn(&AppHost) -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        host.poll_once();
        if done(host) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// A fresh `/register` snapshot of `client`'s user, with its queue deleted at once.
fn fresh_unreads(rt: &tokio::runtime::Runtime, client: &ZulipClient) -> UnreadMsgsDto {
    rt.block_on(async {
        let reg = client
            .register(&RegisterRequest::default())
            .await
            .expect("register");
        if let Err(err) = client.delete_queue(&reg.queue_id).await {
            panic!("could not delete the snapshot queue: {err}");
        }
        reg.unread_msgs.expect("unread_msgs")
    })
}

/// Whether the server has `id` among `client`'s starred messages, polling `host` while it
/// waits up to [`SYNC_TIMEOUT`] for the answer to become `starred`. The model stars at once,
/// before the server has stored the flag.
fn wait_server_starred(
    rt: &tokio::runtime::Runtime,
    client: &ZulipClient,
    host: &mut AppHost,
    id: u64,
    starred: bool,
) -> bool {
    let deadline = Instant::now() + SYNC_TIMEOUT;
    loop {
        let reg = rt
            .block_on(client.register(&RegisterRequest::default()))
            .expect("register");
        rt.block_on(client.delete_queue(&reg.queue_id))
            .expect("delete queue");
        if reg.starred_messages.unwrap_or_default().contains(&id) == starred {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        poll_until(host, Duration::from_millis(100), |_| false);
    }
}

/// Polls fresh `/register` snapshots until the server reports every `(topic, policy)` pair in
/// `channel_id` among the user's `user_topics`, keeping `host` polled meanwhile. Each
/// snapshot's queue is deleted at once.
fn wait_server_user_topics(
    rt: &tokio::runtime::Runtime,
    client: &ZulipClient,
    host: &mut AppHost,
    channel_id: ChannelId,
    policies: &[(String, VisibilityPolicy)],
) -> bool {
    let deadline = Instant::now() + SYNC_TIMEOUT;
    loop {
        let reg = rt
            .block_on(client.register(&RegisterRequest::default()))
            .expect("register");
        rt.block_on(client.delete_queue(&reg.queue_id))
            .expect("delete queue");
        let topics = reg.user_topics.unwrap_or_default();
        let applied = policies.iter().all(|(topic, policy)| {
            topics.iter().any(|t| {
                t.stream_id == channel_id.0
                    && t.topic_name == *topic
                    && VisibilityPolicy::try_from(t.visibility_policy).ok() == Some(*policy)
            })
        });
        if applied {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        poll_until(host, Duration::from_millis(100), |_| false);
    }
}

fn sorted(ids: impl IntoIterator<Item = u64>) -> Vec<u64> {
    let set: BTreeSet<u64> = ids.into_iter().collect();
    set.into_iter().collect()
}

fn raw(ids: &[MessageId]) -> Vec<u64> {
    sorted(ids.iter().map(|id| id.0))
}

/// Compares Bob's live tracker with a server snapshot and prints a one-line summary.
fn assert_unread_parity(what: &str, acct: &AccountState, server: &UnreadMsgsDto) {
    let tracker = &acct.unread;
    let me = acct.user_id.expect("user ID");
    assert_eq!(
        tracker.total_unread_count() as u64,
        server.count,
        "{what}: total unread count"
    );
    assert_eq!(
        tracker.mention_count(),
        server.mentions.len(),
        "{what}: mention count"
    );
    let server_mentions = sorted(server.mentions.iter().copied());
    for id in tracker.mention_ids() {
        assert!(
            server_mentions.contains(&id.0),
            "{what}: mention {} not on the server",
            id.0
        );
    }
    let mut all = Vec::new();
    let mut channels: BTreeSet<u64> = BTreeSet::new();
    for s in &server.streams {
        let conv = ConversationKey::channel_topic(ChannelId(s.stream_id), s.topic.clone());
        assert_eq!(
            raw(&tracker.unread_ids(&conv)),
            sorted(s.unread_message_ids.iter().copied()),
            "{what}: unread IDs of a Topic in Channel {}",
            s.stream_id
        );
        channels.insert(s.stream_id);
        all.extend(s.unread_message_ids.iter().copied());
    }
    for channel in &channels {
        let expected = sorted(
            server
                .streams
                .iter()
                .filter(|s| s.stream_id == *channel)
                .flat_map(|s| s.unread_message_ids.iter().copied()),
        );
        assert_eq!(
            raw(&tracker.channel_all_unread_ids(ChannelId(*channel))),
            expected,
            "{what}: unread IDs of Channel {channel}"
        );
    }
    for pm in &server.pms {
        let conv = ConversationKey::direct_message([me, UserId(pm.other_user_id)]);
        assert_eq!(
            raw(&tracker.unread_ids(&conv)),
            sorted(pm.unread_message_ids.iter().copied()),
            "{what}: unread IDs of a Direct Message"
        );
        all.extend(pm.unread_message_ids.iter().copied());
    }
    for group in &server.huddles {
        all.extend(group.unread_message_ids.iter().copied());
    }
    assert_eq!(
        raw(&tracker.unread_message_ids()),
        sorted(all),
        "{what}: every unread ID"
    );
    println!(
        "unread parity {what}: count {} mentions {} topics {} direct {} ids {} (match)",
        server.count,
        server.mentions.len(),
        server.streams.len(),
        server.pms.len() + server.huddles.len(),
        tracker.unread_message_ids().len()
    );
}

/// Sends a message as Alice through her own client and returns its ID.
fn alice_send(
    rt: &tokio::runtime::Runtime,
    alice: &ZulipClient,
    to: MessageDestination,
    content: &str,
) -> u64 {
    let req = SendMessageRequest {
        to,
        content: content.to_owned(),
        queue_id: None,
        local_id: None,
        read_by_sender: Some(true),
        idempotency_key: None,
    };
    rt.block_on(alice.send_message(&req)).expect("send").id
}

fn feed_ids(host: &AppHost) -> Vec<u64> {
    active(host).feed_messages.iter().map(|m| m.id.0).collect()
}

/// Runs `action` and waits for the feed's first page.
fn load_feed(host: &mut AppHost, action: UiAction) {
    push(host, action);
    let loaded = poll_until(host, SYNC_TIMEOUT, |h| {
        let a = active(h);
        a.active_view.is_some() && !a.feed_loading
    });
    assert!(loaded, "feed did not load");
    assert_eq!(active(host).write_error, None);
}

/// Alice's and Bob's hosts, polled together.
struct Pair {
    alice: AppHost,
    bob: AppHost,
}

impl Pair {
    fn poll_until(&mut self, timeout: Duration, done: impl Fn(&AppHost, &AppHost) -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            self.alice.poll_once();
            self.bob.poll_once();
            if done(&self.alice, &self.bob) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Polls until `done` holds and fails unless that happens within [`LIVE_BUDGET`] of
    /// `started`. Prints and returns the latency.
    fn wait_live(
        &mut self,
        what: &str,
        started: Instant,
        done: impl Fn(&AppHost, &AppHost) -> bool,
    ) -> Duration {
        let seen = self.poll_until(LIVE_BUDGET * 5, done);
        let elapsed = started.elapsed();
        assert!(seen, "{what}: not seen within {:?}", LIVE_BUDGET * 5);
        println!("latency {what}: {} ms", elapsed.as_millis());
        assert!(
            elapsed < LIVE_BUDGET,
            "{what}: took {} ms",
            elapsed.as_millis()
        );
        elapsed
    }

    fn open_both(&mut self, conv: &ConversationKey) {
        for host in [&mut self.alice, &mut self.bob] {
            push(host, UiAction::OpenConversation(conv.clone()));
        }
        let ready = |h: &AppHost| {
            h.view.conversation.key.as_ref() == Some(conv)
                && connection(h) == ConnectionState::Connected
                && !active(h).messages.is_awaiting_resync()
        };
        assert!(
            self.poll_until(SETUP_TIMEOUT, |a, b| ready(a) && ready(b)),
            "conversation did not open in both hosts"
        );
    }
}

fn widget(host: &AppHost, id: u64) -> Option<WidgetView> {
    active(host)
        .messages
        .get(MessageId(id))
        .and_then(|m| m.widget.clone())
}

fn poll_options(host: &AppHost, id: u64) -> Vec<zmodel::PollOptionView> {
    match widget(host, id) {
        Some(WidgetView::Poll(p)) => p.options,
        _ => Vec::new(),
    }
}

fn todo_tasks(host: &AppHost, id: u64) -> Vec<zmodel::TodoTaskView> {
    match widget(host, id) {
        Some(WidgetView::Todo(t)) => t.tasks,
        _ => Vec::new(),
    }
}

#[test]
#[ignore = "needs the Docker Zulip stack; run scripts/m4-docker-demo.sh"]
fn m4_unread_parity_search_and_widgets_against_docker_zulip() {
    let realm_url = env_or("ZUNE_DOCKER_URL", Some(DEFAULT_URL));
    let alice_email = env_or("ZUNE_DOCKER_ALICE_EMAIL", None);
    let alice_key = env_or("ZUNE_DOCKER_ALICE_API_KEY", None);
    let bob_email = env_or("ZUNE_DOCKER_BOB_EMAIL", None);
    let bob_key = env_or("ZUNE_DOCKER_BOB_API_KEY", None);
    let alice_data = tempfile::tempdir().expect("tempdir");
    let bob_data = tempfile::tempdir().expect("tempdir");
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    let alice_client = client(&realm_url, &alice_email, &alice_key);
    let bob_client = client(&realm_url, &bob_email, &bob_key);
    // Each run uses Topic names and text no earlier run used.
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default();

    let mut bob = sign_in(bob_data.path(), &realm_url, &bob_email, &bob_key);
    let channel_id = bob
        .view
        .sidebar
        .channels
        .iter()
        .find(|c| c.name == CHANNEL)
        .map(|c| c.id)
        .expect("channel");
    let bob_id = active(&bob).user_id.expect("Bob's user ID");

    // 1. Topic visibility set through Bob's host, then Alice posts.
    let normal = format!("m4-normal-{nonce}");
    let muted = format!("m4-muted-{nonce}");
    let followed = format!("m4-followed-{nonce}");
    let unmuted = format!("m4-unmuted-{nonce}");
    let policies = [
        (muted.clone(), VisibilityPolicy::Muted),
        (followed.clone(), VisibilityPolicy::Followed),
        (unmuted.clone(), VisibilityPolicy::Unmuted),
    ];
    for (topic, policy) in &policies {
        push(
            &mut bob,
            UiAction::SetTopicVisibility {
                channel_id,
                topic: topic.clone(),
                policy: *policy,
            },
        );
    }
    let applied = poll_until(&mut bob, SYNC_TIMEOUT, |h| {
        policies
            .iter()
            .all(|(t, p)| active(h).unread.topic_policy(channel_id, t) == *p)
    });
    assert!(applied, "visibility policies did not apply");
    assert_eq!(active(&bob).write_error, None);
    // The host applies the policies optimistically; Alice must not post until the server
    // holds them, or it counts her messages under the old policies.
    assert!(
        wait_server_user_topics(&rt, &bob_client, &mut bob, channel_id, &policies),
        "the server never reported the visibility policies"
    );

    let to = |topic: &str| MessageDestination::Channel {
        channel_id: channel_id.0,
        topic: topic.to_owned(),
    };
    let mut posted = vec![
        alice_send(&rt, &alice_client, to(&normal), "m4 parity: normal one"),
        alice_send(&rt, &alice_client, to(&normal), "m4 parity: normal two"),
        alice_send(&rt, &alice_client, to(&muted), "m4 parity: muted plain"),
        alice_send(
            &rt,
            &alice_client,
            to(&muted),
            &format!("m4 parity: @**{BOB_NAME}** muted direct mention"),
        ),
        alice_send(
            &rt,
            &alice_client,
            to(&muted),
            "m4 parity: @**all** muted wildcard mention",
        ),
        alice_send(&rt, &alice_client, to(&followed), "m4 parity: followed"),
        alice_send(&rt, &alice_client, to(&unmuted), "m4 parity: unmuted"),
    ];
    posted.push(alice_send(
        &rt,
        &alice_client,
        MessageDestination::Direct {
            user_ids: vec![bob_id.0],
        },
        "m4 parity: direct message",
    ));
    let arrived = poll_until(&mut bob, SYNC_TIMEOUT, |h| {
        posted
            .iter()
            .all(|id| active(h).unread.is_unread(MessageId(*id)))
    });
    assert!(arrived, "Alice's messages did not reach Bob as unread");
    let tracker = &active(&bob).unread;
    assert!(tracker.is_topic_muted(channel_id, &muted));
    assert_eq!(tracker.topic_unread_count(channel_id, &muted), 3);
    assert!(tracker.mention_ids().contains(&MessageId(posted[3])));
    let server = fresh_unreads(&rt, &bob_client);
    assert!(
        !server.mentions.contains(&posted[4]),
        "the server counts a wildcard mention in a muted Topic"
    );
    assert_unread_parity("after posts", active(&bob), &server);

    // 2. Marking the Channel read clears it, muted Topic included.
    push(&mut bob, UiAction::MarkChannelRead(channel_id));
    bob.poll_once();
    assert!(
        active(&bob)
            .unread
            .channel_all_unread_ids(channel_id)
            .is_empty()
    );
    let mut server = fresh_unreads(&rt, &bob_client);
    let deadline = Instant::now() + SYNC_TIMEOUT;
    while server.streams.iter().any(|s| s.stream_id == channel_id.0) {
        assert!(Instant::now() < deadline, "the server kept Channel unreads");
        poll_until(&mut bob, Duration::from_millis(200), |_| false);
        server = fresh_unreads(&rt, &bob_client);
    }
    poll_until(&mut bob, Duration::from_millis(300), |_| false);
    assert_eq!(active(&bob).write_error, None);
    assert_unread_parity("after marking the channel read", active(&bob), &server);

    // 3. Live server search and starring.
    let token = format!("m4token{nonce}");
    let search_topic = format!("m4-search-{nonce}");
    let found = alice_send(
        &rt,
        &alice_client,
        to(&search_topic),
        &format!("m4 search target {token}"),
    );
    assert!(poll_until(&mut bob, SYNC_TIMEOUT, |h| active(h)
        .unread
        .is_unread(MessageId(found))));

    load_feed(&mut bob, UiAction::Search(format!("channel:{CHANNEL}")));
    let ids = feed_ids(&bob);
    assert!(
        ids.contains(&found),
        "channel: search lacks the new message"
    );
    assert!(active(&bob).feed_messages.iter().all(|m| matches!(
        &m.conversation,
        ConversationKey::ChannelTopic { channel_id: c, .. } if *c == channel_id
    )));
    load_feed(
        &mut bob,
        UiAction::Search(format!("channel:{CHANNEL} topic:{search_topic}")),
    );
    assert_eq!(feed_ids(&bob), vec![found]);
    load_feed(&mut bob, UiAction::Search(token.clone()));
    assert_eq!(feed_ids(&bob), vec![found]);
    assert!(!active(&bob).search_is_local);

    push(&mut bob, UiAction::ToggleStar(MessageId(found)));
    assert!(poll_until(&mut bob, SYNC_TIMEOUT, |h| active(h)
        .starred_ids
        .contains(&MessageId(found))));
    assert!(
        wait_server_starred(&rt, &bob_client, &mut bob, found, true),
        "the server did not store the star"
    );
    load_feed(&mut bob, UiAction::OpenView(ActiveView::Starred));
    assert!(feed_ids(&bob).contains(&found), "Starred lacks the message");
    load_feed(&mut bob, UiAction::Search("is:starred".to_owned()));
    assert!(
        feed_ids(&bob).contains(&found),
        "is:starred lacks the message"
    );
    // Unstarred again so starred messages do not pile up across runs.
    load_feed(&mut bob, UiAction::OpenView(ActiveView::Starred));
    push(&mut bob, UiAction::ToggleStar(MessageId(found)));
    assert!(poll_until(&mut bob, SYNC_TIMEOUT, |h| {
        !active(h).starred_ids.contains(&MessageId(found)) && !feed_ids(h).contains(&found)
    }));
    assert!(
        wait_server_starred(&rt, &bob_client, &mut bob, found, false),
        "the server kept the star"
    );
    println!("search: channel:, topic:, a unique word, and is:starred found the message");

    // 4. Poll and todo widgets between Alice and Bob.
    let alice = sign_in(alice_data.path(), &realm_url, &alice_email, &alice_key);
    let mut pair = Pair { alice, bob };
    let widget_topic = format!("m4-widgets-{nonce}");
    let conv = ConversationKey::channel_topic(channel_id, widget_topic.clone());
    let poll = alice_send(
        &rt,
        &alice_client,
        to(&widget_topic),
        &format!("/poll m4 poll {nonce}\nTacos\nSoup"),
    );
    let todo = alice_send(
        &rt,
        &alice_client,
        to(&widget_topic),
        &format!("/todo m4 todo {nonce}"),
    );
    pair.open_both(&conv);
    assert!(
        pair.poll_until(SYNC_TIMEOUT, |a, b| {
            poll_options(a, poll).len() == 2
                && poll_options(b, poll).len() == 2
                && matches!(widget(a, todo), Some(WidgetView::Todo(_)))
                && matches!(widget(b, todo), Some(WidgetView::Todo(_)))
        }),
        "widgets did not load in both hosts"
    );

    let option = format!("Noodles {nonce}");
    let started = Instant::now();
    push(
        &mut pair.alice,
        UiAction::PollAddOption {
            message_id: MessageId(poll),
            option_text: option.clone(),
        },
    );
    let added = |h: &AppHost| poll_options(h, poll).into_iter().find(|o| o.text == option);
    pair.wait_live("poll option Alice -> Bob", started, |_, b| {
        added(b).is_some()
    });
    let key = added(&pair.bob).map(|o| o.key).expect("option key");

    let started = Instant::now();
    push(
        &mut pair.bob,
        UiAction::PollVote {
            message_id: MessageId(poll),
            option_key: key.clone(),
        },
    );
    pair.wait_live("poll vote Bob -> Alice", started, |a, _| {
        poll_options(a, poll)
            .iter()
            .any(|o| o.key == key && o.voter_ids == [bob_id])
    });

    let task = format!("Book venue {nonce}");
    let started = Instant::now();
    push(
        &mut pair.alice,
        UiAction::TodoAddTask {
            message_id: MessageId(todo),
            task: task.clone(),
            desc: String::new(),
        },
    );
    let task_key = |h: &AppHost| {
        todo_tasks(h, todo)
            .into_iter()
            .find(|t| t.task == task)
            .map(|t| t.key)
    };
    pair.wait_live("todo task Alice -> Bob", started, |_, b| {
        task_key(b).is_some()
    });
    let key = task_key(&pair.bob).expect("task key");

    let started = Instant::now();
    push(
        &mut pair.bob,
        UiAction::TodoToggleTask {
            message_id: MessageId(todo),
            task_key: key.clone(),
        },
    );
    pair.wait_live("todo toggle Bob -> Alice", started, |a, _| {
        todo_tasks(a, todo)
            .iter()
            .any(|t| t.key == key && t.completed)
    });
    for host in [&pair.alice, &pair.bob] {
        assert_eq!(active(host).write_error, None);
    }
}
