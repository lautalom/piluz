//! M4 commands against `zmock`: feed fetches (`FetchFeed`), flag writes (`MarkFlags`,
//! `MarkFlagsForNarrow`), Topic visibility (`UpdateUserTopic`), Channel subscriptions and muting
//! (`SubscribeChannel`, `UnsubscribeChannel`, `SetChannelMuted`), and widget submessages
//! (`PostSubmessage`). Also covers how a queue expiry treats each kind and the `Debug`
//! redaction of the new commands and signals.

mod common;

use std::error::Error;
use std::time::Duration;

use common::{MockHarness, TestResult};
use zapi::{
    Anchor, DisplayRecipient, FlagOp, FlagsForNarrowRequest, GetMessagesQuery, MessageDto,
    NarrowTerm, RegisterRequest, ZulipEvent,
};
use zmock::Fault;
use zmodel::{
    AccountId, AccountRequest, AccountResponse, ActiveView, AllOrgSearch, ChannelId, MessageId,
    VisibilityPolicy,
};
use zsync::{SyncCommand, SyncSignal};

const CHANNEL: u64 = 5;
const FRIEND: u64 = 11;
/// How long a delayed request is held by the mock in the queue-expiry tests.
const HOLD: Duration = Duration::from_millis(1500);

fn account() -> AccountId {
    AccountId("acct-m4".to_owned())
}

struct Harness(MockHarness);

impl std::ops::Deref for Harness {
    type Target = MockHarness;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Harness {
    /// Starts a mock server and a supervisor, and waits until the queue is connected.
    async fn connected() -> Result<Self, Box<dyn Error>> {
        Ok(Self(MockHarness::connected(account()).await?))
    }

    fn send(&self, command: SyncCommand) -> TestResult {
        self.sup.send(command)?;
        Ok(())
    }

    /// Stops the supervisor, drains every signal, and asserts that none was an error.
    async fn finish(self) -> TestResult {
        self.0.finish().await
    }

    /// Waits for the first signal `pick` accepts.
    async fn wait_for<T>(
        &self,
        what: &str,
        mut pick: impl FnMut(&SyncSignal) -> Option<T>,
    ) -> Result<T, Box<dyn Error>> {
        self.rec
            .wait_until(what, |s| s.iter().find_map(&mut pick))
            .await
    }

    /// Waits for the `n`th (1-based) signal `pick` accepts and returns it with its index.
    async fn wait_nth<T>(
        &self,
        what: &str,
        n: usize,
        mut pick: impl FnMut(&SyncSignal) -> Option<T>,
    ) -> Result<(usize, T), Box<dyn Error>> {
        self.rec
            .wait_until(what, |s| {
                s.iter()
                    .enumerate()
                    .filter_map(|(i, sig)| pick(sig).map(|t| (i, t)))
                    .nth(n - 1)
            })
            .await
    }

    /// Waits for the `n`th `FlagsUpdated` and returns its result.
    async fn flags_updated(&self, n: usize) -> Result<Result<(), String>, Box<dyn Error>> {
        let (_, result) = self
            .wait_nth("FlagsUpdated", n, |s| match s {
                SyncSignal::Response(AccountResponse::FlagsUpdated { result, .. }) => {
                    Some(result.clone())
                }
                _ => None,
            })
            .await?;
        Ok(result)
    }

    /// Fetches `view` with `narrow` and returns the loaded page.
    async fn fetch_feed(
        &self,
        view: ActiveView,
        narrow: Vec<NarrowTerm>,
    ) -> Result<FeedPage, Box<dyn Error>> {
        self.send(SyncCommand::Request(AccountRequest::FetchFeed {
            view: view.clone(),
            generation: 3,
            query: GetMessagesQuery::newest(narrow, 100),
        }))?;
        self.wait_for("FeedLoaded", |s| match s {
            SyncSignal::Response(AccountResponse::FeedLoaded {
                view: v,
                generation: 3,
                messages,
                found_oldest,
                found_newest,
            }) if *v == view => Some(FeedPage {
                messages: messages.clone(),
                found_oldest: *found_oldest,
                found_newest: *found_newest,
            }),
            _ => None,
        })
        .await
    }

    /// Posts a channel message from a friend in `topic` with the user's `flags`.
    fn post(&self, topic: &str, html: &str, flags: &[&str]) -> MessageId {
        MessageId(
            self.server
                .post_as(FRIEND, "Mock Friend", CHANNEL, topic, html, flags),
        )
    }

    /// IDs in `narrow` that the server lists without the `read` flag.
    async fn unread_in(&self, narrow: Vec<NarrowTerm>) -> Result<Vec<u64>, Box<dyn Error>> {
        let resp = self
            .client
            .get_messages(&GetMessagesQuery::newest(narrow, 1000))
            .await?;
        Ok(resp
            .messages
            .iter()
            .filter(|m| !m.flags.iter().any(|f| f == "read"))
            .map(|m| m.id)
            .collect())
    }
}

struct FeedPage {
    messages: Vec<MessageDto>,
    found_oldest: bool,
    found_newest: bool,
}

fn ids(messages: &[MessageDto]) -> Vec<u64> {
    messages.iter().map(|m| m.id).collect()
}

/// The `update_message_flags` events seen so far, as `(op, flag, messages)`.
fn flag_events(signals: &[SyncSignal]) -> Vec<(FlagOp, String, Vec<u64>)> {
    signals
        .iter()
        .filter_map(|s| match s {
            SyncSignal::Event(e) => match &e.event {
                ZulipEvent::UpdateMessageFlags {
                    op, flag, messages, ..
                } => Some((*op, flag.clone(), messages.clone())),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn topic_narrow(topic: &str) -> Vec<NarrowTerm> {
    vec![NarrowTerm::channel(CHANNEL), NarrowTerm::topic(topic)]
}

fn mark_read_request(narrow: Vec<NarrowTerm>, num_after: u32) -> FlagsForNarrowRequest {
    FlagsForNarrowRequest {
        anchor: Anchor::Oldest,
        include_anchor: false,
        num_before: 0,
        num_after,
        narrow,
        op: FlagOp::Add,
        flag: "read".to_owned(),
    }
}

#[tokio::test]
async fn fetch_feed_loads_combined_starred_mentions_and_search() -> TestResult {
    let h = Harness::connected().await?;
    let plain = h.post("feeds", "<p>plain message</p>", &["read"]);
    let starred = h.post("feeds", "<p>keep this one</p>", &["read", "starred"]);
    let mentioned = h.post("feeds", "<p>@**Mock User** look</p>", &["mentioned"]);
    let found = h.post("feeds", "<p>the swordfish plan</p>", &["read"]);

    let combined = h.fetch_feed(ActiveView::CombinedFeed, Vec::new()).await?;
    let combined_ids = ids(&combined.messages);
    for id in [plain, starred, mentioned, found] {
        assert!(
            combined_ids.contains(&id.0),
            "{id:?} missing: {combined_ids:?}"
        );
    }
    assert!(combined.found_newest);

    let cases = [
        (
            ActiveView::Starred,
            vec![NarrowTerm::is("starred")],
            starred,
        ),
        (
            ActiveView::Mentions,
            vec![NarrowTerm::is("mentioned")],
            mentioned,
        ),
        (
            ActiveView::Search {
                query: "swordfish".to_owned(),
            },
            vec![NarrowTerm::search("swordfish")],
            found,
        ),
    ];
    for (view, narrow, want) in cases {
        let resp = h.fetch_feed(view.clone(), narrow).await?;
        assert_eq!(ids(&resp.messages), vec![want.0], "{view:?}");
        assert!(resp.found_oldest && resp.found_newest, "{view:?}");
    }
    h.finish().await
}

#[tokio::test]
async fn an_all_organizations_search_comes_back_with_its_ticket() -> TestResult {
    let h = Harness::connected().await?;
    let id = h.post("walrus", "<p>swordfish</p>", &["read"]);
    h.post("walrus", "<p>nothing</p>", &["read"]);
    let search = |generation| AllOrgSearch {
        viewer: AccountId("acct-elsewhere".to_owned()),
        query: "swordfish topic:walrus".to_owned(),
        generation,
    };
    let command = |generation| {
        SyncCommand::Request(AccountRequest::FetchAllOrgSearch {
            search: search(generation),
            query: GetMessagesQuery::newest(
                vec![NarrowTerm::topic("walrus"), NarrowTerm::search("swordfish")],
                200,
            ),
        })
    };
    h.send(command(1))?;
    let messages = h
        .wait_for("AllOrgSearchFetched", |s| match s {
            SyncSignal::Response(AccountResponse::AllOrgSearchFetched {
                search: s,
                messages,
            }) if *s == search(1) => Some(messages.clone()),
            _ => None,
        })
        .await?;
    assert_eq!(ids(&messages), vec![id.0]);

    h.server
        .push_fault_for("/api/v1/messages", Fault::Status(400));
    h.send(command(2))?;
    let error = h
        .wait_for("AllOrgSearchFetchFailed", |s| match s {
            SyncSignal::Response(AccountResponse::AllOrgSearchFetchFailed { search: s, error })
                if *s == search(2) =>
            {
                Some(error.clone())
            }
            _ => None,
        })
        .await?;
    assert!(!error.is_empty() && !error.contains("swordfish"), "{error}");
    h.finish().await
}

#[tokio::test]
async fn queue_expiry_aborts_a_delayed_feed_fetch() -> TestResult {
    let h = Harness::connected().await?;
    h.server
        .push_fault_for("/api/v1/messages", Fault::Delay(HOLD));
    h.send(SyncCommand::Request(AccountRequest::FetchFeed {
        view: ActiveView::CombinedFeed,
        generation: 1,
        query: GetMessagesQuery::newest(Vec::new(), 50),
    }))?;
    h.rec
        .wait_until("delay taken", |_| {
            (h.server.pending_faults() == 0).then_some(())
        })
        .await?;

    h.server.expire_all_queues();
    h.wait_for("QueueExpired", |s| {
        matches!(s, SyncSignal::QueueExpired).then_some(())
    })
    .await?;
    h.wait_nth("second Registered", 2, |s| {
        matches!(s, SyncSignal::Registered { .. }).then_some(())
    })
    .await?;

    // The held request would have answered by now if its task were still running.
    tokio::time::sleep(HOLD + Duration::from_millis(500)).await;
    let signals = h.rec.snapshot();
    let feeds = signals
        .iter()
        .filter(|s| matches!(s, SyncSignal::Response(AccountResponse::FeedLoaded { .. })))
        .count();
    assert_eq!(feeds, 0, "the stale feed fetch reported: {signals:?}");

    // A fetch issued after re-registration still works.
    let resp = h.fetch_feed(ActiveView::CombinedFeed, Vec::new()).await?;
    assert!(!resp.messages.is_empty());
    h.finish().await
}

#[tokio::test]
async fn fetch_feed_reports_a_server_error_without_the_query() -> TestResult {
    let h = Harness::connected().await?;
    h.server
        .push_fault_for("/api/v1/messages", Fault::Status(500));
    h.send(SyncCommand::Request(AccountRequest::FetchFeed {
        view: ActiveView::Search {
            query: "SECRETQUERY".to_owned(),
        },
        generation: 1,
        query: GetMessagesQuery::newest(vec![NarrowTerm::search("SECRETQUERY")], 50),
    }))?;
    let err = h
        .wait_for("FeedFailed", |s| match s {
            SyncSignal::Response(AccountResponse::FeedFailed { view, error, .. }) => {
                assert!(matches!(view, ActiveView::Search { query } if query == "SECRETQUERY"));
                assert!(!format!("{s:?}").contains("SECRETQUERY"), "{s:?}");
                Some(error.clone())
            }
            _ => None,
        })
        .await?;
    assert!(err.contains("500"), "{err}");
    assert!(!err.contains("SECRETQUERY"), "{err}");
    let signals = h.rec.snapshot();
    assert!(
        !signals
            .iter()
            .any(|s| matches!(s, SyncSignal::Response(AccountResponse::FeedLoaded { .. }))),
        "a failed fetch reported a feed: {signals:?}"
    );
    // A failed fetch has its own signal and is not reported a second time.
    h.finish().await
}

#[tokio::test]
async fn mark_flags_stars_unstars_and_marks_read() -> TestResult {
    let h = Harness::connected().await?;
    let id = h.post("flags", "<p>flag me</p>", &[]);

    let steps = [
        (FlagOp::Add, "starred"),
        (FlagOp::Remove, "starred"),
        (FlagOp::Add, "read"),
    ];
    for (n, (op, flag)) in steps.into_iter().enumerate() {
        h.send(SyncCommand::Request(AccountRequest::MarkFlags {
            message_ids: vec![id],
            op,
            flag: flag.to_owned(),
        }))?;
        assert_eq!(h.flags_updated(n + 1).await?, Ok(()), "{op:?} {flag}");
        h.rec
            .wait_until("update_message_flags event", |s| {
                (flag_events(s).len() > n).then_some(())
            })
            .await?;
        let (got_op, got_flag, messages) = flag_events(&h.rec.snapshot())[n].clone();
        assert_eq!((got_op, got_flag.as_str()), (op, flag));
        assert_eq!(messages, vec![id.0]);

        if flag == "starred" {
            let starred = h
                .client
                .get_messages(&GetMessagesQuery::newest(
                    vec![NarrowTerm::is("starred")],
                    100,
                ))
                .await?;
            let want = if op == FlagOp::Add {
                vec![id.0]
            } else {
                vec![]
            };
            assert_eq!(ids(&starred.messages), want, "after {op:?}");
        }
    }
    assert!(h.unread_in(topic_narrow("flags")).await?.is_empty());

    h.server
        .push_fault_for("/api/v1/messages/flags", Fault::Status(500));
    h.send(SyncCommand::Request(AccountRequest::MarkFlags {
        message_ids: vec![id],
        op: FlagOp::Add,
        flag: "starred".to_owned(),
    }))?;
    let err = h
        .flags_updated(steps.len() + 1)
        .await?
        .err()
        .ok_or("faulted MarkFlags should fail")?;
    assert!(err.contains("500"), "{err}");
    h.finish().await
}

#[tokio::test]
async fn mark_flags_for_narrow_marks_one_page() -> TestResult {
    let h = Harness::connected().await?;
    let topic = "bulk-one";
    let posted: Vec<u64> = (0..3)
        .map(|i| h.post(topic, &format!("<p>unread {i}</p>"), &[]).0)
        .collect();
    assert_eq!(h.unread_in(topic_narrow(topic)).await?, posted);

    h.send(SyncCommand::Request(AccountRequest::MarkFlagsForNarrow {
        message_ids: posted.iter().copied().map(MessageId).collect(),
        request: mark_read_request(topic_narrow(topic), 100),
    }))?;
    assert_eq!(h.flags_updated(1).await?, Ok(()));
    let events = h
        .rec
        .wait_until("update_message_flags event", |s| {
            let events = flag_events(s);
            (!events.is_empty()).then_some(events)
        })
        .await?;
    assert_eq!(events, vec![(FlagOp::Add, "read".to_owned(), posted)]);
    assert!(h.unread_in(topic_narrow(topic)).await?.is_empty());
    h.finish().await
}

#[tokio::test]
async fn mark_flags_for_narrow_pages_until_found_newest() -> TestResult {
    let h = Harness::connected().await?;
    let topic = "bulk-many";
    let page = 5;
    let posted: Vec<u64> = (0..12)
        .map(|i| h.post(topic, &format!("<p>unread {i}</p>"), &[]).0)
        .collect();
    // Untouched: another Topic in the same Channel.
    let other = h.post("bulk-other", "<p>leave me unread</p>", &[]);

    // Three pages are expected (5, 5, 2). The fourth fault fails any request after the
    // page that reports `found_newest`, which would turn the result into an error.
    let path = "/api/v1/messages/flags/narrow";
    for _ in 0..3 {
        h.server
            .push_fault_for(path, Fault::Delay(Duration::from_millis(1)));
    }
    h.server.push_fault_for(path, Fault::Status(500));

    h.send(SyncCommand::Request(AccountRequest::MarkFlagsForNarrow {
        message_ids: posted.iter().copied().map(MessageId).collect(),
        request: mark_read_request(topic_narrow(topic), page),
    }))?;
    assert_eq!(h.flags_updated(1).await?, Ok(()));
    assert_eq!(h.server.pending_faults(), 1, "expected exactly three pages");
    h.server.clear_faults();

    let events = h
        .rec
        .wait_until("three update_message_flags events", |s| {
            let events = flag_events(s);
            (events.len() >= 3).then_some(events)
        })
        .await?;
    let pages: Vec<Vec<u64>> = events
        .into_iter()
        .map(|(op, flag, messages)| {
            assert_eq!((op, flag.as_str()), (FlagOp::Add, "read"));
            messages
        })
        .collect();
    assert_eq!(
        pages,
        vec![
            posted[0..5].to_vec(),
            posted[5..10].to_vec(),
            posted[10..].to_vec()
        ]
    );
    assert!(h.unread_in(topic_narrow(topic)).await?.is_empty());
    assert_eq!(
        h.unread_in(topic_narrow("bulk-other")).await?,
        vec![other.0]
    );
    h.finish().await
}

#[tokio::test]
async fn mark_flags_for_narrow_stops_paging_when_a_page_fails() -> TestResult {
    let h = Harness::connected().await?;
    let topic = "SECRETTOPIC bulk-fail";
    let posted: Vec<u64> = (0..12)
        .map(|i| h.post(topic, &format!("<p>unread {i}</p>"), &[]).0)
        .collect();

    // Page 1 passes, page 2 fails. The third fault would be taken by a page 3, which must
    // never be sent.
    let path = "/api/v1/messages/flags/narrow";
    h.server
        .push_fault_for(path, Fault::Delay(Duration::from_millis(1)));
    h.server.push_fault_for(path, Fault::Status(500));
    h.server
        .push_fault_for(path, Fault::Delay(Duration::from_millis(1)));

    h.send(SyncCommand::Request(AccountRequest::MarkFlagsForNarrow {
        message_ids: posted.iter().copied().map(MessageId).collect(),
        request: mark_read_request(topic_narrow(topic), 5),
    }))?;
    let err = h
        .flags_updated(1)
        .await?
        .err()
        .ok_or("a failed page should fail the command")?;
    assert!(err.contains("500"), "{err}");
    for secret in ["SECRETTOPIC", "bulk-fail", "read"] {
        assert!(!err.contains(secret), "{secret} leaked in {err}");
    }
    assert_eq!(
        h.server.pending_faults(),
        1,
        "paging went on after the failure"
    );
    h.server.clear_faults();

    // Only page 1 was applied, and only one result is reported.
    assert_eq!(
        h.unread_in(topic_narrow(topic)).await?,
        posted[5..].to_vec()
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    let results = h
        .rec
        .snapshot()
        .iter()
        .filter(|s| {
            matches!(
                s,
                SyncSignal::Response(AccountResponse::FlagsUpdated { .. })
            )
        })
        .count();
    assert_eq!(results, 1);
    h.finish().await
}

#[tokio::test]
async fn update_user_topic_reports_and_echoes_each_policy() -> TestResult {
    let h = Harness::connected().await?;
    let topic = "visibility";
    let policies = [
        VisibilityPolicy::Muted,
        VisibilityPolicy::Unmuted,
        VisibilityPolicy::Followed,
    ];
    for (n, policy) in policies.into_iter().enumerate() {
        h.send(SyncCommand::Request(AccountRequest::UpdateUserTopic {
            channel_id: ChannelId(CHANNEL),
            topic: topic.to_owned(),
            policy,
            previous_policy: VisibilityPolicy::None,
        }))?;
        let (_, result) = h
            .wait_nth("TopicVisibilityUpdated", n + 1, |s| match s {
                SyncSignal::Response(AccountResponse::TopicVisibilityUpdated {
                    channel_id: ChannelId(CHANNEL),
                    topic: t,
                    previous_policy: VisibilityPolicy::None,
                    result,
                }) if t == topic => Some(result.clone()),
                _ => None,
            })
            .await?;
        assert_eq!(result, Ok(()), "{policy:?}");
        h.wait_for("user_topic event", |s| match s {
            SyncSignal::Event(e) => match &e.event {
                ZulipEvent::UserTopic(t)
                    if t.stream_id == CHANNEL
                        && t.topic_name == topic
                        && t.visibility_policy == policy.as_api() =>
                {
                    Some(())
                }
                _ => None,
            },
            _ => None,
        })
        .await?;
    }
    h.finish().await
}

#[tokio::test]
async fn channel_changes_report_and_echo() -> TestResult {
    const DESIGN: ChannelId = ChannelId(30);
    let h = Harness::connected().await?;
    h.server.add_channel(DESIGN.0, "design", "", false);
    let subscribe = |name: &str| {
        SyncCommand::Request(AccountRequest::SubscribeChannel {
            channel_id: DESIGN,
            name: name.to_owned(),
        })
    };
    let unsubscribe = |name: &str| {
        SyncCommand::Request(AccountRequest::UnsubscribeChannel {
            channel_id: DESIGN,
            name: name.to_owned(),
        })
    };
    let mute = |muted: bool| {
        SyncCommand::Request(AccountRequest::SetChannelMuted {
            channel_id: DESIGN,
            muted,
            previous_muted: !muted,
        })
    };
    let refused = || Err("HTTP 400 (BAD_REQUEST)".to_owned());
    // Each command with its result and the `op` of the event it causes.
    for (command, subscribed, result, op) in [
        (subscribe("design"), Some(true), Ok(()), Some("add")),
        (mute(true), None, Ok(()), Some("update")),
        (unsubscribe("design"), Some(false), Ok(()), Some("remove")),
        // The name went to another Channel, or to none.
        (subscribe("SECRETNAME"), Some(true), refused(), None),
        (unsubscribe("SECRETNAME"), Some(false), refused(), None),
        (mute(false), None, refused(), None),
    ] {
        let start = h.rec.snapshot().len();
        let expected = match (subscribed, &command) {
            (Some(subscribed), _) => {
                SyncSignal::Response(AccountResponse::ChannelSubscriptionFinished {
                    channel_id: DESIGN,
                    subscribed,
                    result,
                })
            }
            (
                None,
                SyncCommand::Request(AccountRequest::SetChannelMuted { previous_muted, .. }),
            ) => SyncSignal::Response(AccountResponse::ChannelMuteUpdated {
                channel_id: DESIGN,
                previous_muted: *previous_muted,
                result,
            }),
            (None, other) => return Err(format!("{other:?}").into()),
        };
        let what = format!("{expected:?}");
        h.send(command)?;
        h.rec
            .wait_until(&what, |s| {
                let echoed = op.is_none_or(|op| {
                    s[start..].iter().any(|s| {
                        matches!(s, SyncSignal::Event(e)
                            if matches!(&e.event, ZulipEvent::Subscription { op: o, .. } if o == op))
                    })
                });
                (echoed && s[start..].contains(&expected)).then_some(())
            })
            .await?;
    }
    h.finish().await
}

/// The server keeps the value of the request it handles last. A first change that is slow to
/// arrive must not land after the second.
#[tokio::test]
async fn channel_changes_reach_the_server_in_the_order_they_were_made() -> TestResult {
    let h = Harness::connected().await?;
    let slow = Fault::Delay(Duration::from_millis(300));
    h.server
        .push_fault_for("/api/v1/users/me/subscriptions", slow);
    for muted in [true, false] {
        h.send(SyncCommand::Request(AccountRequest::SetChannelMuted {
            channel_id: ChannelId(CHANNEL),
            muted,
            previous_muted: !muted,
        }))?;
    }
    for n in 1..=2 {
        let (_, (previous, result)) = h
            .wait_nth("ChannelMuteUpdated", n, |s| match s {
                SyncSignal::Response(AccountResponse::ChannelMuteUpdated {
                    previous_muted,
                    result,
                    ..
                }) => Some((*previous_muted, result.clone())),
                _ => None,
            })
            .await?;
        assert_eq!((previous, result), (n == 2, Ok(())), "answer {n}");
    }
    let reg = h.client.register(&RegisterRequest::default()).await?;
    let subscriptions = reg.subscriptions.unwrap_or_default();
    let channel = subscriptions.iter().find(|c| c.stream_id == CHANNEL);
    assert_eq!(channel.map(|c| c.is_muted), Some(false));

    // Topic policies share the lane.
    let slow = Fault::Delay(Duration::from_millis(300));
    h.server.push_fault_for("/api/v1/user_topics", slow);
    let (muted, followed) = (VisibilityPolicy::Muted, VisibilityPolicy::Followed);
    for (policy, previous_policy) in [(muted, VisibilityPolicy::None), (followed, muted)] {
        h.send(SyncCommand::Request(AccountRequest::UpdateUserTopic {
            channel_id: ChannelId(CHANNEL),
            topic: "t".to_owned(),
            policy,
            previous_policy,
        }))?;
    }
    h.wait_nth("TopicVisibilityUpdated", 2, |s| {
        matches!(
            s,
            SyncSignal::Response(AccountResponse::TopicVisibilityUpdated { .. })
        )
        .then_some(())
    })
    .await?;
    let reg = h.client.register(&RegisterRequest::default()).await?;
    let topics = reg.user_topics.unwrap_or_default();
    let policies: Vec<u8> = topics.iter().map(|t| t.visibility_policy).collect();
    assert_eq!(policies, [followed.as_api()]);
    h.finish().await
}

/// Channel changes do not depend on the event queue. Those on their way when it expires reach the
/// server and report.
#[tokio::test]
async fn queue_expiry_lets_delayed_channel_changes_finish() -> TestResult {
    let h = Harness::connected().await?;
    h.server
        .push_fault_for("/api/v1/users/me/subscriptions", Fault::Delay(HOLD));
    // The second one waits for the first.
    for muted in [true, false] {
        h.send(SyncCommand::Request(AccountRequest::SetChannelMuted {
            channel_id: ChannelId(CHANNEL),
            muted,
            previous_muted: !muted,
        }))?;
    }
    h.rec
        .wait_until("delay taken", |_| {
            (h.server.pending_faults() == 0).then_some(())
        })
        .await?;

    h.server.expire_all_queues();
    let (expired_at, ()) = h
        .wait_nth("QueueExpired", 1, |s| {
            matches!(s, SyncSignal::QueueExpired).then_some(())
        })
        .await?;
    for n in 1..=2 {
        let (at, result) = h
            .wait_nth("ChannelMuteUpdated", n, |s| match s {
                SyncSignal::Response(AccountResponse::ChannelMuteUpdated { result, .. }) => {
                    Some(result.clone())
                }
                _ => None,
            })
            .await?;
        assert!(at > expired_at, "change {n} finished after the expiry");
        assert_eq!(result, Ok(()), "change {n}");
    }
    h.finish().await
}

/// Waits for the `submessage` event carrying `content` on `message_id`.
async fn submessage_event(h: &Harness, message_id: MessageId, content: &str) -> TestResult {
    h.wait_for("submessage event", |s| match s {
        SyncSignal::Event(e) => match &e.event {
            ZulipEvent::Submessage {
                message_id: m,
                msg_type,
                content: c,
                ..
            } if *m == message_id.0 && msg_type == "widget" && c == content => Some(()),
            _ => None,
        },
        _ => None,
    })
    .await
}

async fn submessage_posted(
    h: &Harness,
    message_id: MessageId,
) -> Result<(usize, Result<(), String>), Box<dyn Error>> {
    h.wait_nth("SubmessagePosted", 1, |s| match s {
        SyncSignal::Response(AccountResponse::SubmessagePosted {
            message_id: m,
            result,
        }) if *m == message_id => Some(result.clone()),
        _ => None,
    })
    .await
}

#[tokio::test]
async fn a_reminder_reaches_the_server_and_a_refused_one_reports_why() -> TestResult {
    let h = Harness::connected().await?;
    let message_id = h.post("release", "<p>later</p>", &["read"]);
    for (id, deliver_at) in [(message_id, 1_900_000_000), (MessageId(9_999_997), 7)] {
        h.send(SyncCommand::Request(AccountRequest::CreateReminder {
            message_id: id,
            deliver_at,
        }))?;
        let (_, result) = h
            .wait_nth("ReminderCreated", 1, |s| match s {
                SyncSignal::Response(AccountResponse::ReminderCreated {
                    deliver_at: at,
                    result,
                }) if *at == deliver_at => Some(result.clone()),
                _ => None,
            })
            .await?;
        assert_eq!(result.is_ok(), id == message_id, "{result:?}");
    }
    let stored = h.server.reminders();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].message_id, message_id.0);
    assert_eq!(stored[0].scheduled_delivery_timestamp, 1_900_000_000);
    Ok(())
}

#[tokio::test]
async fn post_submessage_votes_and_strikes_with_live_events() -> TestResult {
    let h = Harness::connected().await?;
    let poll = h.post("widgets", "<p>/poll Lunch?</p>", &["read"]);
    let todo = h.post("widgets", "<p>/todo Chores</p>", &["read"]);
    let vote = r#"{"type":"vote","key":"canned,1","vote":1}"#;
    let strike = r#"{"type":"strike","key":"0,canned"}"#;

    for (message_id, content) in [(poll, vote), (todo, strike)] {
        h.send(SyncCommand::Request(AccountRequest::PostSubmessage {
            message_id,
            msg_type: "widget".to_owned(),
            content: content.to_owned(),
        }))?;
        let (_, result) = submessage_posted(&h, message_id).await?;
        assert_eq!(result, Ok(()), "{message_id:?}");
        submessage_event(&h, message_id, content).await?;
    }

    let missing = MessageId(9_999_997);
    h.send(SyncCommand::Request(AccountRequest::PostSubmessage {
        message_id: missing,
        msg_type: "widget".to_owned(),
        content: vote.to_owned(),
    }))?;
    let (_, result) = submessage_posted(&h, missing).await?;
    let err = result.err().ok_or("a missing message should fail")?;
    assert!(err.contains("404"), "{err}");
    assert!(!err.contains("vote"), "{err}");
    h.finish().await
}

#[tokio::test]
async fn queue_expiry_lets_a_delayed_submessage_finish() -> TestResult {
    let h = Harness::connected().await?;
    let poll = h.post("widgets", "<p>/poll Dinner?</p>", &["read"]);
    let vote = r#"{"type":"vote","key":"canned,0","vote":1}"#;
    h.server
        .push_fault_for("/api/v1/submessage", Fault::Delay(HOLD));
    h.send(SyncCommand::Request(AccountRequest::PostSubmessage {
        message_id: poll,
        msg_type: "widget".to_owned(),
        content: vote.to_owned(),
    }))?;
    h.rec
        .wait_until("delay taken", |_| {
            (h.server.pending_faults() == 0).then_some(())
        })
        .await?;

    h.server.expire_all_queues();
    let (expired_at, ()) = h
        .wait_nth("QueueExpired", 1, |s| {
            matches!(s, SyncSignal::QueueExpired).then_some(())
        })
        .await?;
    let (posted_at, result) = submessage_posted(&h, poll).await?;
    assert!(
        posted_at > expired_at,
        "the write finished after the expiry"
    );
    assert_eq!(result, Ok(()));
    // The re-registered queue receives the vote.
    submessage_event(&h, poll, vote).await?;
    h.finish().await
}

#[test]
fn debug_omits_queries_emails_topics_and_widget_text() {
    let query = "SECRETQUERY swordfish";
    let email = "boss@SECRETMAIL.test";
    let topic = "SECRETTOPIC layoffs";
    let narrow = vec![
        NarrowTerm::search(query),
        NarrowTerm::sender_email(email),
        NarrowTerm::new("dm", email),
        NarrowTerm::topic(topic),
        NarrowTerm::channel_name("SECRETCHANNEL"),
    ];
    let view = ActiveView::Search {
        query: query.to_owned(),
    };

    let commands = [
        SyncCommand::Request(AccountRequest::FetchFeed {
            view: view.clone(),
            generation: 1,
            query: GetMessagesQuery::newest(narrow.clone(), 50),
        }),
        SyncCommand::Request(AccountRequest::MarkFlagsForNarrow {
            message_ids: vec![MessageId(7)],
            request: mark_read_request(narrow, 100),
        }),
        SyncCommand::Request(AccountRequest::UpdateUserTopic {
            channel_id: ChannelId(CHANNEL),
            topic: topic.to_owned(),
            policy: VisibilityPolicy::Muted,
            previous_policy: VisibilityPolicy::None,
        }),
        SyncCommand::Request(AccountRequest::PostSubmessage {
            message_id: MessageId(42),
            msg_type: "widget".to_owned(),
            content: r#"{"type":"new_option","idx":1,"option":"SECRETOPTION"}"#.to_owned(),
        }),
        SyncCommand::Request(AccountRequest::PostSubmessage {
            message_id: MessageId(43),
            msg_type: "widget".to_owned(),
            content: r#"{"type":"new_task","key":"1,10","task":"SECRETTASK","desc":"SECRETDESC"}"#
                .to_owned(),
        }),
    ];
    let message = MessageDto {
        id: 7,
        sender_id: FRIEND,
        sender_full_name: "Mock Friend".to_owned(),
        sender_email: email.to_owned(),
        message_type: "stream".to_owned(),
        stream_id: Some(CHANNEL),
        subject: topic.to_owned(),
        display_recipient: DisplayRecipient::Channel("general".to_owned()),
        content: "<p>SECRETBODY swordfish</p>".to_owned(),
        timestamp: 1_700_000_000,
        flags: vec!["read".to_owned()],
        reactions: Vec::new(),
        submessages: Vec::new(),
        last_edit_timestamp: None,
        avatar_url: None,
    };
    let signals = [
        SyncSignal::Response(AccountResponse::FeedLoaded {
            view,
            generation: 1,
            messages: vec![message],
            found_oldest: true,
            found_newest: true,
        }),
        SyncSignal::Response(AccountResponse::FlagsUpdated {
            message_ids: vec![MessageId(7)],
            op: FlagOp::Remove,
            flag: "read".to_owned(),
            result: Err("HTTP 400 (BAD_REQUEST)".to_owned()),
        }),
        SyncSignal::Response(AccountResponse::TopicVisibilityUpdated {
            channel_id: ChannelId(CHANNEL),
            topic: topic.to_owned(),
            previous_policy: VisibilityPolicy::Followed,
            result: Ok(()),
        }),
        SyncSignal::Response(AccountResponse::SubmessagePosted {
            message_id: MessageId(42),
            result: Ok(()),
        }),
    ];
    let mut texts: Vec<String> = commands.iter().map(|c| format!("{c:?}")).collect();
    texts.extend(signals.iter().map(|s| format!("{s:?}")));
    for text in &texts {
        for secret in [
            "SECRETQUERY",
            "swordfish",
            "SECRETMAIL",
            "SECRETCHANNEL",
            "boss@",
            "SECRETTOPIC",
            "SECRETOPTION",
            "SECRETTASK",
            "SECRETDESC",
            "SECRETBODY",
        ] {
            assert!(!text.contains(secret), "{secret} leaked in {text}");
        }
    }
    assert!(texts[0].contains("query_len"), "{}", texts[0]);
    assert!(texts[0].contains("narrow_len: 5"), "{}", texts[0]);
    assert!(texts[1].contains("narrow_len: 5"), "{}", texts[1]);
    assert!(texts[2].contains("topic_len"), "{}", texts[2]);
    assert!(texts[2].contains("Muted"), "{}", texts[2]);
    assert!(texts[3].contains("content_len"), "{}", texts[3]);
    assert!(texts[5].contains("messages: 1"), "{}", texts[5]);
    assert!(texts[5].contains("found_newest: true"), "{}", texts[5]);
    assert!(texts[6].contains("HTTP 400"), "{}", texts[6]);
    assert!(texts[7].contains("topic_len: 19"), "{}", texts[7]);
    assert!(texts[7].contains("Followed"), "{}", texts[7]);
    assert!(texts[8].contains("MessageId(42)"), "{}", texts[8]);
}

#[tokio::test]
async fn rapid_three_toggle_star_reaches_server_in_fifo_order() -> TestResult {
    let h = Harness::connected().await?;
    let id = h.post("star-fifo", "<p>seed</p>", &[]);
    h.server.push_fault_for(
        "/api/v1/messages/flags",
        Fault::Delay(Duration::from_millis(120)),
    );
    for op in [FlagOp::Add, FlagOp::Remove, FlagOp::Add] {
        h.send(SyncCommand::Request(AccountRequest::MarkFlags {
            message_ids: vec![id],
            op,
            flag: "starred".to_owned(),
        }))?;
    }
    let mut ops = Vec::new();
    for n in 1..=3 {
        let (_, op) = h
            .wait_nth("FlagsUpdated", n, |s| match s {
                SyncSignal::Response(AccountResponse::FlagsUpdated {
                    op,
                    flag,
                    result: Ok(()),
                    ..
                }) if flag == "starred" => Some(*op),
                _ => None,
            })
            .await?;
        ops.push(op);
    }
    assert_eq!(ops, [FlagOp::Add, FlagOp::Remove, FlagOp::Add]);
    h.rec
        .wait_until("3 starred events", |s| {
            let evs: Vec<FlagOp> = flag_events(s)
                .into_iter()
                .filter(|(_, flag, _)| flag == "starred")
                .map(|(op, _, _)| op)
                .collect();
            (evs.len() == 3).then_some(evs)
        })
        .await
        .map(|evs| assert_eq!(evs, [FlagOp::Add, FlagOp::Remove, FlagOp::Add]))?;
    h.finish().await
}

#[tokio::test]
async fn mark_flags_for_narrow_terminates_on_zero_num_after_stalled_cursor_and_page_cap()
-> TestResult {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let mode = Arc::new(AtomicUsize::new(0));
    let count = Arc::new(AtomicUsize::new(0));
    let (mode_s, count_s) = (mode.clone(), count.clone());
    let server = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let (mode_c, count_c) = (mode_s.clone(), count_s.clone());
            tokio::spawn(async move {
                let mut raw = Vec::new();
                let mut chunk = [0u8; 4096];
                let header_end = loop {
                    let Ok(n) = stream.read(&mut chunk).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    raw.extend_from_slice(&chunk[..n]);
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos + 4;
                    }
                };
                let head = String::from_utf8_lossy(&raw[..header_end]).into_owned();
                let content_len = head
                    .lines()
                    .find_map(|line| {
                        let (name, val) = line.split_once(':')?;
                        name.trim()
                            .eq_ignore_ascii_case("content-length")
                            .then(|| val.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                while raw.len() < header_end + content_len {
                    let Ok(n) = stream.read(&mut chunk).await else {
                        return;
                    };
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&chunk[..n]);
                }
                let first = head.lines().next().unwrap_or("");
                let body = if first.contains("/api/v1/register") {
                    r#"{"result":"success","msg":"","queue_id":"q1","last_event_id":-1,"zulip_feature_level":277,"zulip_version":"9.0","event_queue_longpoll_timeout_secs":90}"#.to_owned()
                } else if first.contains("/api/v1/events") {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    r#"{"result":"success","msg":"","events":[]}"#.to_owned()
                } else if first.contains("/api/v1/messages/flags/narrow") {
                    let seq = count_c.fetch_add(1, Ordering::SeqCst) + 1;
                    let last = match mode_c.load(Ordering::SeqCst) {
                        0 | 2 => "10".to_owned(),
                        1 => "null".to_owned(),
                        _ => seq.to_string(),
                    };
                    format!(
                        r#"{{"result":"success","msg":"","processed_count":1,"updated_count":1,"first_processed_id":1,"last_processed_id":{last},"found_oldest":true,"found_newest":false}}"#
                    )
                } else {
                    r#"{"result":"success","msg":""}"#.to_owned()
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });

    let client = zapi::ZulipClient::new(zapi::Credentials {
        realm_url: format!("http://{addr}/").parse()?,
        username: "tester@zune.test".to_owned(),
        api_key: zapi::SecretString::new("key"),
    })?;
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let sup = zsync::AccountSupervisor::spawn(
        account(),
        client,
        RegisterRequest::default(),
        zsync::SyncConfig::default(),
        tx,
    );
    let rec = common::Recorder::spawn(account(), rx, true);
    rec.wait_until("connected", |s| {
        s.iter().any(common::is_connected).then_some(())
    })
    .await?;

    let req = |num_after| FlagsForNarrowRequest {
        anchor: Anchor::Oldest,
        include_anchor: true,
        num_before: 0,
        num_after,
        narrow: vec![NarrowTerm::channel(CHANNEL)],
        op: FlagOp::Add,
        flag: "read".to_owned(),
    };
    for (m, num_after, expected_reqs, nth) in [
        (0, 0, 1, 1),
        (1, 100, 1, 2),
        (2, 100, 2, 3),
        (3, 100, 20, 4),
    ] {
        mode.store(m, Ordering::SeqCst);
        count.store(0, Ordering::SeqCst);
        sup.send(SyncCommand::Request(AccountRequest::MarkFlagsForNarrow {
            message_ids: Vec::new(),
            request: req(num_after),
        }))?;
        rec.wait_until(&format!("FlagsUpdated {nth}"), |s| {
            let ok = s
                .iter()
                .filter(|sig| {
                    matches!(
                        sig,
                        SyncSignal::Response(AccountResponse::FlagsUpdated { result: Ok(()), .. })
                    )
                })
                .count();
            (ok >= nth).then_some(())
        })
        .await?;
        assert_eq!(count.load(Ordering::SeqCst), expected_reqs, "mode={m}");
    }
    sup.shutdown().await;
    server.abort();
    Ok(())
}
