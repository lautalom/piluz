//! The user's own presence setting and status: what the server says about them, and changes made
//! here.

use std::error::Error;

mod common;

use common::BaseClient;
use serde_json::{Value, json};
use zmodel::{
    AccountId, AccountRequest, AccountResponse, ConnectionChanged, ConnectionState, Effect,
    ModelInput, OwnUpdateError, OwnUpdateState, StatusEmoji, UiAction, UserStatus,
};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const REGISTER: &str = include_str!("../../../fixtures/zulip-13.5/register.json");
/// The user of the fixture.
const ME: u64 = 9;
const ALICE: u64 = 8;

fn id() -> AccountId {
    AccountId("acct-1".to_owned())
}

fn status(text: &str) -> UserStatus {
    UserStatus {
        text: text.to_owned(),
        emoji: None,
    }
}

fn with_bus(text: &str) -> UserStatus {
    UserStatus {
        emoji: Some(StatusEmoji {
            name: "bus".to_owned(),
            code: "1f68c".to_owned(),
            reaction_type: "unicode_emoji".to_owned(),
        }),
        ..status(text)
    }
}

struct Client(BaseClient);

impl Client {
    fn new(user_status: Value) -> TestResult<Self> {
        let mut client = Self(BaseClient::new(id(), "https://chat.zune.test", 5_000));
        client.register(user_status)?;
        Ok(client)
    }

    fn register(&mut self, user_status: Value) -> TestResult {
        let mut raw: Value = serde_json::from_str(REGISTER)?;
        raw["user_status"] = user_status;
        raw["user_settings"] = json!({"presence_enabled": true});
        self.0.register_value(id(), raw, false);
        Ok(())
    }

    fn event(&mut self, event: Value) {
        self.0.event(id(), event);
    }

    fn act(&mut self, action: UiAction) -> Vec<AccountRequest> {
        let effects = self.0.run(ModelInput::Ui(action));
        let requests = effects.into_iter().filter_map(|e| match e {
            Effect::Request { request, .. } => Some(request),
            _ => None,
        });
        requests.collect()
    }

    fn answer(&mut self, response: AccountResponse) {
        self.0.run(ModelInput::Response {
            account: id(),
            response,
        });
    }

    fn status_answer(&mut self, status: UserStatus, result: Result<(), OwnUpdateError>) {
        self.answer(AccountResponse::StatusUpdated { status, result });
    }

    fn own(&self) -> (UserStatus, OwnUpdateState<UserStatus>) {
        let acct = self.0.acct();
        (acct.own_status.clone(), acct.status_update.clone())
    }

    fn presence(&self) -> (bool, OwnUpdateState<bool>) {
        let acct = self.0.acct();
        (acct.user_presence_enabled, acct.presence_update.clone())
    }
}

fn refused() -> OwnUpdateError {
    OwnUpdateError::Request("HTTP 500".to_owned())
}

#[test]
fn registration_brings_the_users_own_status() -> TestResult {
    let mut client = Client::new(json!({
        "9": {"status_text": "on my way", "emoji_name": "bus", "emoji_code": "1f68c",
              "reaction_type": "unicode_emoji"},
        "8": {"status_text": "someone else"},
    }))?;
    assert_eq!(client.own(), (with_bus("on my way"), OwnUpdateState::Idle));
    // Cleared while this client was away.
    client.register(json!({"8": {"status_text": "someone else"}}))?;
    assert_eq!(client.own().0, UserStatus::default());
    Ok(())
}

#[test]
fn events_change_only_what_they_name_and_only_for_the_user() -> TestResult {
    let mut client = Client::new(json!({"9": {"status_text": "lunch"}}))?;
    let event = |user: u64, rest: Value| {
        let mut event = rest;
        event["type"] = json!("user_status");
        event["user_id"] = json!(user);
        event
    };
    client.event(event(ALICE, json!({"status_text": "someone else"})));
    assert_eq!(client.own().0, status("lunch"));
    client.event(event(
        ME,
        json!({"emoji_name": "bus", "emoji_code": "1f68c", "reaction_type": "unicode_emoji"}),
    ));
    assert_eq!(client.own().0, with_bus("lunch"));
    client.event(event(ME, json!({"away": true})));
    assert_eq!(client.own().0, with_bus("lunch"));
    client.event(event(ME, json!({"status_text": "back soon"})));
    assert_eq!(client.own().0, with_bus("back soon"));
    client.event(event(
        ME,
        json!({"status_text": "", "emoji_name": "", "emoji_code": "", "reaction_type": ""}),
    ));
    assert!(client.own().0.is_empty());
    Ok(())
}

#[test]
fn a_status_counts_once_the_server_accepts_it() -> TestResult {
    let mut client = Client::new(json!({}))?;
    let sent = client.act(UiAction::SetStatus(with_bus("  on my way ")));
    let wanted = with_bus("on my way");
    let request = AccountRequest::SetStatus {
        status: wanted.clone(),
    };
    assert_eq!(sent, [request], "without the spaces around it");
    let waiting = OwnUpdateState::Updating(wanted.clone());
    assert_eq!(client.own(), (UserStatus::default(), waiting));
    assert!(client.act(UiAction::SetStatus(status("x"))).is_empty());

    client.status_answer(wanted.clone(), Ok(()));
    assert_eq!(client.own(), (wanted.clone(), OwnUpdateState::Idle));

    // Clearing it is refused, so it is still there.
    let sent = client.act(UiAction::SetStatus(UserStatus::default()));
    assert_eq!(sent.len(), 1);
    client.status_answer(UserStatus::default(), Err(refused()));
    let failed = OwnUpdateState::Failed(refused());
    assert_eq!(client.own(), (wanted, failed));
    Ok(())
}

#[test]
fn an_event_is_newer_than_the_answer_it_overtakes() -> TestResult {
    let mut client = Client::new(json!({}))?;
    client.act(UiAction::SetStatus(status("mine")));
    client.event(json!({"type": "user_status", "user_id": ME, "status_text": "mine"}));
    client.event(json!({"type": "user_status", "user_id": ME, "status_text": "from my phone"}));
    client.status_answer(status("mine"), Ok(()));
    let current = (status("from my phone"), OwnUpdateState::Idle);
    assert_eq!(client.own(), current);

    // A late answer does not settle the change after it.
    client.act(UiAction::SetStatus(status("next")));
    client.status_answer(status("mine"), Err(refused()));
    assert_eq!(client.own().1, OwnUpdateState::Updating(status("next")));
    Ok(())
}

/// The server took the change, then the answer to the request was lost.
#[test]
fn a_late_failure_changes_nothing_once_the_server_named_the_value() -> TestResult {
    for registers in [false, true] {
        let mut client = Client::new(json!({}))?;
        client.act(UiAction::SetStatus(status("mine")));
        client.act(UiAction::SetPresenceEnabled(false));
        if registers {
            client.register(json!({"9": {"status_text": "mine"}}))?;
        } else {
            client.event(json!({"type": "user_status", "user_id": ME, "status_text": "mine"}));
            client.event(json!({
                "type": "user_settings", "op": "update", "property": "presence_enabled",
                "value": false
            }));
        }
        client.status_answer(status("mine"), Err(refused()));
        client.answer(AccountResponse::PresenceEnabledUpdated {
            enabled: false,
            result: Err(refused()),
        });
        let what = format!("registers={registers}");
        assert_eq!(
            client.own(),
            (status("mine"), OwnUpdateState::Idle),
            "{what}"
        );
        assert_eq!(
            client.presence(),
            (registers, OwnUpdateState::Idle),
            "{what}"
        );
    }
    Ok(())
}

#[test]
fn presence_stays_as_it_is_where_the_organization_disabled_it() -> TestResult {
    let mut client = Client::new(json!({}))?;
    client.0.acct_mut().presence_disabled = true;
    assert!(client.act(UiAction::SetPresenceEnabled(false)).is_empty());
    assert_eq!(client.presence(), (true, OwnUpdateState::Idle));
    // A status is not presence.
    assert_eq!(client.act(UiAction::SetStatus(status("lunch"))).len(), 1);

    client.0.acct_mut().presence_disabled = false;
    assert_eq!(client.act(UiAction::SetPresenceEnabled(false)).len(), 1);
    Ok(())
}

#[test]
fn a_status_over_the_limit_is_not_sent() -> TestResult {
    let mut client = Client::new(json!({}))?;
    let too_long = "ä".repeat(zapi::MAX_STATUS_TEXT_CHARS + 1);
    assert!(
        client
            .act(UiAction::SetStatus(status(&too_long)))
            .is_empty()
    );
    assert_eq!(client.own().1, OwnUpdateState::Idle);
    // The limit counts characters, not bytes.
    let longest = "ä".repeat(zapi::MAX_STATUS_TEXT_CHARS);
    assert_eq!(client.act(UiAction::SetStatus(status(&longest))).len(), 1);
    Ok(())
}

#[test]
fn nobody_is_told_they_are_invisible_before_the_server_agrees() -> TestResult {
    let mut client = Client::new(json!({}))?;
    assert!(client.act(UiAction::SetPresenceEnabled(true)).is_empty());
    let hide = || UiAction::SetPresenceEnabled(false);
    let request = AccountRequest::SetPresenceEnabled { enabled: false };
    assert_eq!(client.act(hide()), [request]);
    assert_eq!(client.presence(), (true, OwnUpdateState::Updating(false)));
    assert!(client.act(hide()).is_empty(), "one change at a time");

    let answer = |result| AccountResponse::PresenceEnabledUpdated {
        enabled: false,
        result,
    };
    client.answer(answer(Err(refused())));
    let failed = OwnUpdateState::Failed(refused());
    assert_eq!(client.presence(), (true, failed));
    assert_eq!(client.act(hide()).len(), 1);
    client.answer(answer(Ok(())));
    assert_eq!(client.presence(), (false, OwnUpdateState::Idle));

    client.event(json!({
        "type": "user_settings", "op": "update", "property": "presence_enabled", "value": true
    }));
    assert_eq!(client.presence(), (true, OwnUpdateState::Idle));
    Ok(())
}

#[test]
fn offline_changes_fail_at_once_and_send_nothing() -> TestResult {
    let mut client = Client::new(json!({"9": {"status_text": "lunch"}}))?;
    client
        .0
        .run(ModelInput::ConnectionChanged(ConnectionChanged {
            account: id(),
            state: ConnectionState::Offline,
        }));
    assert!(client.act(UiAction::SetPresenceEnabled(false)).is_empty());
    assert!(client.act(UiAction::SetStatus(status("away"))).is_empty());
    let offline = OwnUpdateError::Offline;
    assert_eq!(
        client.presence(),
        (true, OwnUpdateState::Failed(offline.clone()))
    );
    assert_eq!(
        client.own(),
        (status("lunch"), OwnUpdateState::Failed(offline))
    );
    Ok(())
}

#[test]
fn a_registration_ends_the_wait_for_an_answer() -> TestResult {
    let mut client = Client::new(json!({}))?;
    client.act(UiAction::SetStatus(status("mine")));
    client.act(UiAction::SetPresenceEnabled(false));
    client.register(json!({"9": {"status_text": "mine"}}))?;
    assert_eq!(client.own(), (status("mine"), OwnUpdateState::Idle));
    assert_eq!(client.presence(), (true, OwnUpdateState::Idle));
    Ok(())
}
