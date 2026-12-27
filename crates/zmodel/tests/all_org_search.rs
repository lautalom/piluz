//! A search of every Organization: what it asks for, whose view shows the results, and what
//! happens to them when a message changes or an Account goes away. The Accounts use the same
//! message, user, and Channel IDs, as two servers do.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use serde_json::{Value, json};
use zapi::{MessageDto, ZulipEventEnvelope};
use zmodel::{
    AccountId, AccountState, ActiveView, AppState, ChannelId, ConnectionState, ConversationKey,
    CrossOrgHit, Effect, HistoryLoaded, MessageId, MessageView, ModelInput, UiAction, UserId,
    UserSummary, reduce,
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

fn loaded(state: &mut AppState, account: &str, query: &str, hits: Vec<CrossOrgHit>) {
    let fx = reduce(
        state,
        ModelInput::AllOrganizationsSearchLoaded {
            account: id(account),
            query: query.to_owned(),
            hits,
            skipped_accounts: Vec::new(),
        },
    );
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

/// The effect of a search of all Organizations for the view of `account`.
fn runs(account: &str) -> Effect {
    Effect::SearchAllOrganizations {
        account: id(account),
        query: QUERY.to_owned(),
        fts_query: "\"release\"".to_owned(),
    }
}

#[test]
fn it_reads_the_caches_whether_or_not_the_account_is_connected() {
    for connection in [ConnectionState::Connected, ConnectionState::Offline] {
        let mut state = accounts(&["a", "b"]);
        state.accounts[0].connection = connection;
        assert_eq!(search(&mut state, QUERY), [runs("a")]);
        assert_eq!(acct(&state, "a").active_view, Some(all_orgs(QUERY)));
        assert!(acct(&state, "a").feed_loading);
        assert_eq!(acct(&state, "b").active_view, None);
    }
}

#[test]
fn results_stay_apart_from_the_messages_of_the_account() {
    let state = searched(&["a", "b"]);
    let a = acct(&state, "a");
    assert_eq!(hits_of(&state, "a"), ["a", "b"]);
    assert!(!a.feed_loading);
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
fn a_query_without_text_has_no_results_and_a_blank_one_opens_the_feed() {
    let mut state = accounts(&["a", "b"]);
    assert!(search(&mut state, "is:starred").is_empty());
    assert_eq!(acct(&state, "a").active_view, Some(all_orgs("is:starred")));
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
        assert!(matches!(&fx[..], [Effect::FetchFeed { .. }]), "{fx:?}");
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
        fx.iter()
            .any(|e| matches!(e, Effect::FetchHistory { account, .. } if account == &id("b"))),
        "{fx:?}"
    );
    // The search waits where it was left.
    assert_eq!(acct(&state, "a").active_view, Some(all_orgs(QUERY)));
    assert_eq!(hits_of(&state, "a"), ["a", "b"]);
}

#[test]
fn removing_an_account_drops_its_results_at_once() {
    let mut state = searched(&["a", "b", "c"]);
    let remove = |name: &str| UiAction::RemoveAccount(id(name));
    ui(&mut state, remove("b"));
    assert_eq!(hits_of(&state, "a"), ["a", "c"]);
    assert_eq!(acct(&state, "a").active_view, Some(all_orgs(QUERY)));

    // One Organization is left, so there is nothing to search across.
    let fx = ui(&mut state, remove("c"));
    assert!(matches!(&fx[..], [Effect::FetchFeed { .. }, ..]), "{fx:?}");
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
            assert_eq!(fx.last(), Some(&runs("a")), "{account} {name}: {fx:?}");
            let fx = event(&mut state, account, other);
            assert!(!fx.contains(&runs("a")), "{account} {name}: {fx:?}");
        }
    }
    // Message 7 of an Account without a result on screen is another message.
    let mut state = searched(&["a", "b"]);
    loaded(&mut state, "a", QUERY, vec![hit("a", 7)]);
    assert!(!event(&mut state, "b", delete(7)).contains(&runs("a")));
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
        let searches = fx
            .iter()
            .filter(|e| matches!(e, Effect::SearchAllOrganizations { .. }));
        assert_eq!(searches.collect::<Vec<_>>(), [&runs("a")]);
    }
    assert_eq!(stale(&state), ["b", "c"]);

    assert_eq!(select(&mut state, "b"), [runs("b")]);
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
    // Results that arrive after the change are new.
    let mut state = all_searching();
    react(&mut state);
    loaded(&mut state, "b", QUERY, vec![hit("a", 7)]);
    assert_eq!(stale(&state), ["c"]);
    // Opening a Conversation there leaves the search.
    let open = UiAction::OpenCrossOrgConversation {
        account: id("c"),
        conversation: topic(),
    };
    let fx = ui(&mut state, open);
    assert!(
        !fx.iter()
            .any(|e| matches!(e, Effect::SearchAllOrganizations { .. })),
        "{fx:?}"
    );
    assert_eq!(stale(&state), [""; 0]);

    // A new queue starts the feed of its Account anew.
    let mut state = all_searching();
    react(&mut state);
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
    assert!(fx.contains(&runs("b")), "{fx:?}");
    assert_eq!(stale(&state), ["c"]);
}

#[test]
fn removing_the_active_account_runs_the_search_that_takes_its_place() {
    let remove = |state: &mut AppState, name: &str| {
        let fx = ui(state, UiAction::RemoveAccount(id(name)));
        fx.into_iter()
            .filter(|e| matches!(e, Effect::SearchAllOrganizations { .. }))
            .collect::<Vec<_>>()
    };
    // Its own results are among those on the next Account's screen.
    let mut state = all_searching();
    assert_eq!(remove(&mut state, "a"), [runs("b")]);
    assert_eq!(state.active_account, Some(id("b")));
    assert_eq!(hits_of(&state, "b"), ["b", "c"]);
    assert_eq!(stale(&state), ["c"]);

    // So is a change from before.
    let mut state = all_searching();
    for name in ["b", "c"] {
        loaded(&mut state, name, QUERY, vec![hit("b", 7), hit("c", 7)]);
    }
    event(&mut state, "c", reaction(7));
    assert_eq!(remove(&mut state, "a"), [runs("b")]);

    // Neither changed: nothing to run.
    let mut state = all_searching();
    for name in ["b", "c"] {
        loaded(&mut state, name, QUERY, vec![hit("b", 7), hit("c", 7)]);
    }
    assert_eq!(remove(&mut state, "a"), []);

    // Removing an Account that is off the screen leaves the other searches for later.
    let mut state = all_searching();
    assert_eq!(remove(&mut state, "c"), []);
    assert_eq!(stale(&state), ["b"]);
    assert_eq!(select(&mut state, "b"), [runs("b")]);
}

fn page(account: &str, before: Option<u64>, ids: &[u64], found_oldest: bool) -> ModelInput {
    ModelInput::HistoryLoaded(HistoryLoaded {
        account: id(account),
        conversation: topic(),
        messages: ids.iter().map(|i| dto(*i, "from the server")).collect(),
        before_id: before.map(MessageId),
        found_oldest,
        found_newest: before.is_none(),
    })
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
    assert_eq!(fx.last(), Some(&runs("a")), "{fx:?}");

    // The same page of an Account whose result is not on screen.
    let mut state = searched_with_b_open(&["a", "b"]);
    loaded(&mut state, "a", QUERY, vec![hit("a", 7)]);
    let fx = reduce(&mut state, page("b", None, &[8], true));
    assert!(!fx.contains(&runs("a")), "{fx:?}");

    // Another Conversation's page says nothing about the result.
    let mut state = searched_with_b_open(&["a", "b"]);
    for hit in &mut state.accounts[0].all_org_hits {
        hit.message.conversation = ConversationKey::channel_topic(ChannelId(9), "other");
    }
    let fx = reduce(&mut state, page("b", None, &[8], true));
    assert!(!fx.contains(&runs("a")), "{fx:?}");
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
        assert_eq!(fx.last() == Some(&runs("a")), covered, "{what}: {fx:?}");

        // Off the screen the search waits.
        let mut state = searched_with_b_open(&["a", "b"]);
        select(&mut state, "b");
        let fx = reduce(&mut state, page("b", Some(before), ids, found_oldest));
        assert!(!fx.contains(&runs("a")), "{what}: {fx:?}");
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
            account: id("a"),
            query: query.to_owned(),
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

/// Offline, a query with filters alone has nothing to look for in the cache. It still counts as a
/// local search, so the view can say why it is empty and the server gets it once connected.
#[test]
fn an_offline_search_with_filters_alone_is_local() {
    let mut state = accounts(&["a", "b"]);
    state.accounts[0].connection = ConnectionState::Offline;
    assert!(ui(&mut state, UiAction::Search("is:starred".to_owned())).is_empty());
    assert!(acct(&state, "a").search_is_local && !acct(&state, "a").feed_loading);
    let connected = ModelInput::ConnectionChanged(zmodel::ConnectionChanged {
        account: id("a"),
        state: ConnectionState::Connected,
    });
    let fx = reduce(&mut state, connected);
    assert!(matches!(&fx[..], [Effect::FetchFeed { .. }]), "{fx:?}");
    assert!(!acct(&state, "a").search_is_local);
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
    loaded(&mut state, "a", &query, hits.clone());
    let shown = [
        format!("{:?}", UiAction::SearchAllOrganizations(query.clone())),
        format!("{:?}", UiAction::OpenView(all_orgs(&query))),
        format!("{effects:?}"),
        format!("{hits:?}"),
        format!(
            "{:?}",
            ModelInput::AllOrganizationsSearchLoaded {
                account: id("a"),
                query,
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
        sub_fx.contains(&runs("a")),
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
        move_fx.contains(&runs("a")),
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
    assert!(!stale_fx.contains(&runs("a")), "{stale_fx:?}");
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
