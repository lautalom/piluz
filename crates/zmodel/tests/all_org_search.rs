//! A search of every Organization: what it asks for, whose view shows the results, and what
//! happens to them when a message changes or an Account goes away. The Accounts use the same
//! message, user, and Channel IDs, as two servers do.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use serde_json::{Value, json};
use zapi::{MessageDto, ZulipEventEnvelope};
use zmodel::{
    AccountId, AccountState, ActiveView, AppState, ChannelId, ConnectionState, ConversationKey,
    CrossOrgHit, Effect, MessageId, MessageView, ModelInput, UiAction, UserId, reduce,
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

fn message(message_id: u64, text: &str) -> MessageView {
    let dto: MessageDto = serde_json::from_value(json!({
        "id": message_id, "sender_id": 2, "sender_full_name": "Two", "type": "stream",
        "stream_id": 9, "subject": "ship it", "display_recipient": "general",
        "content": format!("<p>{text}</p>"), "timestamp": message_id
    }))
    .expect("message");
    MessageView::from_dto(&dto, "https://zune.test/").expect("view")
}

fn hit(account: &str, message_id: u64) -> CrossOrgHit {
    CrossOrgHit {
        account_id: id(account),
        organization_name: format!("Org {account}"),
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
    assert_eq!(acct(&state, "a").active_view, Some(ActiveView::Inbox));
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
                hits
            }
        ),
        format!("{state:?}"),
    ];
    for text in shown {
        assert!(!text.contains("swordfish"), "{text}");
    }
}
