//! Searching the caches of every Organization at once, in an offline host with real SQLite FTS5
//! stores. The Organizations use the same message, user, and Channel IDs, as two servers do.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::io;
use std::sync::{Arc, Mutex};

use app::AppHost;
use rune::{Env, Runtime};
use tracing::level_filters::LevelFilter;
use zmodel::{
    ALL_ORGS_SEARCH_LIMIT, AccountId, ActiveView, ChannelId, ConversationKey, MessageId, UiAction,
    UserId,
};
use zplatform::MemorySecretStore;
use zplatform::logging::build_redacting_subscriber;
use zstore::{AccountIndex, AccountIndexEntry, AccountStore, StoredMessage, account_db_path};

const CHANNEL: ChannelId = ChannelId(5);
const QUERY: &str = "walrusword";

fn id(name: &str) -> AccountId {
    AccountId(format!("acct-{name}"))
}

fn topic(name: &str) -> ConversationKey {
    ConversationKey::channel_topic(CHANNEL, name)
}

fn row(message_id: u64, timestamp: i64, topic_name: &str, text: &str) -> StoredMessage {
    StoredMessage {
        id: MessageId(message_id),
        conversation: topic(topic_name),
        sender_id: UserId(11),
        sender_name: "Mock Friend".to_owned(),
        timestamp,
        content_html: format!("<p>{text}</p>"),
        plain_text: text.to_owned(),
        flags: vec!["read".to_owned()],
        last_edit_timestamp: None,
        reactions: Vec::new(),
        submessages: Vec::new(),
    }
}

/// A host that is never online, with one Account per entry, the first one active and showing the
/// Topic "home".
struct Orgs {
    data: tempfile::TempDir,
    host: AppHost,
}

fn orgs(of: &[(&str, Vec<StoredMessage>)]) -> Orgs {
    let data = tempfile::tempdir().expect("tempdir");
    let mut index = AccountIndex::load(data.path()).expect("index");
    for (name, rows) in of {
        index
            .upsert(AccountIndexEntry {
                account_id: id(name),
                realm_url: format!("https://{name}.zune.test/"),
                display_name: format!("Org {name}"),
                user_id: UserId(10),
                realm_icon_url: None,
            })
            .expect("entry");
        let path = account_db_path(data.path(), &id(name)).expect("path");
        let mut store = AccountStore::open(path).expect("db");
        store.upsert_messages(rows).expect("rows");
        let open = serde_json::to_string(&topic("home")).expect("json");
        store
            .set_sync_value("active_conversation", &open)
            .expect("open Topic");
    }
    index.save().expect("saved");
    let host = AppHost::new_offline(
        data.path().to_path_buf(),
        Arc::new(MemorySecretStore::new()),
    );
    let mut orgs = Orgs { data, host };
    act(&mut orgs.host, UiAction::SelectAccount(id(of[0].0)));
    orgs
}

fn act(host: &mut AppHost, action: UiAction) {
    host.view.pending_actions.push(action);
    host.poll_once();
}

fn search(host: &mut AppHost) {
    act(host, UiAction::SearchAllOrganizations(QUERY.to_owned()));
}

/// The Account and message ID of every result in the model, newest first.
fn hits(host: &AppHost) -> Vec<(String, u64)> {
    let acct = host.app_state.active().expect("an active Account");
    acct.all_org_hits
        .iter()
        .map(|h| {
            let account = h.account_id.as_str().trim_start_matches("acct-");
            (account.to_owned(), h.message.id.0)
        })
        .collect()
}

fn owned(expected: &[(&str, u64)]) -> Vec<(String, u64)> {
    let pairs = expected.iter();
    pairs.map(|(a, id)| ((*a).to_owned(), *id)).collect()
}

/// Two Organizations whose matches alternate in time.
fn two_orgs() -> Orgs {
    let hit = |text: &str| format!("{text} {QUERY}");
    orgs(&[
        (
            "alpha",
            vec![
                row(1, 100, "home", &hit("one")),
                row(2, 150, "home", "no match"),
                row(3, 300, "home", &hit("three")),
            ],
        ),
        (
            "bravo",
            vec![
                row(1, 200, "home", "no match"),
                row(2, 250, "plans", &hit("two")),
                row(3, 400, "plans", &hit("four")),
            ],
        ),
    ])
}

#[test]
fn matches_of_every_organization_come_merged_by_time() {
    let mut o = two_orgs();
    search(&mut o.host);
    let newest_first = [("bravo", 3), ("alpha", 3), ("bravo", 2), ("alpha", 1)];
    assert_eq!(hits(&o.host), owned(&newest_first));

    // On screen the newest is at the bottom, and every row names its Organization, by its host
    // until the server has sent a name.
    let rows = &o.host.view.conversation.messages;
    let shown: Vec<_> = rows
        .iter()
        .map(|m| (m.timestamp, m.conversation_label.split(" · ").next()))
        .collect();
    assert_eq!(
        shown,
        [
            (100, Some("alpha.zune.test")),
            (250, Some("bravo.zune.test")),
            (300, Some("alpha.zune.test")),
            (400, Some("bravo.zune.test")),
        ]
    );
    let acct = o.host.app_state.active().expect("active");
    assert!(acct.feed_messages.is_empty());

    // A search of the active Organization finds its own messages only.
    act(&mut o.host, UiAction::Search(QUERY.to_owned()));
    let acct = o.host.app_state.active().expect("active");
    let found: Vec<_> = acct.feed_messages.iter().map(|m| m.id.0).collect();
    assert_eq!(found, [1, 3]);
    assert!(acct.all_org_hits.is_empty());
    let rows = &o.host.view.conversation.messages;
    assert!(rows.len() == 2 && rows.iter().all(|m| m.origin.is_none()));
}

#[test]
fn operators_filter_the_caches_with_and_without_words() {
    let mut o = two_orgs();
    for (query, expected) in [
        ("topic:plans", vec![("bravo", 3), ("bravo", 2)]),
        ("-topic:plans walrusword", vec![("alpha", 3), ("alpha", 1)]),
        ("-walrusword", vec![("bravo", 1), ("alpha", 2)]),
        ("is:unread", vec![]),
        ("from:\"mock friend\" four", vec![("bravo", 3)]),
        // Only a server knows addresses, so the filter is ignored.
        ("four sender:x@zune.test", vec![("bravo", 3)]),
        ("sender:x@zune.test", vec![]),
    ] {
        let all = UiAction::SearchAllOrganizations(query.to_owned());
        act(&mut o.host, all);
        assert_eq!(hits(&o.host), owned(&expected), "{query}");
        let view = &o.host.view;
        assert_eq!(
            view.search_ignored_operators,
            query.contains('@'),
            "{query}"
        );
        assert_eq!(view.search_needs_server, query.starts_with("sender:x@"));

        act(&mut o.host, UiAction::Search(query.to_owned()));
        let active = o.host.app_state.active();
        let found = active.map(|a| a.feed_messages.iter().rev().map(|m| m.id.0).collect());
        let own = expected.iter().filter(|(account, _)| *account == "alpha");
        let own: Vec<_> = own.map(|(_, id)| *id).collect();
        assert_eq!(found, Some(own), "{query}");
    }
}

#[test]
fn equal_times_are_ordered_by_message_then_account() {
    let same = |ids: &[u64]| {
        ids.iter()
            .map(|id| row(*id, 500, "home", QUERY))
            .collect::<Vec<_>>()
    };
    let mut o = orgs(&[
        ("alpha", same(&[7, 8])),
        ("charlie", same(&[8])),
        ("bravo", same(&[8, 9])),
    ]);
    search(&mut o.host);
    let expected = [
        ("bravo", 9),
        ("charlie", 8),
        ("bravo", 8),
        ("alpha", 8),
        ("alpha", 7),
    ];
    assert_eq!(hits(&o.host), owned(&expected));
}

#[test]
fn only_the_newest_matches_of_them_all_are_kept() {
    let n = ALL_ORGS_SEARCH_LIMIT as u64;
    let every_other = |offset: i64| {
        (1..=n)
            .map(|i| row(i, 2 * i as i64 + offset, "home", QUERY))
            .collect::<Vec<_>>()
    };
    let mut o = orgs(&[("alpha", every_other(0)), ("bravo", every_other(1))]);
    search(&mut o.host);
    let found = hits(&o.host);
    assert_eq!(found.len(), ALL_ORGS_SEARCH_LIMIT);
    assert_eq!(found[..2], owned(&[("bravo", n), ("alpha", n)]));
    // Half from each, down to the middle of both.
    assert_eq!(found[found.len() - 1], ("alpha".to_owned(), n / 2 + 1));
}

#[test]
fn clicking_a_result_of_another_organization_opens_it_there() {
    let o = two_orgs();
    let _data = o.data;
    let mut ui = Runtime::new(o.host, app::view, (1100.0, 760.0), Env::new(true, 1.0));
    ui.update(|host, _tx| search(host));
    for _ in 0..12 {
        ui.settle_all();
        ui.frame(1.0 / 60.0);
    }
    assert_eq!(ui.state.app_state.active_account, Some(id("alpha")));
    ui.click("m3@acct-bravo/conversation-badge/open");
    ui.update(|host, _tx| {
        host.poll_once();
    });
    let host = &ui.state;
    assert_eq!(host.app_state.active_account, Some(id("bravo")));
    assert_eq!(host.view.conversation.key, Some(topic("plans")));
    let shown: Vec<_> = host.view.conversation.messages.iter().collect();
    assert_eq!(shown.iter().map(|m| m.id.0).collect::<Vec<_>>(), [2, 3]);
    // The Organization left behind keeps its search.
    let alpha = host.app_state.account(&id("alpha")).expect("alpha");
    let query = QUERY.to_owned();
    let view = Some(ActiveView::AllOrganizationsSearch { query });
    assert_eq!(alpha.active_view, view);
    assert_eq!(alpha.all_org_hits.len(), 4);
}

#[test]
fn removing_an_organization_removes_its_results() {
    let mut o = two_orgs();
    search(&mut o.host);
    act(&mut o.host, UiAction::RemoveAccount(id("bravo")));
    // One Organization is left, so this is an ordinary search of its cache now.
    assert!(hits(&o.host).is_empty());
    let rows = &o.host.view.conversation.messages;
    assert_eq!(rows.iter().map(|m| m.id.0).collect::<Vec<_>>(), [1, 3]);
    assert!(rows.iter().all(|m| m.origin.is_none()));
    assert_eq!(
        o.host.view.active_view,
        Some(ActiveView::Search {
            query: QUERY.to_owned()
        })
    );

    // With two left, the search goes on without the removed one.
    let hit = |i: u64| vec![row(i, i as i64, "home", QUERY)];
    let mut o = orgs(&[("alpha", hit(1)), ("bravo", hit(2)), ("charlie", hit(3))]);
    search(&mut o.host);
    act(&mut o.host, UiAction::RemoveAccount(id("bravo")));
    assert_eq!(hits(&o.host), owned(&[("charlie", 3), ("alpha", 1)]));
    assert_eq!(o.host.view.conversation.messages.len(), 2);
    search(&mut o.host);
    assert_eq!(hits(&o.host), owned(&[("charlie", 3), ("alpha", 1)]));
}

#[test]
fn an_organization_whose_cache_is_damaged_is_named() {
    let hit = |i: u64| vec![row(i, i as i64, "home", QUERY)];
    let Orgs { data, host } = orgs(&[("alpha", hit(1)), ("bravo", hit(2)), ("charlie", hit(3))]);
    drop(host);
    let path = account_db_path(data.path(), &id("bravo")).expect("path");
    for suffix in ["-wal", "-shm"] {
        let mut side = path.clone().into_os_string();
        side.push(suffix);
        let _ = std::fs::remove_file(side);
    }
    std::fs::write(&path, "not a database ".repeat(500)).expect("damaged");

    let secrets = Arc::new(MemorySecretStore::new());
    let mut host = AppHost::new_offline(data.path().to_path_buf(), secrets);
    search(&mut host);
    assert_eq!(hits(&host), owned(&[("charlie", 3), ("alpha", 1)]));
    let acct = host.app_state.active().expect("alpha");
    assert_eq!(acct.all_org_skipped, [id("bravo")]);
    assert_eq!(host.view.all_org_skipped, ["Org bravo"]);

    // It is named until it is gone, or the search is.
    act(&mut host, UiAction::RemoveAccount(id("bravo")));
    assert_eq!(host.view.all_org_skipped, [""; 0]);
    assert_eq!(hits(&host), owned(&[("charlie", 3), ("alpha", 1)]));
}

#[test]
fn a_result_of_an_organization_removed_in_the_same_turn_opens_nothing() {
    let mut o = two_orgs();
    search(&mut o.host);
    o.host.view.pending_actions = vec![
        UiAction::RemoveAccount(id("bravo")),
        UiAction::OpenCrossOrgConversation {
            account: id("bravo"),
            conversation: topic("plans"),
        },
    ];
    o.host.poll_once();
    assert_eq!(o.host.app_state.active_account, Some(id("alpha")));
    let alpha = o.host.app_state.active().expect("alpha");
    assert!(matches!(alpha.active_view, Some(ActiveView::Search { .. })));
}

#[derive(Clone, Default)]
struct SharedBuf(Arc<Mutex<Vec<u8>>>);

impl io::Write for SharedBuf {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().expect("lock").extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn neither_the_query_nor_a_result_reaches_the_log() {
    let buf = SharedBuf::default();
    let writer = buf.clone();
    let subscriber = build_redacting_subscriber(move || writer.clone(), LevelFilter::TRACE);
    tracing::subscriber::with_default(subscriber, || {
        let mut o = two_orgs();
        search(&mut o.host);
        assert_eq!(hits(&o.host).len(), 4);
        // A query FTS5 cannot parse must not come back in an error.
        for query in ["walrusword \"", "walrusword* AND (", "NOT walrusword"] {
            act(
                &mut o.host,
                UiAction::SearchAllOrganizations(query.to_owned()),
            );
        }
        act(
            &mut o.host,
            UiAction::OpenCrossOrgConversation {
                account: id("bravo"),
                conversation: topic("plans"),
            },
        );
        act(&mut o.host, UiAction::RemoveAccount(id("bravo")));
        tracing::info!(target: "piluz", state = ?o.host.app_state, view = ?o.host.view, "state");
    });
    let out = String::from_utf8_lossy(&buf.0.lock().expect("lock")).into_owned();
    assert!(out.contains("query_len"), "{out}");
    for text in [QUERY, "walrus", "three", "four"] {
        assert!(!out.contains(text), "{text:?} in:\n{out}");
    }
}
