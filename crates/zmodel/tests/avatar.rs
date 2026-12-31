//! Changing the current user's profile picture.

mod common;

use std::path::PathBuf;

use common::{BaseClient, test_account_id};
use serde_json::{Value, json};
use zmodel::{
    AccountRequest, AccountResponse, AvatarError, AvatarUpdateState, ConnectionState, Effect,
    ModelInput, UiAction, UserId,
};

const ME: u64 = 10;
const FRIEND: u64 = 11;
const UPLOADED: &str = "/user_avatars/2/me.png?version=2";
const GRAVATAR: &str = "https://secure.gravatar.com/avatar/ab?d=identicon&version=3";

/// A connected client whose user has the avatar `avatar`.
fn client(avatar: Value, extra: Value) -> BaseClient {
    let mut client = BaseClient::new(test_account_id(), "https://chat.zune.test", 5_000);
    register(&mut client, avatar, extra);
    client.acct_mut().connection = ConnectionState::Connected;
    client
}

fn register(client: &mut BaseClient, avatar: Value, extra: Value) {
    let mut raw = json!({
        "queue_id": "q", "last_event_id": -1, "zulip_feature_level": 400, "user_id": ME,
        "realm_users": [
            {"user_id": ME, "full_name": "Me", "avatar_url": avatar},
            {"user_id": FRIEND, "full_name": "Friend", "avatar_url": null},
        ],
    });
    if let (Some(raw), Value::Object(extra)) = (raw.as_object_mut(), extra) {
        raw.extend(extra);
    }
    client.register_value(test_account_id(), raw, false);
}

fn avatar(client: &BaseClient, user: u64) -> Option<&str> {
    let user = client.acct().users.get(&UserId(user));
    user.and_then(|u| u.avatar_url.as_deref())
}

fn upload() -> UiAction {
    UiAction::UploadAvatar {
        account: test_account_id(),
        path: picked(),
    }
}

fn picked() -> PathBuf {
    PathBuf::from("/home/me/holiday-secret.png")
}

fn answer(client: &mut BaseClient, result: Result<Option<&str>, AvatarError>) {
    let effects = client.run(ModelInput::Response {
        account: test_account_id(),
        response: AccountResponse::AvatarUpdated {
            result: result.map(|url| url.map(str::to_owned)),
        },
    });
    assert!(effects.is_empty(), "{effects:?}");
}

fn avatar_event(client: &mut BaseClient, user: u64, url: &str) {
    client.event(
        test_account_id(),
        json!({
            "type": "realm_user", "op": "update",
            "person": {"user_id": user, "avatar_url": url, "avatar_source": "U"},
        }),
    );
}

#[test]
fn an_upload_runs_once_and_its_answer_sets_the_picture() {
    let mut client = client(Value::Null, json!({}));
    assert!(!client.acct().has_custom_avatar());
    let effects = client.run(ModelInput::Ui(upload()));
    assert_eq!(
        effects,
        [Effect::UploadAvatar {
            account: test_account_id(),
            path: picked(),
        }]
    );
    assert_eq!(
        client.acct().avatar_update_state,
        AvatarUpdateState::Updating
    );
    // One at a time.
    assert!(client.run(ModelInput::Ui(upload())).is_empty());
    assert!(client.run(ModelInput::Ui(UiAction::ResetAvatar)).is_empty());

    answer(&mut client, Ok(Some(UPLOADED)));
    assert_eq!(client.acct().avatar_update_state, AvatarUpdateState::Idle);
    assert_eq!(avatar(&client, ME), Some(UPLOADED));
    assert!(client.acct().has_custom_avatar());
    let resolved = format!("https://chat.zune.test{UPLOADED}");
    assert!(client.acct().allowed_avatar_urls().contains(&resolved));
}

#[test]
fn a_reset_needs_an_uploaded_picture_and_ends_with_none() {
    for generated in [Value::Null, json!(GRAVATAR), json!("")] {
        let mut client = client(generated, json!({}));
        assert!(client.run(ModelInput::Ui(UiAction::ResetAvatar)).is_empty());
        assert_eq!(client.acct().avatar_update_state, AvatarUpdateState::Idle);
    }

    let mut client = client(json!(UPLOADED), json!({}));
    assert_eq!(
        client.run(ModelInput::Ui(UiAction::ResetAvatar)),
        [Effect::Request {
            account: test_account_id(),
            request: AccountRequest::ResetAvatar,
        }]
    );
    answer(&mut client, Ok(Some(GRAVATAR)));
    assert_eq!(client.acct().avatar_update_state, AvatarUpdateState::Idle);
    assert_eq!(avatar(&client, ME), None);
    assert!(!client.acct().has_custom_avatar());
}

#[test]
fn a_failure_keeps_the_picture_and_the_next_change_clears_it() {
    let mut client = client(json!(UPLOADED), json!({}));
    client.run(ModelInput::Ui(upload()));
    let effects = client.run(ModelInput::AvatarUpdated {
        account: test_account_id(),
        result: Err(AvatarError::TooLarge),
    });
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(
        client.acct().avatar_update_state,
        AvatarUpdateState::Failed(AvatarError::TooLarge)
    );
    assert_eq!(avatar(&client, ME), Some(UPLOADED));
    assert_eq!(client.run(ModelInput::Ui(upload())).len(), 1);
    assert_eq!(
        client.acct().avatar_update_state,
        AvatarUpdateState::Updating
    );
}

#[test]
fn nothing_starts_offline_or_where_the_organization_forbids_it() {
    let mut client = client(json!(UPLOADED), json!({}));
    client.acct_mut().connection = ConnectionState::Offline;
    for action in [upload(), UiAction::ResetAvatar] {
        client.acct_mut().avatar_update_state = AvatarUpdateState::Idle;
        assert!(client.run(ModelInput::Ui(action)).is_empty());
        assert_eq!(
            client.acct().avatar_update_state,
            AvatarUpdateState::Failed(AvatarError::Offline)
        );
    }

    let disabled = json!({"realm_avatar_changes_disabled": true});
    let mut client = self::client(json!(UPLOADED), disabled);
    assert!(client.acct().avatar_changes_disabled);
    for action in [upload(), UiAction::ResetAvatar] {
        assert!(client.run(ModelInput::Ui(action)).is_empty());
        assert_eq!(client.acct().avatar_update_state, AvatarUpdateState::Idle);
    }
}

#[test]
fn the_organizations_setting_follows_events_and_register() {
    let mut client = client(Value::Null, json!({}));
    assert!(!client.acct().avatar_changes_disabled);
    client.event(
        test_account_id(),
        json!({"type": "realm", "op": "update", "property": "avatar_changes_disabled", "value": true}),
    );
    assert!(client.acct().avatar_changes_disabled);
    client.event(
        test_account_id(),
        json!({"type": "realm", "op": "update_dict", "property": "default",
               "data": {"name": "Zune"}}),
    );
    assert!(client.acct().avatar_changes_disabled, "not in this event");
    client.event(
        test_account_id(),
        json!({"type": "realm", "op": "update_dict", "property": "default",
               "data": {"avatar_changes_disabled": false}}),
    );
    assert!(!client.acct().avatar_changes_disabled);
    client.acct_mut().avatar_changes_disabled = true;
    register(&mut client, Value::Null, json!({}));
    assert!(!client.acct().avatar_changes_disabled);
}

#[test]
fn realm_user_events_change_the_picture_too() {
    let mut client = client(Value::Null, json!({}));
    avatar_event(&mut client, ME, UPLOADED);
    assert_eq!(avatar(&client, ME), Some(UPLOADED));
    // The user's own Gravatar counts as no picture, as it does in `/register`.
    avatar_event(&mut client, ME, GRAVATAR);
    assert_eq!(avatar(&client, ME), None);
    avatar_event(&mut client, FRIEND, GRAVATAR);
    assert_eq!(avatar(&client, FRIEND), Some(GRAVATAR));
}

#[test]
fn debug_output_names_no_file_and_no_url() {
    let account = test_account_id();
    let updated = |result| ModelInput::AvatarUpdated {
        account: test_account_id(),
        result,
    };
    let responded = |result| ModelInput::Response {
        account: test_account_id(),
        response: AccountResponse::AvatarUpdated { result },
    };
    let mut client = client(json!(UPLOADED), json!({}));
    client.run(ModelInput::Ui(upload()));
    for text in [
        format!("{:?}", upload()),
        format!("{:?}", ModelInput::Ui(upload())),
        format!(
            "{:?}",
            Effect::UploadAvatar {
                account,
                path: picked()
            }
        ),
        format!("{:?}", updated(Ok(Some(UPLOADED.to_owned())))),
        format!("{:?}", updated(Err(AvatarError::Unreadable))),
        format!("{:?}", responded(Ok(Some(UPLOADED.to_owned())))),
        format!("{:?}", responded(Err(AvatarError::Unreadable))),
        format!("{:?}", client.acct()),
    ] {
        assert!(
            !text.contains("holiday") && !text.contains("me.png"),
            "{text}"
        );
    }
}
