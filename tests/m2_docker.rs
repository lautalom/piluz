//! M2 end to end against the local Docker Zulip `13.5-0` stack behind `docker/zulip/proxy.py`.
//!
//! `AppHost` runs logged in as Bob with `#zune-fixtures > live-m2` open. Alice drives
//! messages, edits, reactions, a poll, typing, and deletions through her own `ZulipClient`;
//! a second client of Bob's changes his Topic visibility and read flags, and deletes his
//! event queue to force a real `BAD_EVENT_QUEUE_ID`. Every live update must reach Bob's
//! window within 1 s.
//!
//! Ignored by default; `scripts/m2-docker-demo.sh` boots the stack and runs it with
//! `ZUNE_DOCKER_URL` (default `http://127.0.0.1:19981`), `ZUNE_DOCKER_ALICE_EMAIL`,
//! `ZUNE_DOCKER_ALICE_API_KEY`, `ZUNE_DOCKER_BOB_EMAIL`, and `ZUNE_DOCKER_BOB_API_KEY`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use app::AppHost;
use rune::Waker;
use url::Url;
use zapi::{
    Credentials, FlagOp, GetMessagesQuery, MessageDestination, NarrowTerm, ReactionRequest,
    SecretString, SendMessageRequest, TypingOp, TypingRequest, UpdateMessageRequest, ZulipClient,
};
use zmodel::{
    AccountId, ChannelId, ConnectionState, ConversationKey, MessageId, UiAction, WidgetView,
};
use zplatform::MemorySecretStore;
use zstore::{AccountStore, account_db_path};
use zui::MessageRow;

const DEFAULT_URL: &str = "http://127.0.0.1:19981";
const CHANNEL: &str = "zune-fixtures";
const TOPIC: &str = "live-m2";
const LIVE_BUDGET: Duration = Duration::from_secs(1);
const SETUP_TIMEOUT: Duration = Duration::from_secs(60);
/// A long-poll on a deleted queue may only end at the server's long-poll timeout (90 s).
const RECOVERY_TIMEOUT: Duration = Duration::from_secs(150);

fn env_or(name: &str, default: Option<&str>) -> String {
    match std::env::var(name) {
        Ok(v) if !v.trim().is_empty() => v.trim().to_owned(),
        _ => default
            .map(str::to_owned)
            .unwrap_or_else(|| panic!("{name} must be set; run scripts/m2-docker-demo.sh")),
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

/// Polls until `done` holds and fails unless that happens within [`LIVE_BUDGET`] of
/// `started`. Prints and returns the latency.
fn wait_live(
    host: &mut AppHost,
    what: &str,
    started: Instant,
    done: impl Fn(&AppHost) -> bool,
) -> Duration {
    let seen = poll_until(host, LIVE_BUDGET * 5, done);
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

fn row(host: &AppHost, id: u64) -> Option<&MessageRow> {
    host.view
        .conversation
        .messages
        .iter()
        .find(|m| m.id == MessageId(id))
}

fn row_text(host: &AppHost, id: u64) -> String {
    row(host, id)
        .map(|m| m.body.plain_text())
        .unwrap_or_default()
}

fn window_ids(host: &AppHost) -> Vec<u64> {
    host.view
        .conversation
        .messages
        .iter()
        .map(|m| m.id.0)
        .collect()
}

fn total_unread(host: &AppHost) -> usize {
    host.view.status.total_unread
}

fn connection(host: &AppHost) -> ConnectionState {
    host.app_state
        .active()
        .map(|a| a.connection)
        .unwrap_or_default()
}

fn has_flag(host: &AppHost, id: u64, flag: &str) -> bool {
    host.app_state
        .active()
        .and_then(|a| a.messages.get(MessageId(id)))
        .is_some_and(|m| m.has_flag(flag))
}

fn poll_voters(host: &AppHost, id: u64, key: &str) -> Option<Vec<u64>> {
    match &row(host, id)?.widget {
        Some(WidgetView::Poll(poll)) => poll
            .options
            .iter()
            .find(|o| o.key == key)
            .map(|o| o.voter_ids.iter().map(|u| u.0).collect()),
        _ => None,
    }
}

fn thumbs(host: &AppHost, id: u64) -> Option<usize> {
    row(host, id)?
        .reactions
        .iter()
        .find(|p| p.emoji_code == "1f44d")
        .map(|p| p.count)
}

fn assert_ascending_unique(ids: &[u64], context: &str) {
    for pair in ids.windows(2) {
        assert!(
            pair[0] < pair[1],
            "{context}: not ascending or duplicated: {ids:?}"
        );
    }
}

/// Alice's and Bob's second clients, run on their own Tokio runtime.
struct Actors {
    rt: tokio::runtime::Runtime,
    alice: ZulipClient,
    bob: ZulipClient,
    channel_id: u64,
}

impl Actors {
    fn send(&self, content: &str) -> u64 {
        let req = SendMessageRequest {
            to: MessageDestination::Channel {
                channel_id: self.channel_id,
                topic: TOPIC.to_owned(),
            },
            content: content.to_owned(),
            queue_id: None,
            local_id: None,
            read_by_sender: None,
            idempotency_key: None,
        };
        self.rt
            .block_on(self.alice.send_message(&req))
            .expect("send")
            .id
    }

    fn edit(&self, id: u64, content: &str) {
        let req = UpdateMessageRequest {
            content: Some(content.to_owned()),
            ..UpdateMessageRequest::default()
        };
        self.rt
            .block_on(self.alice.update_message(id, &req))
            .expect("edit");
    }

    fn delete(&self, id: u64) {
        self.rt
            .block_on(self.alice.delete_message(id))
            .expect("delete");
    }

    fn react(&self, id: u64, add: bool) {
        let req = ReactionRequest {
            emoji_name: "thumbs_up".to_owned(),
            emoji_code: Some("1f44d".to_owned()),
            reaction_type: Some("unicode_emoji".to_owned()),
        };
        let done = if add {
            self.rt.block_on(self.alice.add_reaction(id, &req))
        } else {
            self.rt.block_on(self.alice.remove_reaction(id, &req))
        };
        done.expect("reaction");
    }

    fn typing(&self, op: TypingOp) {
        let req = TypingRequest {
            op,
            to: MessageDestination::Channel {
                channel_id: self.channel_id,
                topic: TOPIC.to_owned(),
            },
        };
        self.rt
            .block_on(self.alice.set_typing(&req))
            .expect("typing");
    }

    fn bob_user_topic(&self, policy: u8) {
        self.rt
            .block_on(self.bob.update_user_topic(self.channel_id, TOPIC, policy))
            .expect("user_topic");
    }

    fn bob_flag(&self, id: u64, op: FlagOp) {
        self.rt
            .block_on(self.bob.update_message_flags(&[id], op, "read"))
            .expect("flags");
    }

    /// IDs of the Topic's newest 200 messages, ascending, as the server has them.
    fn server_ids(&self) -> Vec<u64> {
        let narrow = vec![
            NarrowTerm::channel(self.channel_id),
            NarrowTerm::topic(TOPIC.to_owned()),
        ];
        let query = GetMessagesQuery::newest(narrow, 200);
        let mut ids: Vec<u64> = self
            .rt
            .block_on(self.alice.get_messages(&query))
            .expect("get_messages")
            .messages
            .iter()
            .map(|m| m.id)
            .collect();
        ids.sort_unstable();
        ids
    }
}

#[test]
#[ignore = "needs the Docker Zulip stack; run scripts/m2-docker-demo.sh"]
fn m2_live_events_against_docker_zulip() {
    let realm_url = env_or("ZUNE_DOCKER_URL", Some(DEFAULT_URL));
    let alice_email = env_or("ZUNE_DOCKER_ALICE_EMAIL", None);
    let alice_key = env_or("ZUNE_DOCKER_ALICE_API_KEY", None);
    let bob_email = env_or("ZUNE_DOCKER_BOB_EMAIL", None);
    let bob_key = env_or("ZUNE_DOCKER_BOB_API_KEY", None);
    let data = tempfile::tempdir().expect("tempdir");
    let data_dir = data.path().to_path_buf();
    let waker: Waker = Arc::new(|| {});
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    let mut actors = Actors {
        rt,
        alice: client(&realm_url, &alice_email, &alice_key),
        bob: client(&realm_url, &bob_email, &bob_key),
        channel_id: 0,
    };

    // Bob signs in through the form.
    let mut host = AppHost::new_offline(data_dir.clone(), Arc::new(MemorySecretStore::new()));
    host.start_runtime(Some(waker));
    let login = &mut host.view.login;
    login.realm_url.replace_text(&realm_url);
    login.email.replace_text(&bob_email);
    login.api_key.replace_text(&bob_key);
    let submission = login.submission().expect("form complete");
    login.submitting = true;
    host.view.pending_login = Some(submission);
    let ready = poll_until(&mut host, SETUP_TIMEOUT, |h| {
        h.view.sidebar.channels.iter().any(|c| c.name == CHANNEL)
    });
    assert!(
        ready,
        "channels did not load: login error {:?}",
        host.view.login.error
    );
    let channel_id: ChannelId = host
        .view
        .sidebar
        .channels
        .iter()
        .find(|c| c.name == CHANNEL)
        .map(|c| c.id)
        .expect("channel");
    actors.channel_id = channel_id.0;
    let account: AccountId = host.app_state.accounts[0].id.clone();
    let conv = ConversationKey::channel_topic(channel_id, TOPIC);

    // A previous failed run may have left the Topic muted.
    actors.bob_user_topic(0);
    let seed = actors.send("m2 docker seed: the live-m2 Topic exists");
    host.view
        .pending_actions
        .push(UiAction::OpenConversation(conv.clone()));
    let opened = poll_until(&mut host, SETUP_TIMEOUT, |h| {
        h.view.conversation.key.as_ref() == Some(&conv)
            && row(h, seed).is_some()
            && connection(h) == ConnectionState::Connected
            && h.last_queue_id(&account).is_some()
            && h.app_state
                .active()
                .is_some_and(|a| !a.messages.is_awaiting_resync())
    });
    assert!(
        opened,
        "{CHANNEL} > {TOPIC} did not open: {} messages, {:?}",
        host.view.conversation.messages.len(),
        connection(&host)
    );
    println!(
        "{CHANNEL} > {TOPIC}: {} messages on open",
        host.view.conversation.messages.len()
    );
    let mut latencies = Vec::new();

    // 1. New message.
    let started = Instant::now();
    let msg = actors.send("m2 docker live message: granite heron");
    latencies.push(wait_live(&mut host, "new_message", started, |h| {
        row_text(h, msg).contains("granite heron")
    }));
    let alice_id = host
        .app_state
        .active()
        .and_then(|a| a.messages.get(MessageId(msg)))
        .map(|m| m.sender_id.0)
        .expect("sender");

    // 2. Edit.
    let started = Instant::now();
    actors.edit(msg, "m2 docker edited message: granite falcon");
    latencies.push(wait_live(&mut host, "edit", started, |h| {
        row_text(h, msg).contains("granite falcon")
            && row(h, msg).is_some_and(|m| m.last_edit_timestamp.is_some())
    }));

    // 3. Reaction add and remove.
    let started = Instant::now();
    actors.react(msg, true);
    latencies.push(wait_live(&mut host, "reaction_add", started, |h| {
        thumbs(h, msg) == Some(1)
    }));
    let started = Instant::now();
    actors.react(msg, false);
    latencies.push(wait_live(&mut host, "reaction_remove", started, |h| {
        thumbs(h, msg).is_none()
    }));

    // 4. A poll and a vote.
    let started = Instant::now();
    let poll = actors.send("/poll m2 docker lunch?\nTacos\nSoup");
    latencies.push(wait_live(&mut host, "poll_message", started, |h| {
        poll_voters(h, poll, "canned,0") == Some(Vec::new())
    }));
    let vote = serde_json::json!({"type": "vote", "key": "canned,0", "vote": 1}).to_string();
    let started = Instant::now();
    actors
        .rt
        .block_on(actors.alice.post_submessage(poll, "widget", &vote))
        .expect("vote");
    latencies.push(wait_live(&mut host, "poll_vote", started, |h| {
        poll_voters(h, poll, "canned,0") == Some(vec![alice_id])
    }));

    // 5. Typing start and stop.
    let started = Instant::now();
    actors.typing(TypingOp::Start);
    latencies.push(wait_live(&mut host, "typing_start", started, |h| {
        h.view.conversation.typing_label.is_some()
    }));
    let started = Instant::now();
    actors.typing(TypingOp::Stop);
    latencies.push(wait_live(&mut host, "typing_stop", started, |h| {
        h.view.conversation.typing_label.is_none()
    }));

    // 6. Deletion of a second message.
    let started = Instant::now();
    let doomed = actors.send("m2 docker doomed message: granite otter");
    wait_live(&mut host, "doomed_message", started, |h| {
        row(h, doomed).is_some()
    });
    let started = Instant::now();
    actors.delete(doomed);
    latencies.push(wait_live(&mut host, "delete", started, |h| {
        row(h, doomed).is_none()
    }));

    // 7. Bob's own Topic visibility and read flag from his other client.
    let unread = total_unread(&host);
    let topic_unread = host
        .app_state
        .active()
        .map(|a| a.unread.topic_unread_count(channel_id, TOPIC))
        .unwrap_or_default();
    assert!(topic_unread > 0, "no unread messages in {TOPIC}");
    let started = Instant::now();
    actors.bob_user_topic(1);
    latencies.push(wait_live(&mut host, "topic_mute", started, |h| {
        total_unread(h) == unread - topic_unread
    }));
    let started = Instant::now();
    actors.bob_user_topic(0);
    latencies.push(wait_live(&mut host, "topic_unmute", started, |h| {
        total_unread(h) == unread
    }));
    let started = Instant::now();
    actors.bob_flag(msg, FlagOp::Add);
    latencies.push(wait_live(&mut host, "flag_read", started, |h| {
        total_unread(h) == unread - 1 && has_flag(h, msg, "read")
    }));
    let started = Instant::now();
    actors.bob_flag(msg, FlagOp::Remove);
    latencies.push(wait_live(&mut host, "flag_unread", started, |h| {
        total_unread(h) == unread && !has_flag(h, msg, "read")
    }));

    // 8. Real BAD_EVENT_QUEUE_ID: Bob's queue is deleted while Alice changes the Topic.
    let started = Instant::now();
    let victim = actors.send("m2 docker victim message: granite lynx");
    wait_live(&mut host, "victim_message", started, |h| {
        row(h, victim).is_some()
    });
    let old_qid = host
        .last_queue_id(&account)
        .map(str::to_owned)
        .expect("queue");
    actors
        .rt
        .block_on(actors.bob.delete_queue(&old_qid))
        .expect("delete_queue");
    let started = Instant::now();
    let new_a = actors.send("m2 docker during the gap: granite wren");
    let new_b = actors.send("m2 docker during the gap: granite ibis");
    actors.edit(msg, "m2 docker edited in the gap: granite kestrel");
    actors.delete(victim);
    let mut blank = false;
    let deadline = Instant::now() + RECOVERY_TIMEOUT;
    let recovered = loop {
        host.poll_once();
        blank |= host.view.conversation.messages.is_empty();
        if host.last_queue_id(&account).is_some_and(|q| q != old_qid)
            && connection(&host) == ConnectionState::Connected
            && row(&host, new_a).is_some()
            && row(&host, new_b).is_some()
            && row(&host, victim).is_none()
            && row_text(&host, msg).contains("granite kestrel")
        {
            break true;
        }
        if Instant::now() >= deadline {
            break false;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(
        recovered,
        "no recovery: queue changed {}, {:?}",
        host.last_queue_id(&account) != Some(old_qid.as_str()),
        connection(&host)
    );
    assert!(!blank, "blank window during recovery");
    println!(
        "latency queue_recovery: {} ms (delete_queue to converged window)",
        started.elapsed().as_millis()
    );
    let new_qid = host
        .last_queue_id(&account)
        .map(str::to_owned)
        .expect("queue");
    assert_ne!(new_qid, old_qid);

    // Zero gaps, duplicates, and ghosts: the window matches the server from its oldest ID.
    let ids = window_ids(&host);
    assert_ascending_unique(&ids, "recovered window");
    let first = *ids.first().expect("messages");
    let server: Vec<u64> = actors
        .server_ids()
        .into_iter()
        .filter(|id| *id >= first)
        .collect();
    assert_eq!(ids, server, "window differs from the server");
    assert!(!ids.contains(&victim) && !ids.contains(&doomed));
    assert!(row(&host, msg).is_some_and(|m| m.last_edit_timestamp.is_some()));
    let slowest = latencies.iter().max().copied().unwrap_or_default();
    println!("latency slowest_live_update: {} ms", slowest.as_millis());

    drop(host);
    {
        let store =
            AccountStore::open(account_db_path(&data_dir, &account).expect("path")).expect("db");
        let cached: Vec<u64> = store
            .load_recent_messages(&conv, 200)
            .expect("cached")
            .iter()
            .map(|m| m.id.0)
            .collect();
        let tail: Vec<u64> = cached.iter().copied().filter(|id| *id >= first).collect();
        assert_eq!(tail, ids, "SQLite differs from the live window");
    }

    // Restart offline: the same window from SQLite, edit included.
    let host = AppHost::new_offline(data_dir, Arc::new(MemorySecretStore::new()));
    assert_eq!(host.view.conversation.key, Some(conv));
    // The offline window holds the newest cached page, which may start later than the live
    // window did.
    let cold = window_ids(&host);
    let lo = first.max(*cold.first().expect("cached messages"));
    let from = |v: &[u64]| v.iter().copied().filter(|id| *id >= lo).collect::<Vec<_>>();
    assert_eq!(from(&cold), from(&ids), "offline window differs");
    assert!(row_text(&host, msg).contains("granite kestrel"));
    assert!(row(&host, msg).is_some_and(|m| m.last_edit_timestamp.is_some()));
    assert!(row(&host, victim).is_none() && row(&host, doomed).is_none());
    drop(host);
}
