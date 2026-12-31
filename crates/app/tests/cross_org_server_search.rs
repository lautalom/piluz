//! Searching every Organization at once against live `zmock` servers. The servers give the same IDs
//! to different Channels, users, and messages, as two real ones do.

use std::error::Error;
use std::sync::Arc;
use std::time::{Duration, Instant};

use app::AppHost;
use zmock::{FEATURE_LEVEL_13_5, Fault, MockConfig, MockServer};
use zmodel::{
    AccountId, AccountState, ActiveView, ChannelId, ConnectionState, ConversationKey, MessageId,
    ServerSearch, UiAction, UserId,
};
use zplatform::MemorySecretStore;
use zui::CachedOrgs;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const EMAIL: &str = "search@zune.test";
const API_KEY: &str = "X1searchKEYq1w2e3r4t5y6u7i8o9p0a";
const UNTIL_THE_TEST_ENDS_IT: Duration = Duration::from_secs(3600);

/// The Channel "planning" and the user "Zoe Quill" on the first server. On the second they have
/// each other's numbers from [`SECOND`], where these belong to someone and something else.
const FIRST: Ids = Ids {
    planning: 21,
    lounge: 22,
    zoe: 31,
    yan: 32,
};
const SECOND: Ids = Ids {
    planning: 22,
    lounge: 21,
    zoe: 32,
    yan: 31,
};

#[derive(Clone, Copy)]
struct Ids {
    planning: u64,
    lounge: u64,
    zoe: u64,
    yan: u64,
}

struct Org {
    server: MockServer,
    ids: Ids,
    account: AccountId,
}

impl Org {
    /// Posts a starred message from Zoe in "planning".
    fn post(&self, topic: &str, text: &str) -> u64 {
        let html = format!("<p>{text}</p>");
        let (zoe, planning) = (self.ids.zoe, self.ids.planning);
        let flags = ["read", "starred"];
        self.server
            .post_as(zoe, "Zoe Quill", planning, topic, &html, &flags)
    }
}

/// The event of a user who joined.
fn joined(user_id: u64, full_name: &str) -> serde_json::Value {
    serde_json::json!({
        "type": "realm_user", "op": "add",
        "person": {"user_id": user_id, "full_name": full_name, "is_active": true}
    })
}

/// Posts a read message.
fn post(server: &MockServer, sender: u64, channel: u64, topic: &str, text: &str) -> u64 {
    let html = format!("<p>{text}</p>");
    server.post_as(sender, "Someone", channel, topic, &html, &["read"])
}

/// A host signed in to two servers. `seed` fills them before the sign-in, so those messages are on
/// the servers and in no cache.
struct Bench {
    host: AppHost,
    orgs: [Org; 2],
    _data: tempfile::TempDir,
    /// Last, so the servers stop inside their runtime.
    _rt: tokio::runtime::Runtime,
}

impl Bench {
    fn new(seed: impl Fn(&MockServer, Ids)) -> TestResult<Self> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let data = tempfile::tempdir()?;
        let secrets = Arc::new(MemorySecretStore::new());
        let mut host = AppHost::new_offline(data.path().join("piluz"), secrets);
        host.start_runtime(Some(Arc::new(|| {})));
        let mut org = |ids: Ids| -> TestResult<Org> {
            let mut config = MockConfig::new(FEATURE_LEVEL_13_5);
            config.username = EMAIL.to_owned();
            config.api_key = API_KEY.to_owned();
            config.poll_wait = Duration::from_millis(500);
            let users = [(ids.zoe, "Zoe Quill"), (ids.yan, "Yan Birch")];
            config.fixtures.events = users.map(|(id, name)| joined(id, name)).to_vec();
            let server = rt.block_on(MockServer::spawn(config))?;
            server.add_channel(ids.planning, "planning", "", false);
            server.add_channel(ids.lounge, "lounge", "", false);
            seed(&server, ids);
            let known: Vec<_> = host
                .app_state
                .accounts
                .iter()
                .map(|a| a.id.clone())
                .collect();
            let login = &mut host.view.login;
            login.realm_url.replace_text(server.url().to_string());
            login.email.replace_text(EMAIL);
            login.api_key.replace_text(API_KEY);
            let submission = login.submission().ok_or("incomplete form")?;
            host.view.push_intent(zui::HostIntent::Login(submission));
            // The users arrive on the queue that later events use. The sign-in had one before it.
            wait(&mut host, "the sign-in and the users", |h| {
                let acct = h.app_state.active().filter(|a| !known.contains(&a.id));
                acct.is_some_and(|a| is_connected(a) && a.users.contains_key(&UserId(ids.yan)))
            })?;
            let account = active(&host)?.id.clone();
            Ok(Org {
                server,
                ids,
                account,
            })
        };
        let orgs = [org(FIRST)?, org(SECOND)?];
        Ok(Self {
            host,
            orgs,
            _data: data,
            _rt: rt,
        })
    }

    fn act(&mut self, action: UiAction) {
        self.host.view.push_action(action);
        self.host.poll_once();
    }

    fn search(&mut self, query: &str) {
        self.act(UiAction::SearchAllOrganizations(query.to_owned()));
    }

    fn search_while_the_servers_are_slow(&mut self, query: &str) {
        for org in &self.orgs {
            org.server
                .push_fault_for_message_search(Fault::Delay(UNTIL_THE_TEST_ENDS_IT));
        }
        self.search(query);
    }

    fn search_with_held_org(&mut self, org: usize, query: &str) -> TestResult {
        self.orgs[org]
            .server
            .push_fault_for_message_search(Fault::Delay(UNTIL_THE_TEST_ENDS_IT));
        self.search(query);
        self.wait_until_search_fault_consumed(org)
    }

    fn wait_until_search_fault_consumed(&mut self, org: usize) -> TestResult {
        let server = &self.orgs[org].server;
        wait(&mut self.host, "the held search", |_| {
            server.pending_faults() == 0
        })
    }

    fn release_both_servers(&mut self) -> TestResult {
        for org in 0..self.orgs.len() {
            self.wait_until_search_fault_consumed(org)?;
            self.orgs[org].server.end_running_delays();
        }
        Ok(())
    }

    fn wait(&mut self, what: &str, done: impl Fn(&AppHost) -> bool) -> TestResult {
        wait(&mut self.host, what, done)
    }

    /// Polls for `time`, for something that must not happen.
    fn poll_for(&mut self, time: Duration) {
        let end = Instant::now() + time;
        while Instant::now() < end {
            self.host.poll_once();
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Waits until the servers have come to `states`.
    fn wait_servers(&mut self, states: [ServerSearch; 2]) -> TestResult {
        let ids = self.orgs.each_ref().map(|o| o.account.clone());
        self.wait(&format!("the servers to be {states:?}"), |h| {
            let viewer = h.app_state.active();
            viewer.is_some_and(|a| ids.each_ref().map(|id| a.all_org_server(id)) == states)
        })
    }

    /// Searches for `query` and waits for the answer of both servers.
    fn search_online(&mut self, query: &str) -> TestResult {
        self.search(query);
        self.wait_servers([ServerSearch::Done; 2])
    }

    /// The results as (server, message ID), newest first.
    fn hits(&self) -> TestResult<Vec<(usize, u64)>> {
        let mut out = Vec::new();
        for hit in &active(&self.host)?.all_org_hits {
            let org = self.orgs.iter().position(|o| o.account == hit.account_id);
            out.push((org.ok_or("an unknown Account")?, hit.message.id.0));
        }
        Ok(out)
    }

    /// The results without their order, which between servers depends on the second they were posted.
    fn sorted_hits(&self) -> TestResult<Vec<(usize, u64)>> {
        let mut hits = self.hits()?;
        hits.sort_unstable();
        Ok(hits)
    }

    /// Cuts the connection to the server.
    fn cut(&mut self, org: usize) -> TestResult {
        self.orgs[org]
            .server
            .set_blackout(Some(Fault::DropConnection));
        let id = self.orgs[org].account.clone();
        self.wait("the lost connection", |h| {
            h.app_state.account(&id).is_some_and(|a| !is_connected(a))
        })
    }

    /// Waits until the starred message is in the model of its Organization, and so in its cache.
    fn wait_cached(&mut self, org: usize, message: u64) -> TestResult {
        let id = self.orgs[org].account.clone();
        self.wait("the message event", |h| {
            let acct = h.app_state.account(&id);
            acct.is_some_and(|a| a.starred_ids.contains(&MessageId(message)))
        })
    }
}

fn active(host: &AppHost) -> TestResult<&AccountState> {
    Ok(host.app_state.active().ok_or("no active Account")?)
}

fn is_connected(acct: &AccountState) -> bool {
    acct.connection == ConnectionState::Connected
}

fn wait(host: &mut AppHost, what: &str, done: impl Fn(&AppHost) -> bool) -> TestResult {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        host.poll_once();
        if done(host) {
            return Ok(());
        }
        if Instant::now() > deadline {
            return Err(format!("timed out waiting for {what}: {:?}", host.app_state).into());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn every_server_is_asked_for_its_own_channel_and_user() -> TestResult {
    let mut b = Bench::new(|server, ids| {
        post(server, ids.zoe, ids.planning, "roadmap", "walrus");
        // What the numbers of the other server would find.
        post(server, ids.yan, ids.lounge, "roadmap", "walrus");
        post(server, ids.yan, ids.planning, "roadmap", "walrus");
        post(server, ids.zoe, ids.lounge, "roadmap", "walrus");
    })?;
    b.search_while_the_servers_are_slow("channel:planning sender:\"zoe quill\" walrus");
    assert!(b.hits()?.is_empty(), "no cache has a message yet");
    assert!(active(&b.host)?.feed_loading);
    b.release_both_servers()?;
    b.wait_servers([ServerSearch::Done; 2])?;
    let hits = b.sorted_hits()?;
    assert_eq!(hits.iter().map(|h| h.0).collect::<Vec<_>>(), [0, 1]);
    // Both servers gave the message the same number, and both results are kept.
    assert_eq!(hits[0].1, hits[1].1);
    for hit in &active(&b.host)?.all_org_hits {
        let org = b.orgs.iter().find(|o| o.account == hit.account_id);
        let org = org.ok_or("an unknown Account")?;
        assert_eq!(hit.message.sender_id, UserId(org.ids.zoe));
        let expected = ConversationKey::channel_topic(ChannelId(org.ids.planning), "roadmap");
        assert_eq!(hit.message.conversation, expected);
    }
    let view = &b.host.view;
    assert!(!active(&b.host)?.feed_loading);
    assert_eq!(view.all_org_cached, CachedOrgs::None);
    assert!(!view.search_ignored_operators && view.all_org_skipped.is_empty());

    // An Organization without the Channel has no matches, and is not asked for all its messages.
    b.orgs[1].server.add_channel(77, "only-here", "", false);
    let other = b.orgs[1].account.clone();
    b.wait("the Channel", |h| {
        let acct = h.app_state.account(&other);
        acct.is_some_and(|a| a.channels.contains_key(&ChannelId(77)))
    })?;
    let id = post(&b.orgs[1].server, 11, 77, "t", "otter");
    b.search_online("channel:only-here")?;
    assert_eq!(b.hits()?, [(1, id)]);
    Ok(())
}

#[test]
fn server_results_join_the_cached_ones_without_repeating_them() -> TestResult {
    let mut b = Bench::new(|server, ids| {
        post(server, ids.zoe, ids.planning, "old", "walrus");
    })?;
    // The servers have these too, so each comes twice.
    let recent = [
        b.orgs[0].post("new", "walrus"),
        b.orgs[1].post("new", "walrus"),
    ];
    for (org, id) in recent.into_iter().enumerate() {
        b.wait_cached(org, id)?;
    }
    b.search_while_the_servers_are_slow("walrus");
    let cached = b.sorted_hits()?;
    assert_eq!(cached, [(0, recent[0]), (1, recent[1])], "shown at once");

    b.release_both_servers()?;
    b.wait_servers([ServerSearch::Done; 2])?;
    let hits = b.sorted_hits()?;
    assert_eq!(hits.len(), 4, "{hits:?}");
    assert!(hits.contains(&cached[0]) && hits.contains(&cached[1]));
    let times: Vec<_> = active(&b.host)?
        .all_org_hits
        .iter()
        .map(|h| (h.message.timestamp, h.message.id))
        .collect();
    assert!(times.is_sorted_by(|a, b| a >= b), "newest first: {times:?}");

    // The answers are in the caches now, for when the servers are gone.
    b.cut(0)?;
    b.cut(1)?;
    b.search("walrus topic:old");
    assert_eq!(b.hits()?.len(), 2);
    assert_eq!(b.host.view.all_org_cached, CachedOrgs::All);
    Ok(())
}

#[test]
fn an_offline_organization_shows_its_cached_messages_until_it_is_back() -> TestResult {
    let mut b = Bench::new(|server, ids| {
        post(server, ids.zoe, ids.planning, "old", "walrus");
    })?;
    let recent = b.orgs[1].post("new", "walrus");
    b.wait_cached(1, recent)?;
    b.cut(1)?;
    b.search("walrus");
    b.wait_servers([ServerSearch::Done, ServerSearch::Offline])?;
    let hits = b.sorted_hits()?;
    assert_eq!(hits.len(), 2, "{hits:?}");
    assert!(hits[0].0 == 0 && hits[1] == (1, recent));
    let named = |cached: &CachedOrgs| matches!(cached, CachedOrgs::Some(names) if names.len() == 1);
    assert!(named(&b.host.view.all_org_cached));

    // Back online, its server is asked without a new search.
    b.orgs[1].server.set_blackout(None);
    b.wait_servers([ServerSearch::Done; 2])?;
    assert_eq!(b.hits()?.len(), 3);
    assert_eq!(b.host.view.all_org_cached, CachedOrgs::None);

    // A server that refuses the search leaves the cached results too, and is not asked again by an
    // unrelated message.
    b.orgs[1]
        .server
        .push_fault_for_message_search(Fault::Status(400));
    b.search("walrus");
    b.wait_servers([ServerSearch::Done, ServerSearch::Failed])?;
    assert_eq!(b.hits()?.len(), 3, "the caches have the earlier answers");
    assert!(named(&b.host.view.all_org_cached));
    let other = b.orgs[1].post("new", "otter");
    b.wait_cached(1, other)?;
    b.wait_servers([ServerSearch::Done, ServerSearch::Failed])
}

#[test]
fn a_late_answer_to_an_earlier_search_is_dropped() -> TestResult {
    let mut b = Bench::new(|server, ids| {
        post(server, ids.zoe, ids.planning, "old", "walrus");
        post(server, ids.zoe, ids.planning, "old", "otter");
    })?;
    b.search_with_held_org(1, "walrus")?;
    b.wait_servers([ServerSearch::Done, ServerSearch::Waiting])?;
    b.search_online("otter")?;
    let otters = b.hits()?;
    assert_eq!(otters.len(), 2);
    b.orgs[1].server.end_running_delays();
    b.poll_for(Duration::from_millis(200));
    assert_eq!(b.hits()?, otters);

    // Another view.
    b.search_with_held_org(1, "walrus")?;
    b.wait_servers([ServerSearch::Done, ServerSearch::Waiting])?;
    b.act(UiAction::OpenView(ActiveView::Starred));
    b.orgs[1].server.end_running_delays();
    b.poll_for(Duration::from_millis(200));
    let acct = active(&b.host)?;
    assert_eq!(acct.active_view, Some(ActiveView::Starred));
    assert!(acct.all_org_hits.is_empty() && acct.feed_messages.is_empty());

    // An Organization that is gone.
    b.act(UiAction::SelectAccount(b.orgs[0].account.clone()));
    b.search_with_held_org(1, "walrus")?;
    b.wait_servers([ServerSearch::Done, ServerSearch::Waiting])?;
    b.act(UiAction::RemoveAccount(b.orgs[1].account.clone()));
    b.orgs[1].server.end_running_delays();
    b.poll_for(Duration::from_millis(200));
    assert_eq!(b.host.app_state.accounts.len(), 1);
    let acct = active(&b.host)?;
    assert!(acct.all_org_hits.is_empty(), "an ordinary search now");
    assert!(matches!(acct.active_view, Some(ActiveView::Search { .. })));
    Ok(())
}

#[test]
fn a_query_of_operators_alone_works_online_and_offline() -> TestResult {
    let mut b = Bench::new(|server, ids| {
        let link = "<p>see <a href=\"https://zune.test/x\">this</a></p>";
        let (zoe, planning) = (ids.zoe, ids.planning);
        server.post_as(zoe, "Zoe Quill", planning, "t", link, &["read", "starred"]);
        server.post_as(ids.yan, "Yan Birch", planning, "t", "<p>no</p>", &["read"]);
    })?;
    let queries = [
        ("is:starred", 2),
        ("has:link", 2),
        ("channel:planning -sender:\"zoe quill\"", 2),
        ("channel:planning", 4),
        ("channel:planning is:unread", 0),
    ];
    for (query, found) in queries {
        b.search_online(query)?;
        assert_eq!(b.hits()?.len(), found, "{query} online");
    }
    b.cut(0)?;
    b.cut(1)?;
    for (query, found) in queries {
        b.search(query);
        assert_eq!(b.hits()?.len(), found, "{query} offline");
        let view = &b.host.view;
        assert!(!view.search_ignored_operators && !view.search_needs_server);
        assert_eq!(view.all_org_cached, CachedOrgs::All);
    }
    Ok(())
}
