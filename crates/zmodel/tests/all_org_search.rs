//! A search of every Organization: what it asks the caches and the servers for, whose view shows the
//! results, and what happens to them when a message changes or an Account goes away. The Accounts
//! use the same message, user, and Channel IDs, as two servers do.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use serde_json::{Value, json};
use zapi::{GetMessagesQuery, MessageDto, NarrowTerm, ZulipEventEnvelope};
use zmodel::{
    ALL_ORGS_SEARCH_LIMIT, ALL_ORGS_SERVER_LIMIT, AccountId, AccountRequest, AccountResponse,
    AccountState, ActiveView, AllOrgSearch, AppState, ChannelId, ChannelSummary, ConnectionState,
    ConversationKey, CrossOrgHit, Effect, MessageId, MessageView, ModelInput, ServerSearch,
    UiAction, UserId, UserSummary, reduce,
};

const QUERY: &str = "release";

fn id(name: &str) -> AccountId {
    AccountId(name.to_owned())
}

/// Connected Accounts, the first one active.
fn accounts(names: &[&str]) -> AppState {
    let accounts: Vec<_> = names
        .iter()
        .map(|name| {
            let mut acct = AccountState::new(id(name), format!("https://{name}.zune.test/"));
            acct.realm_name = format!("Org {name}");
            acct.user_id = Some(UserId(1));
            acct.connection = ConnectionState::Connected;
            acct
        })
        .collect();
    AppState {
        active_account: accounts.first().map(|a| a.id.clone()),
        accounts,
        now_ms: 0,
        unix_secs: 0,
    }
}

fn topic() -> ConversationKey {
    ConversationKey::channel_topic(ChannelId(9), "ship it")
}

fn dto(message_id: u64, text: &str) -> MessageDto {
    serde_json::from_value(json!({
        "id": message_id, "sender_id": 2, "sender_full_name": "Two", "type": "stream",
        "stream_id": 9, "subject": "ship it", "display_recipient": "general",
        "content": format!("<p>{text}</p>"), "timestamp": message_id
    }))
    .expect("message")
}

fn message(message_id: u64, text: &str) -> MessageView {
    MessageView::from_dto(&dto(message_id, text), "https://zune.test/").expect("view")
}

fn hit(account: &str, message_id: u64) -> CrossOrgHit {
    CrossOrgHit {
        account_id: id(account),
        message: message(message_id, &format!("release of {account}")),
    }
}

fn ui(state: &mut AppState, action: UiAction) -> Vec<Effect> {
    reduce(state, ModelInput::Ui(action))
}

fn search(state: &mut AppState, query: &str) -> Vec<Effect> {
    ui(state, UiAction::SearchAllOrganizations(query.to_owned()))
}

/// The last search in the view of `account`, taken to have been for `query`.
fn ticket(state: &AppState, account: &str, query: &str) -> AllOrgSearch {
    AllOrgSearch {
        viewer: id(account),
        query: query.to_owned(),
        generation: acct(state, account).all_org_generation,
    }
}

/// What the caches found.
fn loaded(state: &mut AppState, account: &str, query: &str, hits: Vec<CrossOrgHit>) {
    let search = ticket(state, account, query);
    let input = ModelInput::AllOrganizationsSearchLoaded {
        search,
        reread: Vec::new(),
        hits,
        skipped_accounts: Vec::new(),
    };
    let fx = reduce(state, input);
    assert!(fx.is_empty(), "{fx:?}");
}

/// `names` with a search of all of them on screen, showing message 7 of each.
fn searched(names: &[&str]) -> AppState {
    let mut state = accounts(names);
    search(&mut state, QUERY);
    loaded(
        &mut state,
        names[0],
        QUERY,
        names.iter().map(|n| hit(n, 7)).collect(),
    );
    state
}

fn all_orgs(query: &str) -> ActiveView {
    ActiveView::AllOrganizationsSearch {
        query: query.to_owned(),
    }
}

fn acct<'a>(state: &'a AppState, name: &str) -> &'a AccountState {
    state.account(&id(name)).expect("account")
}

/// The Accounts of the results in the view of `name`.
fn hits_of<'a>(state: &'a AppState, name: &str) -> Vec<&'a str> {
    let hits = &acct(state, name).all_org_hits;
    hits.iter().map(|h| h.account_id.as_str()).collect()
}

fn event(state: &mut AppState, account: &str, event: Value) -> Vec<Effect> {
    let envelope: ZulipEventEnvelope = serde_json::from_value(event).expect("event");
    reduce(state, ModelInput::Server(id(account), envelope))
}

/// The Account whose all-Organizations search `effect` runs on the caches.
fn searcher(effect: &Effect) -> Option<&str> {
    match effect {
        Effect::SearchAllOrganizations { search, .. } => Some(search.viewer.as_str()),
        _ => None,
    }
}

/// The Accounts whose all-Organizations searches `fx` run on the caches.
fn runs(fx: &[Effect]) -> Vec<&str> {
    fx.iter().filter_map(searcher).collect()
}

/// The Accounts whose servers `fx` ask for an all-Organizations search.
fn asked(fx: &[Effect]) -> Vec<&str> {
    let accounts = fx.iter().filter_map(|e| match e {
        Effect::Request {
            account,
            request: AccountRequest::FetchAllOrgSearch { .. },
        } => Some(account.as_str()),
        _ => None,
    });
    accounts.collect()
}

#[test]
fn it_reads_the_caches_whether_or_not_the_account_is_connected() {
    for connection in [ConnectionState::Connected, ConnectionState::Offline] {
        let mut state = accounts(&["a", "b"]);
        state.accounts[0].connection = connection;
        assert_eq!(runs(&search(&mut state, QUERY)), ["a"]);
        assert_eq!(acct(&state, "a").active_view, Some(all_orgs(QUERY)));
        assert!(acct(&state, "a").feed_loading);
        assert_eq!(acct(&state, "b").active_view, None);
    }
}

#[test]
fn results_stay_apart_from_the_messages_of_the_account() {
    let state = searched(&["a", "b"]);
    let a = acct(&state, "a");
    assert_eq!(hits_of(&state, "a"), ["b", "a"]);
    assert!(a.feed_messages.is_empty() && a.messages.is_empty());
    assert!(hits_of(&state, "b").is_empty());
}

#[test]
fn an_ordinary_search_never_takes_results_of_other_accounts() {
    let mut state = accounts(&["a", "b"]);
    ui(&mut state, UiAction::Search(QUERY.to_owned()));
    loaded(&mut state, "a", QUERY, vec![hit("b", 7)]);
    assert!(hits_of(&state, "a").is_empty());
    assert!(acct(&state, "a").feed_loading, "its own page is still due");

    // Narrowing a shown search to one Organization takes the others' results off the screen.
    let mut state = searched(&["a", "b"]);
    ui(&mut state, UiAction::Search(QUERY.to_owned()));
    assert!(hits_of(&state, "a").is_empty());
}

#[test]
fn late_and_unknown_results_are_dropped() {
    let mut state = accounts(&["a", "b"]);
    search(&mut state, "first");
    search(&mut state, "second");
    loaded(&mut state, "a", "first", vec![hit("b", 7)]);
    assert!(hits_of(&state, "a").is_empty());
    assert!(acct(&state, "a").feed_loading);
    loaded(&mut state, "a", "second", vec![hit("gone", 8), hit("b", 7)]);
    assert_eq!(hits_of(&state, "a"), ["b"]);
}

#[test]
fn operators_alone_are_searched_for_and_a_blank_query_opens_the_feed() {
    let mut state = accounts(&["a", "b"]);
    let fx = search(&mut state, "is:starred");
    assert_eq!((runs(&fx), asked(&fx)), (vec!["a"], vec!["a", "b"]));
    // An operator without a value asks for nothing. The server would send its newest messages.
    let fx = search(&mut state, "channel:");
    assert_eq!((runs(&fx), asked(&fx)), (vec!["a"], vec![]));
    loaded(&mut state, "a", "channel:", Vec::new());
    assert!(!acct(&state, "a").feed_loading);

    search(&mut state, "  ");
    let view = &acct(&state, "a").active_view;
    assert_eq!(view, &Some(ActiveView::CombinedFeed));
}

#[test]
fn with_one_account_it_is_an_ordinary_search() {
    for action in [
        UiAction::SearchAllOrganizations(QUERY.to_owned()),
        UiAction::OpenView(all_orgs(QUERY)),
    ] {
        let mut state = accounts(&["a"]);
        let fx = ui(&mut state, action);
        assert!(
            matches!(
                &fx[..],
                [Effect::Request {
                    request: AccountRequest::FetchFeed { .. },
                    ..
                }]
            ),
            "{fx:?}"
        );
        let query = QUERY.to_owned();
        let view = &acct(&state, "a").active_view;
        assert_eq!(view, &Some(ActiveView::Search { query }));
    }
}

#[test]
fn clearing_the_search_leaves_it() {
    let mut state = searched(&["a", "b"]);
    ui(&mut state, UiAction::ClearSearch);
    assert_eq!(acct(&state, "a").active_view, Some(ActiveView::Unread));
    assert!(hits_of(&state, "a").is_empty());
}

#[test]
fn opening_a_result_switches_to_its_organization_and_conversation() {
    let mut state = searched(&["a", "b"]);
    let open = |account: &str| UiAction::OpenCrossOrgConversation {
        account: id(account),
        conversation: topic(),
    };
    let before = state.clone();
    assert!(ui(&mut state, open("gone")).is_empty());
    assert_eq!(state, before, "an unknown Account changes nothing");

    let fx = ui(&mut state, open("b"));
    assert_eq!(state.active_account, Some(id("b")));
    let view = Some(ActiveView::Conversation(topic()));
    assert_eq!(acct(&state, "b").active_view, view);
    assert!(
        fx.iter().any(|e| matches!(
            e,
            Effect::Request {
                account,
                request: AccountRequest::FetchHistory { .. }
            } if account == &id("b")
        )),
        "{fx:?}"
    );
    // The search waits where it was left.
    assert_eq!(acct(&state, "a").active_view, Some(all_orgs(QUERY)));
    assert_eq!(hits_of(&state, "a"), ["b", "a"]);
}

#[test]
fn removing_an_account_drops_its_results_at_once() {
    let mut state = searched(&["a", "b", "c"]);
    let remove = |name: &str| UiAction::RemoveAccount(id(name));
    ui(&mut state, remove("b"));
    assert_eq!(hits_of(&state, "a"), ["c", "a"]);
    assert_eq!(acct(&state, "a").active_view, Some(all_orgs(QUERY)));

    // One Organization is left, so there is nothing to search across.
    let fx = ui(&mut state, remove("c"));
    assert!(
        matches!(
            &fx[..],
            [
                Effect::Request {
                    request: AccountRequest::FetchFeed { .. },
                    ..
                },
                ..
            ]
        ),
        "{fx:?}"
    );
    let query = QUERY.to_owned();
    let view = &acct(&state, "a").active_view;
    assert_eq!(view, &Some(ActiveView::Search { query }));
    assert!(hits_of(&state, "a").is_empty());
}

#[test]
fn a_change_to_a_shown_message_runs_the_search_again() {
    let update = |m: u64| {
        json!({"id": 1, "type": "update_message", "message_id": m, "message_ids": [m],
        "rendering_only": false, "stream_id": 9, "rendered_content": "<p>edited</p>",
        "edit_timestamp": 5})
    };
    let delete = |m: u64| {
        json!({"id": 2, "type": "delete_message", "message_ids": [m],
        "message_type": "stream", "stream_id": 9, "topic": "ship it"})
    };
    let react = |m: u64| {
        json!({"id": 3, "type": "reaction", "op": "add", "message_id": m, "user_id": 2,
        "emoji_name": "tada", "emoji_code": "1f389", "reaction_type": "unicode_emoji"})
    };
    for account in ["a", "b"] {
        for (name, shown, other) in [
            ("update", update(7), update(8)),
            ("delete", delete(7), delete(8)),
            ("reaction", react(7), react(8)),
        ] {
            let mut state = searched(&["a", "b"]);
            let fx = event(&mut state, account, shown);
            // Last, so the search reads the cache after the change reached it.
            assert_eq!(
                fx.last().and_then(searcher),
                Some("a"),
                "{account} {name}: {fx:?}"
            );
            let fx = event(&mut state, account, other);
            assert!(!runs(&fx).contains(&"a"), "{account} {name}: {fx:?}");
        }
    }
    // Message 7 of an Account without a result on screen is another message.
    let mut state = searched(&["a", "b"]);
    loaded(&mut state, "a", QUERY, vec![hit("a", 7)]);
    assert!(!runs(&event(&mut state, "b", delete(7))).contains(&"a"));
}

fn reaction(message_id: u64) -> Value {
    json!({"id": 3, "type": "reaction", "op": "add", "message_id": message_id, "user_id": 2,
    "emoji_name": "tada", "emoji_code": "1f389", "reaction_type": "unicode_emoji"})
}

fn select(state: &mut AppState, name: &str) -> Vec<Effect> {
    ui(state, UiAction::SelectAccount(id(name)))
}

/// "a", "b", and "c", each with a search on screen that shows message 7 of all three. "a" is
/// active.
fn all_searching() -> AppState {
    let names = ["a", "b", "c"];
    let mut state = accounts(&names);
    for name in ["b", "c", "a"] {
        select(&mut state, name);
        search(&mut state, QUERY);
        let hits = names.iter().map(|n| hit(n, 7)).collect();
        loaded(&mut state, name, QUERY, hits);
    }
    state
}

fn stale(state: &AppState) -> Vec<&str> {
    let accounts = state.accounts.iter();
    accounts
        .filter(|a| a.all_org_search_stale)
        .map(|a| a.id.as_str())
        .collect()
}

#[test]
fn a_search_off_the_screen_runs_again_only_when_its_account_is_selected() {
    let mut state = all_searching();
    for _ in 0..3 {
        let fx = event(&mut state, "c", reaction(7));
        assert_eq!((runs(&fx), asked(&fx)), (vec!["a"], vec![]));
    }
    assert_eq!(stale(&state), ["b", "c"]);

    let fx = select(&mut state, "b");
    assert_eq!((runs(&fx), asked(&fx)), (vec!["b"], vec![]));
    assert_eq!(stale(&state), ["c"]);
    // Once is enough, and an untouched search does not run at all.
    assert_eq!(select(&mut state, "a"), []);
    assert_eq!(select(&mut state, "b"), []);
    // A change to a message it does not show leaves it alone.
    event(&mut state, "a", reaction(8));
    assert_eq!(select(&mut state, "a"), []);
}

#[test]
fn leaving_or_repeating_a_search_settles_it() {
    let react = |state: &mut AppState| {
        event(state, "c", reaction(7));
        assert_eq!(stale(state), ["b", "c"]);
    };
    let mut state = all_searching();
    react(&mut state);
    // Opening a Conversation there leaves the search.
    let open = UiAction::OpenCrossOrgConversation {
        account: id("c"),
        conversation: topic(),
    };
    let fx = ui(&mut state, open);
    assert_eq!(runs(&fx), [""; 0], "{fx:?}");
    assert_eq!(stale(&state), ["b"]);
    let fx = select(&mut state, "b");
    assert_eq!((runs(&fx), asked(&fx)), (vec!["b"], vec![]));
    let fx = search(&mut state, QUERY);
    assert_eq!((runs(&fx), asked(&fx)), (vec!["b"], vec!["a", "b", "c"]));
    assert_eq!(stale(&state), [""; 0]);
}

#[test]
fn a_new_queue_asks_its_server_again_for_every_search() {
    let mut state = all_searching();
    let register = serde_json::from_value(json!({
        "queue_id": "q", "last_event_id": 1, "zulip_feature_level": 300
    }))
    .expect("register");
    let reset = ModelInput::QueueReset(zmodel::QueueReset {
        account: id("b"),
        register: Box::new(register),
        planned_replacement: false,
    });
    let fx = reduce(&mut state, reset);
    assert_eq!((runs(&fx), asked(&fx)), (vec!["a"], vec!["b"]));
    assert_eq!(stale(&state), ["b", "c"]);
    let fx = select(&mut state, "b");
    assert_eq!((runs(&fx), asked(&fx)), (vec!["b"], vec!["b"]));
}

#[test]
fn removing_the_active_account_runs_the_search_that_takes_its_place() {
    let remove = |state: &mut AppState, name: &str| {
        let fx = ui(state, UiAction::RemoveAccount(id(name)));
        runs(&fx).into_iter().map(str::to_owned).collect::<Vec<_>>()
    };
    // Its own results are among those on the next Account's screen.
    let mut state = all_searching();
    assert_eq!(remove(&mut state, "a"), ["b"]);
    assert_eq!(state.active_account, Some(id("b")));
    assert_eq!(hits_of(&state, "b"), ["c", "b"]);
    assert_eq!(stale(&state), ["c"]);

    // So is a change from before.
    let mut state = all_searching();
    for name in ["b", "c"] {
        loaded(&mut state, name, QUERY, vec![hit("b", 7), hit("c", 7)]);
    }
    event(&mut state, "c", reaction(7));
    assert_eq!(remove(&mut state, "a"), ["b"]);

    // Neither changed: nothing to run.
    let mut state = all_searching();
    for name in ["b", "c"] {
        loaded(&mut state, name, QUERY, vec![hit("b", 7), hit("c", 7)]);
    }
    assert_eq!(remove(&mut state, "a"), [""; 0]);

    // Removing an Account that is off the screen leaves the other searches for later.
    let mut state = all_searching();
    assert_eq!(remove(&mut state, "c"), [""; 0]);
    assert_eq!(stale(&state), ["b"]);
    assert_eq!(runs(&select(&mut state, "b")), ["b"]);
}

fn page(account: &str, before: Option<u64>, ids: &[u64], found_oldest: bool) -> ModelInput {
    ModelInput::Response {
        account: id(account),
        response: AccountResponse::HistoryLoaded {
            conversation: topic(),
            messages: ids.iter().map(|i| dto(*i, "from the server")).collect(),
            before_id: before.map(MessageId),
            found_oldest,
            found_newest: before.is_none(),
        },
    }
}

/// `names` searching with "a" active, and "b" with the Topic of its result open.
fn searched_with_b_open(names: &[&str]) -> AppState {
    let mut state = searched(names);
    let open = UiAction::OpenCrossOrgConversation {
        account: id("b"),
        conversation: topic(),
    };
    ui(&mut state, open);
    select(&mut state, "a");
    state
}

#[test]
fn a_page_that_corrects_the_cache_runs_the_search_again() {
    // Deleted while "b" was disconnected, message 7 is not on the newest page.
    let mut state = searched_with_b_open(&["a", "b"]);
    let fx = reduce(&mut state, page("b", None, &[8], true));
    assert!(
        fx.iter()
            .any(|e| matches!(e, Effect::ReconcileCachedMessages { .. }))
    );
    assert_eq!(fx.last().and_then(searcher), Some("a"), "{fx:?}");

    // The same page of an Account whose result is not on screen.
    let mut state = searched_with_b_open(&["a", "b"]);
    loaded(&mut state, "a", QUERY, vec![hit("a", 7)]);
    let fx = reduce(&mut state, page("b", None, &[8], true));
    assert!(!runs(&fx).contains(&"a"), "{fx:?}");

    // Another Conversation's page says nothing about the result.
    let mut state = searched_with_b_open(&["a", "b"]);
    for hit in &mut state.accounts[0].all_org_hits {
        hit.message.conversation = ConversationKey::channel_topic(ChannelId(9), "other");
    }
    let fx = reduce(&mut state, page("b", None, &[8], true));
    assert!(!runs(&fx).contains(&"a"), "{fx:?}");
}

#[test]
fn an_older_page_runs_the_search_again_for_results_in_its_range() {
    // Message 7 is on screen. A page covers its own messages up to its anchor.
    for (before, ids, found_oldest, covered) in [
        (10, &[5, 9][..], false, true),
        (10, &[7, 9], false, true),
        (10, &[8, 9], false, false),
        (10, &[8, 9], true, true),
        (7, &[5, 6], false, false),
        (8, &[], true, true),
    ] {
        let what = format!("before {before}, {ids:?}, oldest {found_oldest}");
        let mut state = searched_with_b_open(&["a", "b"]);
        let fx = reduce(&mut state, page("b", Some(before), ids, found_oldest));
        assert!(
            fx.iter()
                .any(|e| matches!(e, Effect::ReconcileConversationRange { .. })),
            "{what}: {fx:?}"
        );
        assert_eq!(
            fx.last().and_then(searcher) == Some("a"),
            covered,
            "{what}: {fx:?}"
        );

        // Off the screen the search waits.
        let mut state = searched_with_b_open(&["a", "b"]);
        select(&mut state, "b");
        let fx = reduce(&mut state, page("b", Some(before), ids, found_oldest));
        assert!(!runs(&fx).contains(&"a"), "{what}: {fx:?}");
        assert_eq!(!stale(&state).is_empty(), covered, "{what}");
    }
}

#[test]
fn a_new_name_reaches_the_results_of_that_account_only() {
    let mut state = searched(&["a", "b", "c"]);
    for acct in &mut state.accounts {
        let user = UserSummary {
            id: UserId(2),
            full_name: "Two".to_owned(),
            is_bot: false,
            is_active: true,
            avatar_url: None,
        };
        acct.users.insert(UserId(2), user);
    }
    select(&mut state, "c");
    let rename = json!({"id": 4, "type": "realm_user", "op": "update",
        "person": {"user_id": 2, "full_name": "Second"}});
    event(&mut state, "b", rename);
    let names = |state: &AppState| -> Vec<String> {
        let hits = &acct(state, "a").all_org_hits;
        hits.iter().map(|h| h.message.sender_name.clone()).collect()
    };
    assert_eq!(names(&state), ["Two", "Second", "Two"]);
    // Another user, and a change that is not a name.
    for person in [
        json!({"user_id": 3, "full_name": "Third"}),
        json!({"user_id": 2, "is_active": false}),
    ] {
        let update = json!({"id": 5, "type": "realm_user", "op": "update", "person": person});
        event(&mut state, "b", update);
        assert_eq!(names(&state), ["Two", "Second", "Two"]);
    }
}

#[test]
fn accounts_that_were_skipped_are_kept_with_the_results() {
    let skip = |state: &mut AppState, query: &str| {
        let input = ModelInput::AllOrganizationsSearchLoaded {
            search: ticket(state, "a", query),
            reread: Vec::new(),
            hits: vec![hit("a", 7)],
            skipped_accounts: vec![id("b"), id("gone"), id("c")],
        };
        assert!(reduce(state, input).is_empty());
    };
    let skipped = |state: &AppState| -> Vec<String> {
        let ids = &acct(state, "a").all_org_skipped;
        ids.iter().map(|id| id.as_str().to_owned()).collect()
    };
    let mut state = searched(&["a", "b", "c"]);
    skip(&mut state, "another query");
    assert_eq!(skipped(&state), [""; 0]);
    skip(&mut state, QUERY);
    assert_eq!(skipped(&state), ["b", "c"]);
    ui(&mut state, UiAction::RemoveAccount(id("b")));
    assert_eq!(skipped(&state), ["c"]);

    for leave in [
        UiAction::Search(QUERY.to_owned()),
        UiAction::SearchAllOrganizations("next".to_owned()),
        UiAction::OpenConversation(topic()),
        UiAction::ClearSearch,
    ] {
        let mut state = state.clone();
        ui(&mut state, leave.clone());
        assert_eq!(skipped(&state), [""; 0], "{leave:?}");
    }
}

/// Offline, a query with an email address alone has nothing to look for in the cache. It still
/// counts as a local search, so the view can say why it is empty and the server gets it once
/// connected.
#[test]
fn an_offline_search_applies_the_operators_it_can() {
    for (query, searched) in [
        ("is:starred", true),
        ("-release", true),
        ("sender:x@y.test", false),
    ] {
        let mut state = accounts(&["a", "b"]);
        state.accounts[0].connection = ConnectionState::Offline;
        let fx = ui(&mut state, UiAction::Search(query.to_owned()));
        let local = Effect::SearchLocal {
            account: id("a"),
            query: query.to_owned(),
        };
        assert_eq!(fx, if searched { vec![local] } else { vec![] });
        assert_eq!(acct(&state, "a").feed_loading, searched);
        if searched {
            let input = ModelInput::LocalSearchLoaded {
                account: id("a"),
                query: query.to_owned(),
                messages: Vec::new(),
            };
            reduce(&mut state, input);
        }
        assert!(acct(&state, "a").search_is_local && !acct(&state, "a").feed_loading);
        let fx = connect(&mut state, "a", ConnectionState::Connected);
        assert!(
            matches!(
                &fx[..],
                [Effect::Request {
                    request: AccountRequest::FetchFeed { .. },
                    ..
                }]
            ),
            "{fx:?}"
        );
        assert!(!acct(&state, "a").search_is_local);
    }
}

fn connect(state: &mut AppState, account: &str, connection: ConnectionState) -> Vec<Effect> {
    let input = ModelInput::ConnectionChanged(zmodel::ConnectionChanged {
        account: id(account),
        state: connection,
    });
    reduce(state, input)
}

#[test]
fn a_message_id_never_finds_another_accounts_result() {
    let mut state = searched(&["a", "b"]);
    loaded(
        &mut state,
        "a",
        QUERY,
        vec![hit("b", 8), hit("b", 7), hit("a", 7)],
    );
    let a = &mut state.accounts[0];
    assert_eq!(a.open_message(MessageId(8)), None);
    let own = message(7, "release of a");
    assert_eq!(a.open_message(MessageId(7)), Some(&own));

    a.update_open_message(MessageId(7), |m| m.timestamp = 99);
    a.update_open_message(MessageId(8), |m| m.timestamp = 99);
    let times: Vec<_> = a.all_org_hits.iter().map(|h| h.message.timestamp).collect();
    assert_eq!(times, [8, 7, 99]);
}

#[test]
fn an_organization_without_a_name_goes_by_its_host() {
    let mut acct = AccountState::new(id("a"), "https://chat.zune.test:8443/base/");
    assert_eq!(acct.organization_name(), "chat.zune.test:8443");
    acct.realm_name = "Acme".to_owned();
    assert_eq!(acct.organization_name(), "Acme");
}

#[test]
fn debug_output_has_no_query_or_message_text() {
    let query = "swordfish".to_owned();
    let hits = vec![CrossOrgHit {
        message: message(7, "swordfish"),
        ..hit("b", 7)
    }];
    let mut state = accounts(&["a", "b"]);
    let effects = search(&mut state, &query);
    assert_eq!(asked(&effects), ["a", "b"]);
    let ticket = ticket(&state, "a", &query);
    loaded(&mut state, "a", &query, hits.clone());
    let fetched = ModelInput::Response {
        account: id("b"),
        response: AccountResponse::AllOrgSearchFetched {
            search: ticket.clone(),
            messages: vec![dto(8, "swordfish")],
        },
    };
    let fetched_text = format!("{fetched:?}");
    let stored = reduce(&mut state, fetched);
    let shown = [
        format!("{:?}", UiAction::SearchAllOrganizations(query.clone())),
        format!("{:?}", UiAction::OpenView(all_orgs(&query))),
        format!("{effects:?}"),
        fetched_text,
        format!("{stored:?}"),
        format!("{hits:?}"),
        format!(
            "{:?}",
            ModelInput::AllOrganizationsSearchLoaded {
                search: ticket,
                reread: vec![(id("b"), MessageId(7))],
                hits,
                skipped_accounts: vec![id("b")],
            }
        ),
        format!("{state:?}"),
    ];
    for text in shown {
        assert!(!text.contains("swordfish"), "{text}");
    }
}

#[test]
fn all_org_hits_stay_consistent_across_mark_all_flags_submessages_and_moves() {
    let mut state = searched(&["a", "b"]);
    event(
        &mut state,
        "a",
        json!({
            "id": 1, "type": "update_message_flags", "op": "add", "flag": "read",
            "all": true, "messages": []
        }),
    );
    let a_hit = acct(&state, "a")
        .all_org_hits
        .iter()
        .find(|h| h.account_id == id("a"));
    let b_hit = acct(&state, "a")
        .all_org_hits
        .iter()
        .find(|h| h.account_id == id("b"));
    assert!(
        a_hit.is_some_and(|h| h.message.flags.iter().any(|f| f == "read")),
        "account a hit missing read flag"
    );
    assert!(
        b_hit.is_some_and(|h| h.message.flags.iter().all(|f| f != "read")),
        "account b hit should stay untouched"
    );

    let sub_fx = event(
        &mut state,
        "b",
        json!({
            "id": 2, "type": "submessage", "message_id": 7, "submessage_id": 1,
            "msg_type": "widget", "sender_id": 2, "content": "{}"
        }),
    );
    assert!(
        runs(&sub_fx).contains(&"a"),
        "submessage should refresh: {sub_fx:?}"
    );

    let move_fx = event(
        &mut state,
        "b",
        json!({
            "id": 3, "type": "update_message", "message_id": 7,
            "subject": "renamed", "orig_subject": "ship it", "stream_id": 9,
            "message_ids": [7]
        }),
    );
    assert!(
        runs(&move_fx).contains(&"a"),
        "move should refresh: {move_fx:?}"
    );

    // When account a is inactive, a submessage marks its search stale instead of running now.
    ui(&mut state, UiAction::SelectAccount(id("b")));
    let stale_fx = event(
        &mut state,
        "b",
        json!({
            "id": 4, "type": "submessage", "message_id": 7, "submessage_id": 2,
            "msg_type": "widget", "sender_id": 2, "content": "{}"
        }),
    );
    assert!(!runs(&stale_fx).contains(&"a"), "{stale_fx:?}");
    assert!(acct(&state, "a").all_org_search_stale);
}

#[test]
fn all_flag_events_propagate_to_other_accounts_all_org_hits_and_clear_unstar() {
    let mut state = searched(&["a", "b"]);
    if let Some(a_acct) = state.account_mut(&id("a")) {
        let mut msg = message(7, "a hit");
        msg.set_flag("starred", true);
        a_acct.messages.reset(Some(msg.conversation.clone()));
        a_acct.messages.upsert(msg);
    }
    let mut a_hit = hit("a", 7);
    a_hit.message.set_flag("starred", true);
    if let Some(b_acct) = state.account_mut(&id("b")) {
        b_acct.set_active_view(Some(all_orgs("ship")));
        b_acct.all_org_hits = vec![a_hit];
    }
    ui(&mut state, UiAction::SelectAccount(id("b")));

    event(
        &mut state,
        "a",
        json!({
            "id": 10, "type": "update_message_flags", "op": "add", "flag": "read",
            "all": true, "messages": []
        }),
    );
    event(
        &mut state,
        "a",
        json!({
            "id": 11, "type": "update_message_flags", "op": "remove", "flag": "starred",
            "all": true, "messages": []
        }),
    );

    let a_msg = acct(&state, "a").messages.get(MessageId(7));
    assert!(a_msg.is_some_and(|m| m.flags.iter().any(|f| f == "read")));
    assert!(a_msg.is_some_and(|m| m.flags.iter().all(|f| f != "starred")));
    let b_hit = &acct(&state, "b").all_org_hits[0];
    assert!(b_hit.message.flags.iter().any(|f| f == "read"));
    assert!(b_hit.message.flags.iter().all(|f| f != "starred"));
}

/// The answer of the server of `account` to `search`.
fn answer(state: &mut AppState, account: &str, search: &AllOrgSearch, ids: &[u64]) -> Vec<Effect> {
    let messages = ids.iter().map(|i| dto(*i, "from the server")).collect();
    let input = ModelInput::Response {
        account: id(account),
        response: AccountResponse::AllOrgSearchFetched {
            search: search.clone(),
            messages,
        },
    };
    reduce(state, input)
}

fn refuse(state: &mut AppState, account: &str, search: &AllOrgSearch) -> Vec<Effect> {
    let input = ModelInput::Response {
        account: id(account),
        response: AccountResponse::AllOrgSearchFetchFailed {
            search: search.clone(),
            error: "failed".to_owned(),
        },
    };
    reduce(state, input)
}

/// The results in the view of "a" as Account and message ID, a `*` marking a server's copy.
fn shown(state: &AppState) -> Vec<String> {
    let hits = acct(state, "a").all_org_hits.iter();
    hits.map(|h| {
        let from_server = h.message.body.plain_text().contains("from the server");
        let mark = if from_server { "*" } else { "" };
        format!("{}{}{mark}", h.account_id.as_str(), h.message.id.0)
    })
    .collect()
}

fn servers(state: &AppState) -> Vec<ServerSearch> {
    let a = acct(state, "a");
    let all = state.accounts.iter();
    all.map(|org| a.all_org_server(&org.id)).collect()
}

/// `names` with a new search of all of them for `query`, and that search.
fn searching(names: &[&str], query: &str) -> (AppState, AllOrgSearch) {
    let mut state = accounts(names);
    search(&mut state, query);
    let ticket = ticket(&state, "a", query);
    (state, ticket)
}

#[test]
fn every_server_gets_the_query_in_its_own_ids() {
    let mut state = accounts(&["a", "b", "c", "d"]);
    for (org, channel, user) in [(0, 9, 20), (1, 4, 30), (3, 5, 40)] {
        let acct = &mut state.accounts[org];
        acct.feature_level = if org == 1 { 333 } else { 334 };
        acct.channels.insert(
            ChannelId(channel),
            ChannelSummary {
                id: ChannelId(channel),
                name: "Plans".to_owned(),
                subscribed: true,
                muted: false,
                pinned: false,
                color: None,
                description: String::new(),
                invite_only: false,
            },
        );
        acct.users.insert(
            UserId(user),
            UserSummary {
                id: UserId(user),
                full_name: "Ada".to_owned(),
                is_bot: false,
                is_active: true,
                avatar_url: None,
            },
        );
    }
    // "c" has another Channel, and "d" is offline.
    let mut other = state.accounts[0].channels.clone();
    for channel in other.values_mut() {
        channel.name = "Other".to_owned();
    }
    state.accounts[2].channels = other;
    state.accounts[3].connection = ConnectionState::Offline;

    let fx = search(&mut state, "channel:plans sender:ada release");
    let requests: Vec<_> = fx
        .iter()
        .filter_map(|e| match e {
            Effect::Request {
                account,
                request: AccountRequest::FetchAllOrgSearch { query, .. },
            } => Some((account.as_str(), query.clone())),
            _ => None,
        })
        .collect();
    let expected = |channel, user, empty_topics| {
        let narrow = vec![
            NarrowTerm::channel(channel),
            NarrowTerm::sender_id(user),
            NarrowTerm::search("release"),
        ];
        let mut query = GetMessagesQuery::newest(narrow, ALL_ORGS_SERVER_LIMIT);
        query.allow_empty_topic_name = empty_topics;
        query
    };
    assert_eq!(
        requests,
        [("a", expected(9, 20, true)), ("b", expected(4, 30, false))]
    );
    assert_eq!(runs(&fx), ["a"], "the caches are read, too");
    use ServerSearch::{Done, Offline, Waiting};
    assert_eq!(servers(&state), [Waiting, Waiting, Done, Offline]);
}

#[test]
fn answers_join_the_cached_results_and_replace_their_copies() {
    let (mut state, search) = searching(&["a", "b", "c"], QUERY);
    loaded(
        &mut state,
        "a",
        QUERY,
        vec![hit("b", 7), hit("a", 7), hit("c", 5), hit("b", 4)],
    );
    assert_eq!(shown(&state), ["b7", "a7", "c5", "b4"]);
    assert!(acct(&state, "a").feed_loading);

    let fx = answer(&mut state, "b", &search, &[6, 7]);
    assert_eq!(shown(&state), ["b7*", "a7", "b6*", "c5", "b4"]);
    // They go into the cache of their own Account (plus sidebar snapshot for newly learned names).
    assert!(
        matches!(
            &fx[..],
            [
                Effect::PersistSidebarChange {
                    change: zmodel::SidebarChange::RequestSnapshot,
                    ..
                },
                Effect::PersistMessages {
                    account,
                    messages,
                    views
                }
            ] if account == &id("b") && messages.len() == 2 && views.len() == 2
        ),
        "{fx:?}"
    );
    assert_eq!(answer(&mut state, "c", &search, &[]), []);
    assert_eq!(shown(&state), ["b7*", "a7", "b6*", "c5", "b4"]);
    assert!(acct(&state, "a").feed_loading, "the server of \"a\" is due");
    answer(&mut state, "a", &search, &[7, 8]);
    assert_eq!(shown(&state), ["a8*", "b7*", "a7*", "b6*", "c5", "b4"]);
    assert!(!acct(&state, "a").feed_loading);
    assert_eq!(servers(&state), [ServerSearch::Done; 3]);
}

#[test]
fn only_the_newest_results_of_all_servers_are_kept() {
    let (mut state, search) = searching(&["a", "b"], QUERY);
    let limit = ALL_ORGS_SEARCH_LIMIT as u64;
    let every_other = |odd: u64| (1..=limit).map(|i| 2 * i + odd).collect::<Vec<_>>();
    answer(&mut state, "a", &search, &every_other(0));
    answer(&mut state, "b", &search, &every_other(1));
    let hits = shown(&state);
    assert_eq!(hits.len(), ALL_ORGS_SEARCH_LIMIT);
    assert_eq!(hits[0], format!("b{}*", 2 * limit + 1));
    assert_eq!(hits[hits.len() - 1], format!("a{}*", limit + 2));
}

/// The caches answer about the moment the search reached them. What a server sent later is newer.
#[test]
fn reading_the_caches_again_keeps_what_the_servers_found() {
    let (mut state, search) = searching(&["a", "b"], QUERY);
    answer(&mut state, "b", &search, &[7, 8]);
    loaded(&mut state, "a", QUERY, vec![hit("b", 7), hit("a", 7)]);
    assert_eq!(shown(&state), ["b8*", "b7*", "a7"]);

    // After a change they are read by ID, so what they have counts, and what they lost is gone.
    let fx = event(&mut state, "b", reaction(7));
    let Some(Effect::SearchAllOrganizations { reread, .. }) = fx.last() else {
        panic!("{fx:?}");
    };
    assert_eq!(reread, &[(id("b"), MessageId(7)), (id("b"), MessageId(8))]);
    let again = |skipped: &[&str], hits: Vec<CrossOrgHit>| {
        let input = ModelInput::AllOrganizationsSearchLoaded {
            search: search.clone(),
            reread: reread.clone(),
            hits,
            skipped_accounts: skipped.iter().map(|name| id(name)).collect(),
        };
        let mut state = state.clone();
        assert_eq!(reduce(&mut state, input), []);
        shown(&state)
    };
    assert_eq!(again(&[], vec![hit("b", 8), hit("a", 7)]), ["b8", "a7"]);
    // A cache that cannot be read says nothing.
    assert_eq!(again(&["b"], vec![hit("a", 7)]), ["b8*", "b7*", "a7"]);
}

/// The server found the message as it was before the edit.
#[test]
fn the_cache_decides_whether_an_edited_result_still_matches() {
    let edit = |rendering_only: bool| {
        json!({"id": 1, "type": "update_message", "message_id": 7, "message_ids": [7],
        "rendering_only": rendering_only, "stream_id": 9, "rendered_content": "<p>edited</p>",
        "edit_timestamp": 5})
    };
    let both = [(id("b"), MessageId(7)), (id("b"), MessageId(8))];
    for (query, rendering_only, expected) in [
        (QUERY, false, &both[1..]),
        (QUERY, true, &both[..]),
        // Only the server can apply this one.
        ("release sender:x@y.test", false, &both[..]),
    ] {
        let (mut state, search) = searching(&["a", "b"], query);
        answer(&mut state, "b", &search, &[7, 8]);
        let fx = event(&mut state, "b", edit(rendering_only));
        let Some(Effect::SearchAllOrganizations { reread, .. }) = fx.last() else {
            panic!("{fx:?}");
        };
        assert_eq!(reread, expected, "{query} {rendering_only}");
    }
}

#[test]
fn an_edit_that_overtakes_an_answer_leaves_the_match_to_the_cache() {
    let edit = json!({"id": 1, "type": "update_message", "message_id": 7, "message_ids": [7],
        "rendering_only": false, "stream_id": 9, "rendered_content": "<p>edited</p>",
        "edit_timestamp": 5});
    let both = [(id("b"), MessageId(7)), (id("b"), MessageId(8))];
    for (query, found, on_screen) in [
        (QUERY, &both[1..], vec!["b8*"]),
        ("release sender:x@y.test", &both[..], vec!["b8*", "b7"]),
    ] {
        let (mut state, search) = searching(&["a", "b"], query);
        event(&mut state, "b", edit.clone());
        let fx = answer(&mut state, "b", &search, &[7, 8]);
        assert_eq!(shown(&state), on_screen, "{query}");
        let non_sidebar: Vec<&Effect> = fx
            .iter()
            .filter(|e| !matches!(e, Effect::PersistSidebarChange { .. }))
            .collect();
        match non_sidebar.as_slice() {
            [
                Effect::PersistMessages { .. },
                Effect::SearchAllOrganizations { reread, .. },
            ] => {
                assert_eq!(reread, found, "{query}");
            }
            [Effect::PersistMessages { .. }] => assert_eq!(found.len(), 2, "{query}"),
            _ => panic!("{fx:?}"),
        }
    }
}

#[test]
fn an_event_that_overtakes_an_answer_applies_to_it() {
    let (mut state, search) = searching(&["a", "b"], QUERY);
    let delete = json!({"id": 2, "type": "delete_message", "message_ids": [7],
        "message_type": "stream", "stream_id": 9, "topic": "ship it"});
    event(&mut state, "b", delete);
    answer(&mut state, "a", &search, &[7]);
    answer(&mut state, "b", &search, &[6, 7]);
    assert_eq!(shown(&state), ["a7*", "b6*"]);
}

#[test]
fn answers_to_an_earlier_search_are_dropped() {
    type Leave = fn(&mut AppState);
    let leave: [(&str, Leave); 4] = [
        ("another query", |s| {
            search(s, "next");
        }),
        ("the same query again", |s| {
            search(s, QUERY);
        }),
        ("another view and back", |s| {
            ui(s, UiAction::OpenConversation(topic()));
            search(s, QUERY);
        }),
        ("one Organization", |s| {
            ui(s, UiAction::Search(QUERY.to_owned()));
        }),
    ];
    for (what, leave) in leave {
        let (mut state, old) = searching(&["a", "b"], QUERY);
        leave(&mut state);
        let before = state.accounts[0].all_org_servers.clone();
        assert_eq!(answer(&mut state, "b", &old, &[7]), [], "{what}");
        assert_eq!(refuse(&mut state, "a", &old), [], "{what}");
        assert_eq!(shown(&state), [""; 0], "{what}");
        assert_eq!(acct(&state, "a").all_org_servers, before, "{what}");
    }

    // Of an Organization that is gone, or for one.
    for gone in ["b", "a"] {
        let (mut state, old) = searching(&["a", "b", "c"], QUERY);
        answer(&mut state, "c", &old, &[5]);
        ui(&mut state, UiAction::RemoveAccount(id(gone)));
        let before = state.clone();
        assert_eq!(answer(&mut state, "b", &old, &[7]), [], "{gone}");
        assert_eq!(refuse(&mut state, "b", &old), [], "{gone}");
        assert_eq!(state.accounts.len(), 2);
        assert_eq!(
            hits_of(&state, "c"),
            hits_of(&before, "c"),
            "without {gone}"
        );
        assert!(!hits_of(&state, state.accounts[0].id.as_str()).contains(&"b"));
    }
}

#[test]
fn removing_the_organization_that_is_waited_for_ends_the_wait() {
    let (mut state, search) = searching(&["a", "b", "c"], QUERY);
    answer(&mut state, "a", &search, &[]);
    answer(&mut state, "c", &search, &[]);
    assert!(acct(&state, "a").feed_loading);
    ui(&mut state, UiAction::RemoveAccount(id("b")));
    assert!(!acct(&state, "a").feed_loading);
}

#[test]
fn cached_results_stand_in_for_a_server_that_does_not_answer() {
    let mut state = accounts(&["a", "b", "c"]);
    state.accounts[2].connection = ConnectionState::Offline;
    let fx = search(&mut state, QUERY);
    assert_eq!(asked(&fx), ["a", "b"]);
    let search = ticket(&state, "a", QUERY);
    let names = ["c", "b", "a"];
    loaded(&mut state, "a", QUERY, names.map(|n| hit(n, 7)).to_vec());
    answer(&mut state, "a", &search, &[7]);
    assert_eq!(refuse(&mut state, "b", &search), []);
    assert_eq!(shown(&state), ["c7", "b7", "a7*"]);
    assert!(!acct(&state, "a").feed_loading);
    use ServerSearch::{Done, Failed, Offline, Waiting};
    assert_eq!(servers(&state), [Done, Failed, Offline]);

    // Changes to the results read the caches and ask nobody.
    for account in names {
        for _ in 0..3 {
            let fx = event(&mut state, account, reaction(7));
            assert_eq!((runs(&fx), asked(&fx)), (vec!["a"], vec![]), "{account}");
        }
    }
    assert_eq!(servers(&state), [Done, Failed, Offline]);

    // A connection does, for that Organization alone, and once.
    for (account, expected) in [("c", [Done, Failed, Waiting]), ("b", [Done, Waiting, Done])] {
        connect(&mut state, account, ConnectionState::Connecting);
        let fx = connect(&mut state, account, ConnectionState::Connected);
        assert_eq!((runs(&fx), asked(&fx)), (vec!["a"], vec![account]));
        assert_eq!(servers(&state), expected);
        assert_eq!(
            asked(&connect(&mut state, account, ConnectionState::Connected)),
            [""; 0]
        );
        answer(&mut state, account, &search, &[7]);
    }
    assert_eq!(shown(&state), ["c7*", "b7*", "a7*"]);
    // One that has answered is not asked when only the long-poll failed.
    connect(
        &mut state,
        "b",
        ConnectionState::Backoff {
            attempt: 1,
            retry_in_ms: 1,
        },
    );
    let fx = connect(&mut state, "b", ConnectionState::Connected);
    assert_eq!((runs(&fx), asked(&fx)), (vec![], vec![]));
}

fn reset(state: &mut AppState, account: &str, planned: bool) -> Result<Vec<Effect>, String> {
    let register = json!({"queue_id": "q", "last_event_id": 1, "zulip_feature_level": 300});
    let register = serde_json::from_value(register).map_err(|e| e.to_string())?;
    let input = ModelInput::QueueReset(zmodel::QueueReset {
        account: id(account),
        register: Box::new(register),
        planned_replacement: planned,
    });
    Ok(reduce(state, input))
}

/// The supervisor drops its fetches with the old queue. After a planned replacement, events have
/// kept an answer current.
#[test]
fn a_new_queue_renews_what_the_old_one_left_open() -> Result<(), String> {
    for (planned, answered, asks) in [
        (true, false, true),
        (true, true, false),
        (false, false, true),
        (false, true, true),
    ] {
        let what = format!("planned: {planned}, answered: {answered}");
        let (mut state, search) = searching(&["a", "b"], QUERY);
        if answered {
            answer(&mut state, "b", &search, &[6, 7]);
        }
        let fx = reset(&mut state, "b", planned)?;
        let expected = if asks { vec!["b"] } else { vec![] };
        assert_eq!(asked(&fx), expected, "{what}");
        if asks {
            // What it found before and does not find now is gone.
            answer(&mut state, "b", &search, &[7, 8]);
            assert_eq!(shown(&state), ["b8*", "b7*"], "{what}");
        }
    }
    Ok(())
}

/// The cache knows no email addresses. Without that operator it finds too much, which is better
/// than nothing only while the server cannot be asked.
#[test]
fn a_cache_that_leaves_an_operator_out_gives_way_to_its_server() {
    let query = "sender:x@y.test release";
    let mut state = accounts(&["a", "b"]);
    state.accounts[1].connection = ConnectionState::Offline;
    search(&mut state, query);
    let search = ticket(&state, "a", query);
    let cached = || vec![hit("b", 7), hit("a", 7), hit("a", 6)];
    loaded(&mut state, "a", query, cached());
    assert_eq!(shown(&state), ["b7"]);

    let mut answered = state.clone();
    answer(&mut answered, "a", &search, &[6]);
    assert_eq!(shown(&answered), ["b7", "a6*"]);
    loaded(&mut answered, "a", query, cached());
    assert_eq!(shown(&answered), ["b7", "a6*"]);

    let fx = refuse(&mut state, "a", &search);
    assert_eq!((runs(&fx), asked(&fx)), (vec!["a"], vec![]));
    loaded(&mut state, "a", query, cached());
    assert_eq!(shown(&state), ["b7", "a7", "a6"]);
}

/// Another Account is on screen while the answers come.
#[test]
fn answers_reach_a_search_off_the_screen() {
    let (mut state, search) = searching(&["a", "b"], QUERY);
    assert_eq!(select(&mut state, "b"), []);
    answer(&mut state, "a", &search, &[7]);
    connect(&mut state, "b", ConnectionState::Offline);
    refuse(&mut state, "b", &search);
    let fx = connect(&mut state, "b", ConnectionState::Connected);
    assert_eq!((runs(&fx), asked(&fx)), (vec![], vec![]));
    assert_eq!(shown(&state), ["a7*"]);
    let fx = select(&mut state, "a");
    assert_eq!((runs(&fx), asked(&fx)), (vec!["a"], vec!["b"]));
}
