//! End-to-end log redaction: every sensitive artifact is logged through the same subscriber
//! pipeline `init_redacting_tracing` installs, and none of it may appear in the output.

#![allow(clippy::expect_used)]

use std::fmt;
use std::io::{self, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use tracing::level_filters::LevelFilter;
mod common;

use common::SharedBuf;
use zapi::{
    Anchor, ApiError, ApiKeyResponse, Credentials, ExternalAuthMethod, FlagOp,
    FlagsForNarrowRequest, GetMessagesQuery, MessageDto, NarrowTerm, RawEvent, RawMessageResponse,
    SSO_OTP_BYTES, SecretString, SendMessageRequest, SsoOtp, UpdateMessageRequest, UploadResponse,
    ZulipEvent, build_sso_login_url, encrypt_sso_api_key, parse_sso_callback,
};
use zmodel::{
    AccountId, AccountRequest, AccountResponse, AccountSignedIn, AccountState, ActiveView,
    AllOrgSearch, AppState, ChannelId, ChannelSummary, ConnectionState, ConversationKey,
    CrossOrgHit, DmPreview, DraftKey, DraftText, EditMessageState, Effect, LocalMessageUpdate,
    MessageId, MessageView, ModelInput, OutboxEntry, OutboxState, QueueReset, SendFailure,
    SendState, SidebarChange, UiAction, UserId, UserPresence, UserSummary, parse_search_query,
    reduce,
};
use zplatform::logging::{TRUNCATED, build_redacting_subscriber, make_redacting_writer};
use zstore::{AccountIndexEntry, StoredMessage};

const API_KEY: &str = "abcdEFGH1234ijklMNOP5678qrstUVWX";
const OTP_HEX: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const BASIC: &str = "dXNlckBleGFtcGxlLmNvbTpzZWNyZXQ=";
const BEARER: &str = "tok_9f8e7d6c5b4a.payload-xyz";
const OWNER: &str = "owner@zune.test";
const BODY: &str = "hello secret plan\nline two of the body";

fn capture(f: impl FnOnce()) -> String {
    capture_at(LevelFilter::TRACE, f)
}

fn capture_at(level: LevelFilter, f: impl FnOnce()) -> String {
    let buf = SharedBuf::default();
    let subscriber = build_redacting_subscriber(buf.clone(), level);
    tracing::subscriber::with_default(subscriber, f);
    buf.contents()
}

/// Asserts that `out` holds none of `forbidden`. An empty `out` fails too: the lines were filtered
/// out, so they show nothing about redaction.
fn assert_clean(out: &str, forbidden: &[&str]) {
    assert!(!out.is_empty(), "nothing was logged");
    for f in forbidden {
        assert!(!out.contains(f), "{f:?} leaked in:\n{out}");
    }
}

fn message_dto() -> MessageDto {
    let json = serde_json::json!({
        "id": 42,
        "sender_id": 7,
        "sender_full_name": "Alice Smith",
        "sender_email": "alice.smith@company.co.uk",
        "type": "stream",
        "stream_id": 9,
        "subject": "planning",
        "display_recipient": "general",
        "content": "<p>launch codes: swordfish</p>",
        "timestamp": 1_700_000_000,
        "flags": ["read"],
    });
    serde_json::from_value(json).expect("fixture message parses")
}

#[test]
fn secret_and_message_types_never_reach_the_log() {
    let dto = message_dto();
    let view = MessageView::from_dto(&dto, "https://zune.test").expect("conversation resolves");
    let stored = StoredMessage::from_view(&view, dto.content.clone());
    let credentials = Credentials {
        realm_url: "https://zune.test".parse().expect("url"),
        username: OWNER.to_owned(),
        api_key: SecretString::new(API_KEY),
    };
    let key_response: ApiKeyResponse =
        serde_json::from_value(serde_json::json!({"api_key": API_KEY, "user_id": 7}))
            .expect("api key response parses");
    let send = SendMessageRequest {
        to: zapi::MessageDestination::Channel {
            channel_id: 9,
            topic: "planning".to_owned(),
        },
        content: "send body swordfish".to_owned(),
        queue_id: None,
        local_id: None,
        read_by_sender: None,
        idempotency_key: None,
    };
    let update = UpdateMessageRequest {
        content: Some("edit body swordfish".to_owned()),
        topic: None,
        stream_id: None,
        propagate_mode: None,
        send_notification_to_old_thread: None,
        send_notification_to_new_thread: None,
        prev_content_sha256: None,
    };
    let update_event = ZulipEvent::UpdateMessage {
        message_id: Some(42),
        message_ids: vec![42],
        rendering_only: false,
        stream_id: Some(9),
        new_stream_id: None,
        orig_subject: None,
        subject: None,
        rendered_content: Some("<p>rendered swordfish</p>".to_owned()),
        flags: Some(vec![]),
        edit_timestamp: Some(1_700_000_100),
    };
    let sub_event = ZulipEvent::Submessage {
        message_id: 42,
        sender_id: 7,
        submessage_id: 1,
        msg_type: "widget".to_owned(),
        content: "{\"poll\":\"swordfish\"}".to_owned(),
    };
    let mut fields = serde_json::Map::new();
    fields.insert("email".into(), OWNER.into());
    fields.insert("note".into(), "raw swordfish text".into());
    let raw = RawEvent {
        op: Some("update".to_owned()),
        fields,
    };
    let raw_event = ZulipEvent::Presence(raw.clone());
    let http = ApiError::Http {
        status: 400,
        code: Some("BAD_REQUEST".to_owned()),
        message: format!("Invalid user: {OWNER}"),
    };
    let draft = DraftText("draft swordfish".to_owned());

    let out = capture(|| {
        tracing::info!(target: "piluz", secret = ?SecretString::new(API_KEY), "secret {:?} {}", SecretString::new(API_KEY), SecretString::new(API_KEY));
        tracing::info!(target: "piluz", "credentials {credentials:?} {credentials}");
        tracing::info!(target: "piluz", "api key response {key_response:?}");
        tracing::info!(target: "piluz", "dto {dto:?}");
        tracing::info!(target: "piluz", "view {view:?}");
        tracing::info!(target: "piluz", "stored {stored:?}");
        tracing::info!(target: "piluz", "send {send:?}");
        tracing::info!(target: "piluz", "update {update:?}");
        tracing::info!(target: "piluz", "event {update_event:?}");
        tracing::info!(target: "piluz", "event {sub_event:?}");
        tracing::info!(target: "piluz", "event {raw_event:?}");
        tracing::info!(target: "piluz", "raw {raw:?}");
        tracing::error!(target: "piluz", "error {http:?} / {http}");
        tracing::info!(target: "piluz", "draft {draft:?}");
    });

    assert_clean(
        &out,
        &[
            API_KEY,
            OWNER,
            "alice.smith",
            "Alice Smith",
            "company.co.uk",
            "swordfish",
            "launch codes",
        ],
    );
    assert!(out.contains("[REDACTED]"), "{out}");
}

#[test]
fn m2_events_and_views_never_reach_the_log() {
    let typing_channel: ZulipEvent =
        serde_json::from_value::<zapi::ZulipEventEnvelope>(serde_json::json!({
            "id": 1, "type": "typing", "op": "start", "message_type": "stream",
            "sender": {"user_id": 7, "email": OWNER}, "stream_id": 9, "topic": "planning"
        }))
        .expect("channel typing event parses")
        .event;
    let typing_dm: ZulipEvent =
        serde_json::from_value::<zapi::ZulipEventEnvelope>(serde_json::json!({
            "id": 2, "type": "typing", "op": "start", "message_type": "direct",
            "sender": {"user_id": 7, "email": OWNER},
            "recipients": [
                {"user_id": 7, "email": OWNER},
                {"user_id": 8, "email": "alice.smith@company.co.uk"}
            ]
        }))
        .expect("direct typing event parses")
        .event;
    assert!(matches!(&typing_dm, ZulipEvent::Typing { recipients, .. } if recipients.len() == 2));
    let submessage = ZulipEvent::Submessage {
        message_id: 42,
        sender_id: 7,
        submessage_id: 3,
        msg_type: "widget".to_owned(),
        content: "{\"type\":\"new_option\",\"idx\":1,\"option\":\"swordfish option\"}".to_owned(),
    };
    let flags: ZulipEvent = serde_json::from_value::<zapi::ZulipEventEnvelope>(serde_json::json!({
        "id": 3, "type": "update_message_flags", "op": "remove", "flag": "read",
        "messages": [42], "all": false,
        "message_details": {"42": {"type": "stream", "stream_id": 9,
                                   "topic": "swordfish topic", "mentioned": true}}
    }))
    .expect("flags event parses")
    .event;
    let subscription: ZulipEvent =
        serde_json::from_value::<zapi::ZulipEventEnvelope>(serde_json::json!({
            "id": 4, "type": "subscription", "op": "add",
            "subscriptions": [{"stream_id": 9, "name": "general",
                               "email_address": OWNER, "description": "swordfish channel"}]
        }))
        .expect("subscription event parses")
        .event;
    let local = LocalMessageUpdate {
        message_id: MessageId(42),
        content_html: "<p>edited swordfish</p>".to_owned(),
        plain_text: "edited swordfish".to_owned(),
        last_edit_timestamp: Some(1_700_000_100),
        rendering_only: false,
    };
    let mut dto = message_dto();
    dto.reactions = vec![zapi::ReactionDto {
        emoji_name: "tada".to_owned(),
        emoji_code: "1f389".to_owned(),
        reaction_type: "unicode_emoji".to_owned(),
        user_id: 8,
    }];
    dto.submessages = vec![zapi::SubmessageDto {
        id: 1,
        message_id: 42,
        sender_id: 7,
        msg_type: "widget".to_owned(),
        content: "{\"widget_type\":\"poll\",\"extra_data\":{\"question\":\"swordfish question\",\"options\":[\"swordfish answer\"]}}"
            .to_owned(),
    }];
    dto.last_edit_timestamp = Some(1_700_000_100);
    let view = MessageView::from_dto(&dto, "https://zune.test").expect("conversation resolves");
    assert!(view.widget.is_some());
    assert_eq!(view.reactions.len(), 1);

    let out = capture(|| {
        tracing::info!(target: "piluz", "event {typing_channel:?}");
        tracing::info!(target: "piluz", "event {typing_dm:?}");
        tracing::info!(target: "piluz", "event {submessage:?}");
        tracing::info!(target: "piluz", "event {flags:?}");
        tracing::info!(target: "piluz", "event {subscription:?}");
        tracing::info!(target: "piluz", "local {local:?}");
        tracing::info!(target: "piluz", "view {view:?}");
    });
    assert_clean(
        &out,
        &[
            OWNER,
            "alice.smith",
            "company.co.uk",
            "Alice Smith",
            "swordfish",
            "launch codes",
        ],
    );
    assert!(out.contains("recipient_ids: [7, 8]"), "{out}");
    assert!(out.contains("content_html_len"), "{out}");
    assert!(out.contains("reactions_len: 1"), "{out}");
}

#[test]
fn m3_edits_and_uploads_never_reach_the_log() {
    let raw: RawMessageResponse = serde_json::from_value(serde_json::json!({
        "result": "success", "msg": "", "raw_content": BODY
    }))
    .expect("raw message parses");
    let upload: UploadResponse = serde_json::from_value(serde_json::json!({
        "result": "success", "msg": "",
        "url": "/user_uploads/2/ab/swordfish-payroll.pdf", "filename": "swordfish-payroll.pdf"
    }))
    .expect("upload response parses");
    let editing = EditMessageState {
        message_id: MessageId(42),
        loading: false,
        loaded: true,
        saving: true,
        content: DraftText(BODY.to_owned()),
        error: Some("swordfish error detail".to_owned()),
    };
    let account = AccountId("acct-1".to_owned());
    let loaded = ModelInput::Response {
        account: account.clone(),
        response: AccountResponse::RawMessageLoaded {
            message_id: MessageId(42),
            result: Ok(BODY.to_owned()),
        },
    };
    let uploaded = ModelInput::FileUploaded {
        account: account.clone(),
        key: DraftKey::NewTopic {
            channel_id: ChannelId(9),
        },
        filename: "swordfish-payroll.pdf".to_owned(),
        result: Ok("/user_uploads/2/ab/swordfish-payroll.pdf".to_owned()),
    };
    let edit = Effect::Request {
        account,
        request: AccountRequest::EditMessage {
            message_id: MessageId(42),
            request: UpdateMessageRequest {
                content: Some(BODY.to_owned()),
                ..Default::default()
            },
        },
    };

    let out = capture(|| {
        tracing::info!(target: "piluz", "raw {raw:?}");
        tracing::info!(target: "piluz", "upload {upload:?}");
        tracing::info!(target: "piluz", "editing {editing:?}");
        tracing::info!(target: "piluz", "input {loaded:?}");
        tracing::info!(target: "piluz", "input {uploaded:?}");
        tracing::info!(target: "piluz", "effect {edit:?}");
    });
    assert_clean(
        &out,
        &[
            "secret plan",
            "line two",
            "swordfish",
            "payroll",
            "user_uploads",
        ],
    );
    assert!(out.contains("raw_content_len"), "{out}");
    assert!(out.contains("has_filename: true"), "{out}");
    assert!(out.contains("has_error: true"), "{out}");
    assert!(out.contains("filename_len"), "{out}");
    assert!(out.contains("has_content: true"), "{out}");
}

#[test]
fn the_text_of_a_running_send_never_reaches_the_log() {
    let send_state = SendState::Sending {
        key: DraftKey::NewTopic {
            channel_id: ChannelId(3),
        },
        body: BODY.to_owned(),
        to: ConversationKey::channel_topic(ChannelId(3), "swordfish topic"),
    };
    let mut acct = AccountState::new(AccountId("acct-1".to_owned()), "https://zune.test");
    acct.send_state = send_state.clone();
    let forbidden = ["secret plan", "line two"];
    // The type itself must not print the text; the log scrubber is a second layer.
    assert_clean(&format!("{send_state:?}"), &forbidden);
    assert_clean(&format!("{send_state:#?}"), &forbidden);
    assert_clean(&format!("{send_state:?} {send_state:#?}"), &["swordfish"]);
    assert_clean(&format!("{acct:?}"), &forbidden);

    let out = capture(|| {
        tracing::info!(target: "piluz", "sending {send_state:?}");
        tracing::info!(target: "piluz", state = ?send_state, "sending");
        tracing::info!(target: "piluz", "account {acct:?}");
    });
    assert_clean(&out, &forbidden);
    assert!(out.contains("body_len"), "{out}");
}

/// A submitted message through the model: the actions, the entry in each state, the effects that
/// save, send, and look for it, and the row that shows it.
#[test]
fn queued_messages_never_reach_the_log() {
    const KEY: &str = "4c1b6d2e-7a51-4c5e-9d4f-0b8f3b2a6c11";
    let account = AccountId("acct-1".to_owned());
    let conversation = ConversationKey::channel_topic(ChannelId(3), "swordfish topic");
    let entry = OutboxEntry {
        seq: 1,
        local_id: "local-1".to_owned(),
        idempotency_key: KEY.to_owned(),
        draft_key: DraftKey::Conversation(conversation.clone()),
        conversation: conversation.clone(),
        body: BODY.to_owned(),
        created_at: 1_700_000_000,
        state: OutboxState::Unconfirmed,
        sent_at: Some(1_700_000_000),
        keyed: true,
        after_id: None,
        attempts: 0,
        retry_at_ms: None,
    };
    let mut lines = vec![format!("{entry:?} {entry:#?}")];
    for feature_level in [382, 529] {
        let mut acct = AccountState::new(account.clone(), "https://zune.test");
        acct.connection = ConnectionState::Connected;
        acct.feature_level = feature_level;
        let mut state = AppState {
            accounts: vec![acct],
            active_account: Some(account.clone()),
            now_ms: 0,
            unix_secs: 1_700_000_100,
        };
        let loaded = ModelInput::OutboxLoaded {
            account: account.clone(),
            entries: vec![entry.clone()],
        };
        lines.push(format!("{loaded:?}"));
        // Sent again with its key, or looked for.
        let effects = reduce(&mut state, loaded);
        assert!(!effects.is_empty(), "level {feature_level}");
        lines.push(format!("{effects:?}"));
        let failed = SendFailure::Refused {
            error: "HTTP 400".to_owned(),
        };
        lines.push(format!("{failed:?}"));
        lines.push(format!("{state:?}"));
        state.accounts[0].active_conversation = Some(conversation.clone());
        let view = zui::PiluzViewState::from_app_state(&state);
        assert_eq!(view.conversation.outbox.len(), 1);
        lines.push(format!("{:?}", view.conversation.outbox));
    }
    let request = SendMessageRequest {
        to: zapi::MessageDestination::Channel {
            channel_id: 3,
            topic: "swordfish topic".to_owned(),
        },
        content: BODY.to_owned(),
        queue_id: None,
        local_id: None,
        read_by_sender: None,
        idempotency_key: Some(KEY.to_owned()),
    };
    lines.push(format!("{request:?} {request:#?}"));

    // The types themselves must not print these; the log scrubber is a second layer.
    let forbidden = ["secret plan", "line two", "swordfish", KEY];
    for line in &lines {
        assert_clean(line, &forbidden);
    }
    let out = capture(|| {
        for line in &lines {
            tracing::info!(target: "piluz", "outbox {line}");
        }
    });
    assert_clean(&out, &forbidden);
    assert!(out.contains("has_idempotency_key: true"), "{out}");
}

#[test]
fn notification_replies_never_reach_the_log() {
    let link = "piluz://conversation/acct-1/channel/9/topic/swordfish%20launch";
    let reply = zplatform::NotificationReply {
        deep_link: link.to_owned(),
        text: BODY.to_owned(),
    };
    let request = zplatform::NotificationRequest {
        title: "#general › swordfish launch".to_owned(),
        body: "New message from Alice Smith".to_owned(),
        deep_link: Some(link.to_owned()),
        tag: Some(link.to_owned()),
        reply_label: Some("Reply".to_owned()),
    };
    let conversation = ConversationKey::channel_topic(ChannelId(9), "swordfish launch");
    let command = zsync::SyncCommand::Request(AccountRequest::SendReply {
        conversation: conversation.clone(),
        request: SendMessageRequest {
            to: zapi::MessageDestination::Channel {
                channel_id: 9,
                topic: "swordfish launch".to_owned(),
            },
            content: BODY.to_owned(),
            queue_id: None,
            local_id: None,
            read_by_sender: None,
            idempotency_key: None,
        },
    });
    let finished = zsync::SyncSignal::Response(AccountResponse::ReplyFinished {
        conversation,
        result: Err("HTTP 400".to_owned()),
    });
    let forbidden = [
        "swordfish",
        "secret plan",
        "line two",
        "Alice Smith",
        "piluz://",
        "acct-1",
    ];
    assert_debug_and_log_clean(&reply, &forbidden, "[REDACTED]");
    assert_debug_and_log_clean(&request, &forbidden, "has_deep_link: true");
    assert_debug_and_log_clean(&command, &forbidden, "content_len");
    assert_debug_and_log_clean(&finished, &forbidden, "HTTP 400");
}

#[test]
fn m4_searches_and_widget_writes_never_reach_the_log() {
    let query = format!("swordfish sender:{OWNER} \"launch codes\"");
    let account = AccountId("acct-1".to_owned());
    let mut acct = AccountState::new(account.clone(), "https://zune.test");
    acct.user_id = Some(zmodel::UserId(1));
    acct.connection = ConnectionState::Connected;
    let parsed = parse_search_query(&query, &acct);
    assert!(
        parsed
            .terms
            .contains(&NarrowTerm::sender_email(OWNER.to_owned())),
        "{:?}",
        parsed.terms
    );
    let mut state = AppState {
        accounts: vec![acct],
        active_account: Some(account.clone()),
        now_ms: 0,
        unix_secs: 0,
    };
    let search_fx = reduce(&mut state, ModelInput::Ui(UiAction::Search(query.clone())));
    assert!(matches!(
        search_fx.as_slice(),
        [Effect::Request {
            request: AccountRequest::FetchFeed { .. },
            ..
        }]
    ));
    if let Some(a) = state.accounts.first_mut() {
        a.connection = ConnectionState::Offline;
    }
    let local_fx = reduce(&mut state, ModelInput::Ui(UiAction::Search(query.clone())));
    assert!(matches!(local_fx.as_slice(), [Effect::SearchLocal { .. }]));

    let view = ActiveView::Search {
        query: query.clone(),
    };
    let search = AllOrgSearch {
        viewer: account.clone(),
        query: query.clone(),
        generation: 3,
    };
    let inputs = [
        ModelInput::Ui(UiAction::Search(query.clone())),
        ModelInput::Ui(UiAction::OpenView(view.clone())),
        ModelInput::Ui(UiAction::SearchAllOrganizations(query.clone())),
        ModelInput::Ui(UiAction::OpenView(ActiveView::AllOrganizationsSearch {
            query: query.clone(),
        })),
        ModelInput::Ui(UiAction::PollVote {
            message_id: MessageId(42),
            option_key: "swordfish-key".to_owned(),
        }),
        ModelInput::Ui(UiAction::PollAddOption {
            message_id: MessageId(42),
            option_text: "swordfish option".to_owned(),
        }),
        ModelInput::Ui(UiAction::TodoToggleTask {
            message_id: MessageId(42),
            task_key: "swordfish-task".to_owned(),
        }),
        ModelInput::Ui(UiAction::TodoAddTask {
            message_id: MessageId(42),
            task: "swordfish task".to_owned(),
            desc: "launch codes desc".to_owned(),
        }),
        ModelInput::Response {
            account: account.clone(),
            response: AccountResponse::FeedLoaded {
                view: view.clone(),
                generation: 1,
                messages: vec![message_dto()],
                found_oldest: true,
                found_newest: true,
            },
        },
        ModelInput::LocalSearchLoaded {
            account: account.clone(),
            query: query.clone(),
            messages: Vec::new(),
        },
        ModelInput::Response {
            account: account.clone(),
            response: AccountResponse::AllOrgSearchFetched {
                search: search.clone(),
                messages: vec![message_dto()],
            },
        },
        ModelInput::Response {
            account: account.clone(),
            response: AccountResponse::AllOrgSearchFetchFailed {
                search: search.clone(),
                error: "HTTP 500".to_owned(),
            },
        },
        ModelInput::AllOrganizationsSearchLoaded {
            search: search.clone(),
            reread: vec![(account.clone(), MessageId(42))],
            hits: vec![CrossOrgHit {
                account_id: account.clone(),
                message: MessageView::from_dto(&message_dto(), "https://zune.test")
                    .expect("conversation resolves"),
            }],
            skipped_accounts: vec![account.clone()],
        },
    ];
    let effects = [
        Effect::Request {
            account: account.clone(),
            request: AccountRequest::FetchFeed {
                view,
                generation: 1,
                query: GetMessagesQuery::newest(parsed.terms.clone(), 50),
            },
        },
        Effect::SearchLocal {
            account: account.clone(),
            query: query.clone(),
        },
        Effect::SearchAllOrganizations {
            search: search.clone(),
            reread: vec![(account.clone(), MessageId(42))],
        },
        Effect::Request {
            account: account.clone(),
            request: AccountRequest::FetchAllOrgSearch {
                search: search.clone(),
                query: GetMessagesQuery::newest(parsed.terms.clone(), 200),
            },
        },
        Effect::SetConversationFoundOldest {
            account: account.clone(),
            conversation: ConversationKey::channel_topic(ChannelId(9), "swordfish"),
            oldest_message_id: Some(MessageId(42)),
        },
        Effect::Request {
            account: account.clone(),
            request: AccountRequest::MarkFlagsForNarrow {
                message_ids: Vec::new(),
                request: FlagsForNarrowRequest {
                    anchor: Anchor::Oldest,
                    include_anchor: true,
                    num_before: 0,
                    num_after: 10,
                    narrow: parsed.terms.clone(),
                    op: FlagOp::Add,
                    flag: "read".to_owned(),
                },
            },
        },
        Effect::Request {
            account: account.clone(),
            request: AccountRequest::PostSubmessage {
                message_id: MessageId(42),
                msg_type: "widget".to_owned(),
                content: r#"{"type":"new_task","key":0,"task":"swordfish","desc":"launch codes","completed":false}"#
                    .to_owned(),
            },
        },
    ];
    let forbidden = ["swordfish", "launch codes", OWNER];

    // The types themselves must not print the text; the log scrubber is a second layer.
    let mut direct = vec![
        format!("{parsed:?}"),
        format!("{:?}", parsed.terms),
        format!("{search_fx:?}"),
        format!("{local_fx:?}"),
        format!("{:?}", state.accounts),
    ];
    direct.extend(inputs.iter().map(|i| format!("{i:?}")));
    direct.extend(effects.iter().map(|e| format!("{e:?}")));
    for shown in &direct {
        assert_clean(shown, &forbidden);
    }

    let out = capture(|| {
        tracing::info!(target: "piluz", "parsed {parsed:?}");
        tracing::info!(target: "piluz", "terms {:?}", parsed.terms);
        tracing::info!(target: "piluz", "effects {search_fx:?} {local_fx:?}");
        tracing::info!(target: "piluz", "state {:?}", state.accounts);
        for input in &inputs {
            tracing::info!(target: "piluz", "input {input:?}");
        }
        for effect in &effects {
            tracing::info!(target: "piluz", "effect {effect:?}");
        }
    });
    assert_clean(&out, &forbidden);
    assert!(out.contains("query_len"), "{out}");
    assert!(out.contains("fts_query_len"), "{out}");
    assert!(out.contains("narrow_len"), "{out}");
    assert!(out.contains("content_len"), "{out}");
    assert!(out.contains("option_text_len"), "{out}");
    assert!(out.contains("operand_len"), "{out}");
}

#[test]
fn all_organizations_search_commands_and_answers_never_reach_the_log()
-> Result<(), serde_json::Error> {
    let search = AllOrgSearch {
        viewer: AccountId("acct-1".to_owned()),
        query: "swordfish channel:launch".to_owned(),
        generation: 3,
    };
    let terms = vec![
        NarrowTerm::channel(3),
        NarrowTerm::topic("launch"),
        NarrowTerm::search("swordfish"),
    ];
    let dto: MessageDto = serde_json::from_value(serde_json::json!({
        "id": 42, "sender_id": 7, "sender_full_name": "Alice Smith", "type": "stream",
        "stream_id": 3, "display_recipient": "launch", "subject": "swordfish",
        "content": "<p>launch codes: swordfish</p>", "timestamp": 1_700_000_000, "flags": []
    }))?;
    let mut response: zapi::GetMessagesResponse =
        serde_json::from_value(serde_json::json!({"messages": []}))?;
    response.messages.push(dto);
    let forbidden = ["swordfish", "launch", "Alice"];
    assert_debug_and_log_clean(&search, &forbidden, "query_len: 24");
    let command = zsync::SyncCommand::Request(AccountRequest::FetchAllOrgSearch {
        search: search.clone(),
        query: GetMessagesQuery::newest(terms, 200),
    });
    assert_debug_and_log_clean(&command, &forbidden, "narrow_len: 3");
    let fetched = zsync::SyncSignal::Response(AccountResponse::AllOrgSearchFetched {
        search: search.clone(),
        messages: response.messages,
    });
    assert_debug_and_log_clean(&fetched, &forbidden, "messages: 1");
    let failed = zsync::SyncSignal::Response(AccountResponse::AllOrgSearchFetchFailed {
        search,
        error: "HTTP 500".to_owned(),
    });
    assert_debug_and_log_clean(&failed, &forbidden, "query_len: 24");
    Ok(())
}

#[test]
fn m5_sso_otp_and_callbacks_never_reach_the_log() {
    let mut pad = [0u8; SSO_OTP_BYTES];
    for (byte, pair) in pad.iter_mut().zip(OTP_HEX.as_bytes().as_chunks::<2>().0) {
        let pair = std::str::from_utf8(pair).expect("ascii");
        *byte = u8::from_str_radix(pair, 16).expect("hex");
    }
    let otp = SsoOtp::from_bytes(pad);
    assert_eq!(otp.to_hex().expose_secret(), OTP_HEX);
    let encrypted = encrypt_sso_api_key(API_KEY, &otp).expect("valid key");
    let realm = url::Url::parse("https://zune.test/").expect("realm");
    let method = ExternalAuthMethod {
        name: "saml:okta".to_owned(),
        display_name: "Okta".to_owned(),
        display_icon: None,
        login_url: "/accounts/login/social/saml/okta".to_owned(),
        signup_url: "/accounts/register/social/saml/okta".to_owned(),
    };
    let login_url = build_sso_login_url(&realm, &method, &otp).expect("login URL");
    assert!(login_url.as_str().contains(OTP_HEX));
    let raw_callback = format!(
        "zulip://login?otp_encrypted_api_key={encrypted}&email=owner%40zune.test&user_id=7&realm=https%3A%2F%2Fzune.test"
    );
    let callback = parse_sso_callback(&raw_callback, &realm, &otp).expect("callback");
    assert_eq!(callback.api_key.expose_secret(), API_KEY);
    assert_eq!(callback.email, OWNER);
    let wrong = SsoOtp::from_bytes([0xff; SSO_OTP_BYTES]);
    let rejected = parse_sso_callback(&raw_callback, &realm, &wrong).expect_err("wrong pad");

    let out = capture(|| {
        tracing::info!(target: "piluz", ?otp, "generated SSO pad");
        tracing::info!(target: "piluz", "pad {otp:?} / {otp:#?}");
        tracing::info!(target: "piluz", ?callback, "SSO callback accepted");
        tracing::info!(target: "piluz", "callback {callback:?} / {callback:#?}");
        tracing::info!(target: "piluz", "opening {login_url}");
        tracing::info!(target: "piluz", url = %login_url, "opening browser");
        tracing::info!(target: "piluz", url = ?login_url, "opening browser (debug)");
        tracing::info!(target: "piluz", "deep link {raw_callback}");
        tracing::info!(target: "piluz", link = %raw_callback, "deep link received");
        tracing::info!(target: "piluz", link = ?raw_callback, "deep link received (debug)");
        tracing::warn!(target: "piluz", error = %rejected, "SSO callback rejected");
        tracing::warn!(target: "piluz", "SSO callback rejected: {rejected:?}");
    });
    assert_clean(
        &out,
        &[
            OTP_HEX,
            &encrypted,
            API_KEY,
            OWNER,
            "owner%40zune.test",
            "mobile_flow_otp=0123",
        ],
    );
    assert!(out.contains("user_id"), "{out}");
}

#[test]
fn structured_fields_are_redacted_by_name() {
    let text = BODY.to_owned();
    let out = capture(|| {
        tracing::info!(target: "piluz", body = %text, "sending");
        tracing::debug!(target: "piluz", content = %text, "editing");
        tracing::error!(target: "piluz", email = ?OWNER, "login failed");
        tracing::info!(target: "piluz", api_key = ?API_KEY, "key stored");
        tracing::info!(target: "piluz", authorization = ?format!("Basic {BASIC}"), "request");
        tracing::info!(target: "piluz", draft = %text, "saving draft");
        tracing::info!(target: "piluz", Body = %text, queue_id = "1517975029:0", "mixed case name");
    });
    assert_clean(
        &out,
        &["hello", "secret plan", "line two", OWNER, API_KEY, BASIC],
    );
    assert!(out.contains("body=[REDACTED]"), "{out}");
    assert!(out.contains("queue_id=\"1517975029:0\""), "{out}");
}

#[test]
fn raw_log_messages_are_scrubbed() {
    let out = capture(|| {
        tracing::info!(target: "piluz", "Authorization: Basic {BASIC}");
        tracing::info!(target: "piluz", "header was Basic {BASIC} for the request");
        tracing::info!(target: "piluz", "header was Bearer {BEARER} for the request");
        tracing::info!(target: "piluz", "GET /user_uploads/1/a.png?api_key={API_KEY}&size=2");
        tracing::info!(
            target: "piluz",
            "opened zulip://login?otp_encrypted_api_key={OTP_HEX}&email=owner%40zune.test&user_id=1&realm=https%3A%2F%2Fzune.test"
        );
        tracing::info!(target: "piluz", "mail from alice.smith+tag@company.co.uk today");
        tracing::info!(target: "piluz", "mail from josé@exämple.com and josé@büro.de today");
        tracing::info!(target: "piluz", "bare key {API_KEY} here");
        tracing::info!(target: "piluz", "bare otp {OTP_HEX} here");
    });
    assert_clean(
        &out,
        &[
            BASIC,
            BEARER,
            API_KEY,
            OTP_HEX,
            "owner%40zune.test",
            "alice.smith",
            "company.co.uk",
            "josé",
            "exämple",
            "büro",
        ],
    );
    assert!(out.contains("size=2"), "{out}");
    assert!(out.contains("user_id=[REDACTED]"), "{out}");
    assert!(out.contains("realm=[REDACTED]"), "{out}");
    assert!(out.contains("[REDACTED_EMAIL]"), "{out}");
}

#[test]
fn bare_keys_without_digits_or_next_to_other_text_are_redacted() {
    let letters = "abcdefghijklmnopqrstuvwxyzABCDEF";
    let out = capture(|| {
        tracing::info!(target: "piluz", "bare key {letters} here");
        tracing::info!(target: "piluz", note = letters, "field");
        tracing::info!(target: "piluz", "joined id7{API_KEY} here");
    });
    assert_clean(&out, &[letters, API_KEY]);
    assert_eq!(out.matches("[REDACTED]").count(), 3, "{out}");
}

#[test]
fn a_body_split_at_the_64_kib_cap_never_reaches_the_log() -> io::Result<()> {
    const CAP: usize = 64 * 1024;
    let mut writer = make_redacting_writer(Vec::new());
    writer.write_all(&b"pad ".repeat(CAP / 4 - 4))?;
    // The cap falls after "content=hello se".
    writer.write_all(b"content=hello secret plan")?;
    writer.write_all(b" and more of the plan ")?;
    writer.write_all(format!("{API_KEY} {OWNER}\nnext line\n").as_bytes())?;
    let out = String::from_utf8_lossy(&writer.into_inner()?).into_owned();
    assert_clean(&out, &["hello", "secret", "plan", API_KEY, OWNER]);
    let tail = out.trim_start_matches("pad ");
    assert_eq!(tail, format!("content=[REDACTED]{TRUNCATED}\nnext line\n"));
    Ok(())
}

#[test]
fn operational_logs_stay_readable() {
    let out = capture(|| {
        tracing::info!(target: "piluz", feature_level = 277, queue_id = "1517975029:0", "registered");
        tracing::info!(target: "piluz", "response content-type: application/json");
        tracing::info!(target: "piluz", "ping @mention and a@b");
    });
    for readable in [
        "feature_level=277",
        "queue_id=\"1517975029:0\"",
        "content-type: application/json",
        "@mention",
        "a@b",
    ] {
        assert!(out.contains(readable), "{readable:?} missing from:\n{out}");
    }
}

#[test]
fn audit_bypasses_are_redacted() {
    let escaped_json = format!(
        "{:?}",
        format!("{{\"api_key\": \"{API_KEY}\", \"note\": \"ok\"}}")
    );
    let out = capture(|| {
        tracing::info!(target: "piluz", "GET https://zune.test/user_uploads/temporary/TMPTOKEN42abc/a.png");
        tracing::info!(target: "piluz", "GET /user_uploads/1/a.png?sig=SIGVALUE1&x=1");
        tracing::info!(target: "piluz", "redirect signature=SIGVALUE2 access_token=ACCESSTOK3");
        tracing::info!(target: "piluz", "payload {escaped_json}");
        tracing::info!(target: "piluz", "Cookie: session=COOKIEONE; csrftoken=COOKIETWO");
        tracing::info!(target: "piluz", "Authorization: Digest username=\"u\", response=\"DIGESTRESP\"");
        tracing::info!(target: "piluz", "authorization: Token TOKENAUTH9");
        tracing::info!(target: "piluz", sender_email = "alice.smith@company.co.uk", "structured");
        tracing::info!(target: "piluz", user_api_key = API_KEY, "structured");
        tracing::info!(target: "piluz", "raw sender_email=SENDERMAIL user_api_key=USERKEY7");
        tracing::info!(target: "piluz", "edit content={BODY}");
        tracing::info!(target: "piluz", "mail to owner@example.xn--p1ai today");
        tracing::info!(target: "piluz", "cache prefix_{API_KEY}");
        tracing::info!(target: "piluz", note = %format!("content={BODY}"), "field");
    });
    assert_clean(
        &out,
        &[
            "TMPTOKEN42abc",
            "SIGVALUE1",
            "SIGVALUE2",
            "ACCESSTOK3",
            API_KEY,
            "COOKIEONE",
            "COOKIETWO",
            "DIGESTRESP",
            "TOKENAUTH9",
            "alice.smith",
            "SENDERMAIL",
            "USERKEY7",
            "hello",
            "secret plan",
            "line two",
            "xn--p1ai",
        ],
    );
    for kept in [
        "x=1",
        "\\\"note\\\": \\\"ok\\\"",
        "/user_uploads/temporary/[REDACTED]/a.png",
        "Cookie: [REDACTED]\n",
    ] {
        assert!(out.contains(kept), "{kept:?} missing from:\n{out}");
    }
    assert!(!out.contains("[REDACTED]]"), "double redaction in:\n{out}");
}

#[test]
fn escaped_quote_in_debug_json_does_not_end_the_value() {
    let escaped = format!("{:?}", r#"{"password": "abc\"TAIL", "note": "ok"}"#);
    let out = capture(|| tracing::info!(target: "piluz", "request {escaped}"));
    assert_clean(&out, &["abc", "TAIL"]);
    assert!(out.contains(r#"\"note\": \"ok\""#), "{out}");
}

#[test]
fn fetched_history_never_names_its_topic() {
    let conversation = ConversationKey::channel_topic(ChannelId(5), "swordfish plans");
    let loaded = zsync::SyncSignal::Response(AccountResponse::HistoryLoaded {
        conversation: conversation.clone(),
        before_id: Some(MessageId(42)),
        messages: Vec::new(),
        found_oldest: true,
        found_newest: false,
    });
    let failed = zsync::SyncSignal::Response(AccountResponse::HistoryFailed {
        conversation,
        before_id: Some(MessageId(42)),
        error: "HTTP 500".to_owned(),
    });
    // Checked before the log pipeline too, so its scrubbing cannot hide a leak.
    for signal in [loaded, failed] {
        let direct = format!("{signal:?}");
        let out = capture(|| tracing::info!(target: "piluz", "signal {signal:?}"));
        for shown in [&direct, &out] {
            assert_clean(shown, &["swordfish"]);
            assert!(shown.contains("topic_len: 15"), "{shown}");
            assert!(shown.contains("MessageId(42)"), "{shown}");
        }
    }
}

#[test]
fn public_media_urls_never_reach_the_log() {
    let command = zsync::SyncCommand::FetchPublicMedia {
        url: "https://cdn.zune.test/emoji/swordfish.png?sig=SIGVALUE1".to_owned(),
    };
    let signal = zsync::SyncSignal::MediaFetched {
        url: "https://cdn.zune.test/emoji/swordfish.png?sig=SIGVALUE1".to_owned(),
        result: Ok(b"swordfish pixels".to_vec()),
    };
    // Checked before the log pipeline too, so its scrubbing cannot hide a leak.
    assert_eq!(format!("{command:?}"), "FetchPublicMedia { .. }");
    let forbidden = ["cdn.zune.test", "swordfish", "SIGVALUE1", "https://"];
    assert_clean(&format!("{command:?} {signal:?}"), &forbidden);
    let out = capture(|| {
        tracing::info!(target: "piluz", "command {command:?}");
        tracing::info!(target: "piluz", "signal {signal:?}");
    });
    assert_clean(&out, &forbidden);
    assert!(out.contains("FetchPublicMedia"), "{out}");
}

/// Checks `Debug` before the log pipeline too, so its scrubbing cannot hide a leak.
fn assert_debug_and_log_clean(value: &dyn std::fmt::Debug, forbidden: &[&str], shown: &str) {
    let direct = format!("{value:?}");
    let out = capture(|| tracing::info!(target: "piluz", "value {value:?}"));
    for text in [&direct, &out] {
        assert_clean(text, forbidden);
        assert!(text.contains(shown), "{shown:?} missing: {text}");
    }
}

#[test]
fn dm_previews_and_recent_dms_never_reach_the_log() -> Result<(), serde_json::Error> {
    let account = AccountId("acct-1".to_owned());
    let mut raw = serde_json::json!({
        "id": 42, "sender_id": 7, "sender_full_name": "Alice Smith",
        "sender_email": "alice.smith@company.co.uk", "type": "private",
        "display_recipient": [{"id": 7, "full_name": "Alice Smith"}], "subject": "",
        "content": "<p>launch codes: swordfish</p>", "timestamp": 1_700_000_000, "flags": []
    });
    raw["avatar_url"] = serde_json::json!("/user_avatars/2/a1b2c3.png");
    let dto: MessageDto = serde_json::from_value(raw)?;
    let view = MessageView::from_dto(&dto, "https://zune.test").expect("conversation resolves");
    let preview = DmPreview::from(&view);
    assert_eq!(preview.preview_text, "launch codes: swordfish");
    let forbidden = ["swordfish", "launch", "Alice", "company", "user_avatars"];
    assert_debug_and_log_clean(&preview, &forbidden, "MessageId(42)");

    let mut acct = AccountState::new(account.clone(), "https://zune.test");
    acct.apply_dm_preview(&view.conversation, preview);
    assert!(acct.dm_conversations[0].preview.is_some());
    assert_debug_and_log_clean(&acct.dm_conversations, &forbidden, "MessageId(42)");

    let loaded = ModelInput::Response {
        account: account.clone(),
        response: AccountResponse::RecentDmsLoaded {
            messages: vec![dto.clone()],
        },
    };
    assert_debug_and_log_clean(&loaded, &forbidden, "messages: 1");
    let signal = zsync::SyncSignal::Response(AccountResponse::RecentDmsLoaded {
        messages: vec![dto],
    });
    assert_debug_and_log_clean(&signal, &forbidden, "RecentDmsLoaded");

    let query = GetMessagesQuery::newest(
        vec![NarrowTerm::is("dm"), NarrowTerm::search("swordfish")],
        100,
    );
    let command = zsync::SyncCommand::Request(AccountRequest::FetchRecentDms {
        query: query.clone(),
    });
    assert_debug_and_log_clean(&command, &forbidden, "FetchRecentDms");
    let effect = Effect::Request {
        account,
        request: AccountRequest::FetchRecentDms { query },
    };
    assert_debug_and_log_clean(&effect, &forbidden, "narrow_len: 2");
    Ok(())
}

#[test]
fn avatar_urls_never_reach_the_log() -> Result<(), serde_json::Error> {
    const AVATAR: &str = "https://avatars.zune.test/user_avatars/2/a1b2c3.png?sig=SIGVALUE1";
    let forbidden = ["avatars.zune.test", "a1b2c3", "SIGVALUE1", "https://"];
    let user = UserSummary {
        id: UserId(7),
        full_name: "Alice Smith".to_owned(),
        is_bot: false,
        is_active: true,
        avatar_url: Some(AVATAR.to_owned()),
    };
    assert_debug_and_log_clean(&user, &forbidden, "has_avatar: true");
    let dto: zapi::UserDto = serde_json::from_value(serde_json::json!({
        "user_id": 7, "full_name": "Alice Smith", "avatar_url": AVATAR
    }))?;
    assert_debug_and_log_clean(&dto, &forbidden, "has_avatar: true");
    let update: ZulipEvent = serde_json::from_value(serde_json::json!({
        "type": "realm_user", "op": "update", "person": {"user_id": 7, "avatar_url": AVATAR}
    }))?;
    assert_debug_and_log_clean(&update, &forbidden, "RealmUser");
    let ZulipEvent::RealmUser(raw) = update else {
        panic!("not a user event");
    };
    let parsed = raw.parse_realm_user().expect("the update parses");
    assert_debug_and_log_clean(&parsed, &forbidden, "has_avatar: Some(true)");
    let fetch = Effect::FetchMedia {
        account: AccountId("acct-1".to_owned()),
        url: AVATAR.to_owned(),
    };
    assert_debug_and_log_clean(&fetch, &forbidden, "url_len");
    Ok(())
}

/// Some servers name users by email in presence data. Whole sets of users are printed as a count.
#[test]
fn presence_names_nobody_in_the_log() -> Result<(), serde_json::Error> {
    let emails = ["alice.smith", "company"];
    let forbidden = ["alice.smith", "company", "1700000123"];
    let presences = serde_json::json!({
        "7": {"active_timestamp": 1_700_000_123, "idle_timestamp": 1_700_000_123},
        "alice.smith@company.co.uk": {"active_timestamp": 1_700_000_123}
    });
    for event in [
        serde_json::json!({"type": "presence", "presences": presences}),
        serde_json::json!({
            "type": "presence", "user_id": 7, "email": "alice.smith@company.co.uk",
            "presence": {"website": {"status": "active", "timestamp": 1_700_000_123}}
        }),
    ] {
        let event: ZulipEvent = serde_json::from_value(event)?;
        assert_debug_and_log_clean(&event, &emails, "Presence");
        let ZulipEvent::Presence(raw) = event else {
            panic!("not a presence event");
        };
        let parsed = raw.parse_presence().expect("both forms parse");
        assert_eq!(parsed.entries.len(), 1);
        assert_debug_and_log_clean(&parsed, &emails, "PresenceEvent");
    }

    let response: zapi::UpdatePresenceResponse = serde_json::from_value(serde_json::json!({
        "result": "success", "msg": "", "presences": presences,
        "presence_last_update_id": 5, "server_timestamp": 1_700_000_200.5
    }))?;
    assert_debug_and_log_clean(&response, &forbidden, "presences_len: 2");
    let signal = zsync::SyncSignal::PresenceUpdated { response };
    assert_debug_and_log_clean(&signal, &forbidden, "PresenceUpdated");
    let seen = UserPresence {
        active_timestamp: Some(1_700_000_123),
        idle_timestamp: None,
    };
    let input = ModelInput::PresenceUpdated {
        account: AccountId("acct-1".to_owned()),
        presences: [(UserId(7), seen)].into(),
        server_timestamp: Some(1_700_000_200.5),
    };
    assert_debug_and_log_clean(&input, &forbidden, "presences_len: 1");
    Ok(())
}

#[test]
fn a_status_never_reaches_the_log() -> Result<(), serde_json::Error> {
    let forbidden = ["interview", "secret_emoji", "1f4a3"];
    let dto: zapi::UserStatusDto = serde_json::from_value(serde_json::json!({
        "status_text": "at an interview", "emoji_name": "secret_emoji", "emoji_code": "1f4a3",
        "reaction_type": "unicode_emoji"
    }))?;
    assert_debug_and_log_clean(&dto, &forbidden, "UserStatusDto");
    let event: ZulipEvent = serde_json::from_value(serde_json::json!({
        "type": "user_status", "user_id": 7, "status_text": "at an interview",
        "emoji_name": "secret_emoji", "emoji_code": "1f4a3"
    }))?;
    assert_debug_and_log_clean(&event, &forbidden, "UserStatus");
    let status = zmodel::UserStatus::from(dto);
    assert_debug_and_log_clean(
        &UiAction::SetStatus(status.clone()),
        &forbidden,
        "SetStatus",
    );
    let request = zmodel::AccountRequest::SetStatus {
        status: status.clone(),
    };
    let command = zsync::SyncCommand::Request(request);
    assert_debug_and_log_clean(&command, &forbidden, "SetStatus");
    let response = zmodel::AccountResponse::StatusUpdated {
        status: status.clone(),
        result: Ok(()),
    };
    assert_debug_and_log_clean(&response, &forbidden, "StatusUpdated");
    let mut acct = zmodel::AccountState::new(AccountId("acct-1".to_owned()), "https://z.test");
    acct.status_update = zmodel::OwnUpdateState::Updating(status.clone());
    acct.own_status = status;
    assert_debug_and_log_clean(&acct, &forbidden, "own_status");
    Ok(())
}

#[test]
fn organization_icon_urls_never_reach_the_log() -> Result<(), serde_json::Error> {
    const ICON: &str = "https://icons.zune.test/user_avatars/2/realm/a1b2c3.png?sig=SIGVALUE1";
    let forbidden = ["icons.zune.test", "a1b2c3", "SIGVALUE1", "user_avatars"];
    let settings: zapi::ServerSettings = serde_json::from_value(serde_json::json!({
        "realm_url": "https://zune.test", "realm_icon": ICON
    }))?;
    assert_debug_and_log_clean(&settings, &forbidden, "has_realm_icon: true");
    let register: zapi::RegisterResponse = serde_json::from_value(serde_json::json!({
        "last_event_id": -1, "realm_icon_url": ICON, "realm_icon_source": "U"
    }))?;
    assert_debug_and_log_clean(&register, &forbidden, "has_realm_icon: true");

    let mut acct = AccountState::new(AccountId("acct-1".to_owned()), "https://zune.test");
    acct.apply_register(&register);
    assert_eq!(acct.realm_icon_url.as_deref(), Some(ICON));
    assert_debug_and_log_clean(&acct, &forbidden, "has_realm_icon: true");
    let reset = ModelInput::QueueReset(QueueReset {
        account: acct.id.clone(),
        register: Box::new(register.clone()),
        planned_replacement: false,
    });
    assert_debug_and_log_clean(&reset, &forbidden, "QueueReset");
    let signed_in = ModelInput::AccountSignedIn(AccountSignedIn {
        account: acct.id.clone(),
        realm_url: "https://icons.zune.test/".to_owned(),
        realm_icon_url: Some(ICON.to_owned()),
        register: Box::new(register.clone()),
        select_account: true,
        auto_mark_read: Some(true),
        drafts: vec![(
            DraftKey::Conversation(ConversationKey::channel_topic(ChannelId(1), "a1b2c3")),
            DraftText("SIGVALUE1".to_owned()),
        )],
        saved_outbox: Vec::new(),
    });
    assert_debug_and_log_clean(&signed_in, &forbidden, "AccountSignedIn");
    let registered = zsync::SyncSignal::Registered {
        response: Box::new(register),
        planned_replacement: false,
    };
    assert_debug_and_log_clean(&registered, &forbidden, "Registered");

    let event: ZulipEvent = serde_json::from_value(serde_json::json!({
        "type": "realm", "op": "update_dict", "property": "icon",
        "data": {"icon_url": ICON, "icon_source": "U"}
    }))?;
    assert_debug_and_log_clean(&event, &forbidden, "Realm");
    let ZulipEvent::Realm(raw) = event else {
        panic!("not a realm event");
    };
    let update = raw.parse_realm_icon().expect("the update parses");
    assert_debug_and_log_clean(&update, &forbidden, "has_url: true");

    let entry = AccountIndexEntry {
        account_id: AccountId("acct-1".to_owned()),
        realm_url: "https://zune.test/".to_owned(),
        display_name: "Owner".to_owned(),
        user_id: UserId(7),
        realm_icon_url: Some(ICON.to_owned()),
    };
    assert_debug_and_log_clean(&entry, &forbidden, "has_realm_icon: true");
    Ok(())
}

#[test]
fn channel_descriptions_never_reach_the_log() -> Result<(), serde_json::Error> {
    let forbidden = ["swordfish", "launch"];
    let raw = serde_json::json!({
        "stream_id": 5, "name": "ops", "description": "launch codes: swordfish"
    });
    let dto: zapi::SubscriptionDto = serde_json::from_value(raw.clone())?;
    assert_debug_and_log_clean(&dto, &forbidden, "description_len: 23");
    let register: zapi::RegisterResponse = serde_json::from_value(serde_json::json!({
        "last_event_id": -1, "subscriptions": [raw]
    }))?;
    assert_debug_and_log_clean(&register, &forbidden, "description_len: 23");
    let mut acct = AccountState::new(AccountId("acct-1".to_owned()), "https://zune.test");
    acct.apply_register(&register);
    let channel = &acct.channels[&ChannelId(5)];
    assert_eq!(channel.description, "launch codes: swordfish");
    assert_debug_and_log_clean(channel, &forbidden, "description_len: 23");
    assert_debug_and_log_clean(&acct, &forbidden, "description_len: 23");
    let persist = Effect::PersistSidebarChange {
        account: acct.id.clone(),
        change: SidebarChange::UpsertChannel(channel.clone()),
    };
    assert_debug_and_log_clean(&persist, &forbidden, "UpsertChannel");

    for body in [
        serde_json::json!({"op": "create", "streams": [raw]}),
        serde_json::json!({"op": "update", "stream_id": 5, "name": "ops",
            "property": "description", "value": "launch codes: swordfish"}),
    ] {
        let mut body = body;
        body["type"] = serde_json::json!("stream");
        let event: ZulipEvent = serde_json::from_value(body)?;
        assert_debug_and_log_clean(&event, &forbidden, "Stream");
        let ZulipEvent::Stream(raw) = event else {
            panic!("not a stream event");
        };
        let parsed = raw.parse_stream().expect("both events parse");
        assert_debug_and_log_clean(&parsed, &forbidden, "description_len: 23");
    }
    Ok(())
}

/// Private Channels have names that say what they are about.
#[test]
fn channel_changes_never_name_the_channel_in_the_log() {
    use zsync::{SyncCommand, SyncSignal};

    let account = || AccountId("acct-1".to_owned());
    let name = || "swordfish-merger".to_owned();
    let channel_id = ChannelId(5);
    let failed = || Err::<(), _>("HTTP 400".to_owned());
    let with_name: [&dyn std::fmt::Debug; 4] = [
        &SyncCommand::Request(AccountRequest::SubscribeChannel {
            channel_id,
            name: name(),
        }),
        &SyncCommand::Request(AccountRequest::UnsubscribeChannel {
            channel_id,
            name: name(),
        }),
        &Effect::Request {
            account: account(),
            request: AccountRequest::SubscribeChannel {
                channel_id,
                name: name(),
            },
        },
        &Effect::Request {
            account: account(),
            request: AccountRequest::UnsubscribeChannel {
                channel_id,
                name: name(),
            },
        },
    ];
    for value in with_name {
        assert_debug_and_log_clean(value, &["swordfish", "merger"], "name_len: 16");
    }
    let without_name: [&dyn std::fmt::Debug; 9] = [
        &SyncCommand::Request(AccountRequest::SetChannelMuted {
            channel_id,
            muted: true,
            previous_muted: false,
        }),
        &SyncSignal::Response(AccountResponse::ChannelSubscriptionFinished {
            channel_id,
            subscribed: true,
            result: failed(),
        }),
        &SyncSignal::Response(AccountResponse::ChannelMuteUpdated {
            channel_id,
            previous_muted: false,
            result: failed(),
        }),
        &Effect::Request {
            account: account(),
            request: AccountRequest::SetChannelMuted {
                channel_id,
                muted: true,
                previous_muted: false,
            },
        },
        &UiAction::SubscribeChannel(channel_id),
        &UiAction::UnsubscribeChannel(channel_id),
        &UiAction::SetChannelMuted {
            channel_id,
            muted: true,
        },
        &ModelInput::Response {
            account: account(),
            response: AccountResponse::ChannelSubscriptionFinished {
                channel_id,
                subscribed: false,
                result: failed(),
            },
        },
        &ModelInput::Response {
            account: account(),
            response: AccountResponse::ChannelMuteUpdated {
                channel_id,
                previous_muted: true,
                result: failed(),
            },
        },
    ];
    for value in without_name {
        assert_debug_and_log_clean(value, &["swordfish"], "ChannelId(5)");
    }
    let dms = ModelInput::Response {
        account: account(),
        response: AccountResponse::RecentDmsFailed {
            error: "HTTP 503".to_owned(),
        },
    };
    assert_debug_and_log_clean(&dms, &["swordfish"], "acct-1");
}

/// The rows of the Inbox and the sidebar, and the view that holds them.
#[test]
fn the_inbox_and_its_people_never_reach_the_log() {
    const AVATAR: &str = "https://avatars.zune.test/user_avatars/2/a1b2c3.png?sig=SIGVALUE1";
    let forbidden = [
        "swordfish",
        "launch",
        "Alice",
        "avatars.zune.test",
        "a1b2c3",
        "SIGVALUE1",
        "mandrake",
    ];
    let account = AccountId("acct-1".to_owned());
    let mut app = AppState::default();
    let mut acct = AccountState::new(account.clone(), "https://zune.test");
    acct.user_id = Some(UserId(1));
    acct.connection = ConnectionState::Connected;
    let alice = UserSummary {
        id: UserId(7),
        full_name: "Alice Smith".to_owned(),
        is_bot: false,
        is_active: true,
        avatar_url: Some(AVATAR.to_owned()),
    };
    acct.users.insert(alice.id, alice);
    let dm = ConversationKey::direct_message([UserId(1), UserId(7)]);
    let preview = DmPreview {
        message_id: MessageId(42),
        sender_id: UserId(7),
        sender_name: "Alice Smith".to_owned(),
        preview_text: "launch codes: swordfish".to_owned(),
        timestamp: 1_700_000_000,
    };
    acct.apply_dm_preview(&dm, preview);
    acct.set_active_view(Some(ActiveView::Inbox { selected: Some(dm) }));
    app.active_account = Some(account.clone());
    app.accounts.push(acct);

    let mut view = zui::PiluzViewState::from_app_state(&app);
    let row = view.sidebar.direct_messages.first().expect("a DM row");
    assert_eq!(row.preview_text.as_deref(), Some("launch codes: swordfish"));
    assert_eq!(
        row.preview_snippet.as_deref(),
        Some("launch codes: swordfish")
    );
    assert_eq!(row.avatar_url.as_deref(), Some(AVATAR));
    assert_debug_and_log_clean(row, &forbidden, "has_preview: true");
    let mut people = view.sidebar.people.iter();
    let person = people.find(|p| p.id == UserId(7)).expect("a person");
    assert_eq!(person.avatar_url.as_deref(), Some(AVATAR));
    assert_debug_and_log_clean(person, &forbidden, "has_avatar: true");
    let mut users = view.active_users.iter();
    let user = users.find(|u| u.id == UserId(7)).expect("a picker entry");
    assert_eq!(user.avatar_url.as_deref(), Some(AVATAR));
    assert_debug_and_log_clean(user, &forbidden, "has_avatar: true");
    assert_debug_and_log_clean(&view.sidebar, &forbidden, "total_people");

    view.dm_inbox_search.replace_text("mandrake");
    view.refresh_dm_inbox();
    let pixels = zui::PiluzViewState::demo_dm_inbox().shared.org_icons;
    let pixels = pixels.into_values().next().expect("a demo logo");
    view.shared.org_icons.insert(account, pixels);
    assert_debug_and_log_clean(&view, &forbidden, "dm_inbox_search_len: 8");
    assert_debug_and_log_clean(&view, &forbidden, "org_icons: 1");
}

/// The sidebar's filter, "Browse channels" and its search, and the settings.
#[test]
fn channel_filters_and_the_channel_browser_never_reach_the_log() {
    let forbidden = ["swordfish", "launch", "mandrake", "wolfsbane"];
    let account = AccountId("acct-1".to_owned());
    let mut app = AppState::default();
    let mut acct = AccountState::new(account.clone(), "https://zune.test");
    acct.connection = ConnectionState::Connected;
    acct.channels.insert(
        ChannelId(5),
        ChannelSummary {
            id: ChannelId(5),
            name: "swordfish".to_owned(),
            subscribed: false,
            muted: false,
            pinned: false,
            color: None,
            description: "launch codes".to_owned(),
            invite_only: true,
        },
    );
    app.active_account = Some(account);
    app.accounts.push(acct);

    let mut view = zui::PiluzViewState::from_app_state(&app);
    let row = view.all_channels.first().expect("a Channel to browse");
    assert_eq!(row.description, "launch codes");
    assert_debug_and_log_clean(row, &forbidden, "description_len: 12");
    let mut browser = zui::ChannelBrowserState::default();
    browser.search.replace_text("mandrake");
    assert_debug_and_log_clean(&browser, &forbidden, "search_len: 8");
    view.open_overlay(zui::ActiveOverlay::ChannelBrowser(browser));
    view.sidebar_channel_filter.replace_text("wolfsbane");
    assert_debug_and_log_clean(&view, &forbidden, "sidebar_channel_filter_len: 9");
    assert_debug_and_log_clean(&view, &forbidden, "search_len: 8");
}

/// Counts how many times it is formatted.
struct Formatted<'a>(&'a AtomicUsize);

impl fmt::Display for Formatted<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fetch_add(1, Ordering::Relaxed);
        f.write_str("famaf.zulipchat.com")
    }
}

/// `hyper_util` logs the host it connects to at `debug`, and no redaction rule can tell a hostname
/// from any other word.
#[test]
fn http_libraries_do_not_log_the_server_they_connect_to() {
    for level in [LevelFilter::DEBUG, LevelFilter::TRACE] {
        let formatted = AtomicUsize::new(0);
        let out = capture_at(level, || {
            let host = "famaf.zulipchat.com";
            tracing::debug!(
                target: "hyper_util::client::legacy::connect::http",
                "connecting to {host}:443"
            );
            tracing::trace!(target: "hyper_util::client::legacy::pool", ?host, "checkout");
            tracing::info!(target: "reqwest::connect", "starting new connection: https://{host}/");
            tracing::info!(target: "reqwest", host, "one crate name alone");
            tracing::debug!(target: "rustls::client::hs", server = %Formatted(&formatted), "hello");
            // The span's fields would come before every Piluz line logged inside it.
            let span = tracing::info_span!(target: "h2::client", "connection", host);
            span.in_scope(
                || tracing::debug!(target: "h2::proto", "send {}", Formatted(&formatted)),
            );
            // A name that only starts with a Piluz crate's is another crate's.
            tracing::info!(target: "zapier", "{host}");
            tracing::info!(target: "app_core::net", "{host}");
        });
        assert_eq!(out, "", "at {level}");
        assert_eq!(formatted.load(Ordering::Relaxed), 0, "formatted at {level}");
    }
}

#[test]
fn warnings_of_other_crates_are_still_logged_and_redacted() {
    let warn = |level| {
        capture_at(level, || {
            tracing::warn!(
                target: "hyper_util::client::legacy::connect::http",
                "refused, api_key={API_KEY}"
            );
            tracing::warn!(target: "reqwest::retry", email = OWNER, "gave up");
        })
    };
    for level in [LevelFilter::WARN, LevelFilter::INFO, LevelFilter::DEBUG] {
        let out = warn(level);
        assert_clean(&out, &[API_KEY, OWNER]);
        assert!(out.contains("refused, api_key=[REDACTED]"), "{out}");
        assert!(out.contains("gave up"), "{out}");
    }
    for level in [LevelFilter::ERROR, LevelFilter::OFF] {
        assert_eq!(warn(level), "", "at {level}");
    }

    let error = |level| capture_at(level, || tracing::error!(target: "rustls::conn", "broken"));
    assert!(error(LevelFilter::ERROR).contains("broken"));
    assert_eq!(error(LevelFilter::OFF), "");
}

#[test]
fn piluz_crates_log_up_to_the_requested_level() {
    let lines = |level| {
        capture_at(level, || {
            tracing::debug!(target: "zsync::events", "debug from zsync");
            tracing::info!(target: "zsync::events", "info from zsync");
            tracing::debug!(target: "app::host", "debug from app");
            tracing::info!(target: "app::host", "info from app");
            tracing::debug!(target: "zapi", "debug from zapi");
            tracing::info!(target: "zapi", "info from zapi");
            tracing::debug!(target: "piluz", "debug from piluz");
            tracing::info!(target: "piluz", "info from piluz");
        })
    };
    let (debug, info) = (lines(LevelFilter::DEBUG), lines(LevelFilter::INFO));
    for krate in ["zsync", "app", "zapi", "piluz"] {
        for line in [format!("debug from {krate}"), format!("info from {krate}")] {
            assert!(debug.contains(&line), "{line:?} missing from:\n{debug}");
        }
        assert!(info.contains(&format!("info from {krate}")), "{info}");
        assert!(!info.contains(&format!("debug from {krate}")), "{info}");
    }
    assert_eq!(lines(LevelFilter::WARN), "");
}

#[test]
fn http_libraries_stay_filtered_when_another_dispatcher_wants_debug() {
    let plain = tracing::Dispatch::new(
        tracing_subscriber::fmt()
            .with_max_level(LevelFilter::TRACE)
            .with_writer(io::sink)
            .finish(),
    );
    let log = || {
        tracing::debug!(
            target: "hyper_util::client::legacy::connect::http",
            "connecting to famaf.zulipchat.com:443"
        );
    };
    tracing::dispatcher::with_default(&plain, log);
    let out = capture(|| {
        log();
        tracing::info!(target: "piluz", "marker");
    });
    assert_clean(&out, &["famaf.zulipchat.com"]);
    assert!(out.contains("marker"), "{out}");
}

#[test]
fn server_settings_external_auth_and_realm_emoji_debug_redact_urls()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = zapi::ServerSettings {
        zulip_feature_level: 300,
        zulip_version: "10.0".to_owned(),
        realm_url: "https://user:pass@chat.zune.test?tok=secret#frag".parse()?,
        realm_name: "Acme".to_owned(),
        require_email_format_usernames: false,
        email_auth_enabled: true,
        external_authentication_methods: vec![zapi::ExternalAuthMethod {
            name: "github".to_owned(),
            display_name: "GitHub".to_owned(),
            display_icon: Some("https://cdn.zune.test/icon.png?sig=secret#frag".to_owned()),
            login_url: "https://chat.zune.test/login?sig=secret#frag".to_owned(),
            signup_url: "https://chat.zune.test/signup?sig=secret#frag".to_owned(),
        }],
        realm_icon: Some("https://cdn.zune.test/realm.png?sig=secret".to_owned()),
    };
    let mut emoji_map = std::collections::BTreeMap::new();
    let emoji = zapi::RealmEmojiDto {
        id: "1".to_owned(),
        name: "party".to_owned(),
        source_url: "https://cdn.zune.test/emoji.png?sig=secret#frag".to_owned(),
        deactivated: false,
    };
    let custom_emoji = zmodel::CustomEmoji::from(emoji.clone());
    emoji_map.insert("1".to_owned(), emoji);
    let register = zapi::RegisterResponse {
        queue_id: "q".to_owned(),
        last_event_id: 0,
        zulip_feature_level: 300,
        zulip_version: Some("10.0".to_owned()),
        event_queue_longpoll_timeout_secs: 90,
        idle_queue_timeout_secs: None,
        unread_msgs: None,
        subscriptions: None,
        user_topics: None,
        unsubscribed: None,
        never_subscribed: None,
        realm_users: None,
        realm_non_active_users: None,
        cross_realm_bots: None,
        realm_name: None,
        user_id: None,
        avatar_source: None,
        max_file_upload_size_mib: None,
        max_avatar_file_size_mib: None,
        recent_private_conversations: None,
        server_typing_started_expiry_period_milliseconds: None,
        server_typing_stopped_wait_period_milliseconds: None,
        server_typing_started_wait_period_milliseconds: None,
        realm_emoji: Some(emoji_map),
        realm_allow_message_editing: None,
        realm_message_content_delete_limit_seconds: None,
        starred_messages: None,
        server_presence_offline_threshold_seconds: None,
        server_presence_ping_interval_seconds: None,
        realm_presence_disabled: None,
        realm_avatar_changes_disabled: Some(false),
        presences: None,
        presence_last_update_id: None,
        server_timestamp: None,
        realm_icon_url: None,
        realm_icon_source: None,
        user_settings: None,
        user_status: None,
    };
    let direct = format!(
        "{settings:?} {settings:#?} {register:?} {register:#?} {custom_emoji:?} {custom_emoji:#?}"
    );
    let logged = capture(|| {
        tracing::info!(target: "piluz", "{direct}");
    });
    for forbidden in ["pass", "tok=secret", "sig=secret", "#frag"] {
        assert!(!direct.contains(forbidden), "{forbidden} leaked: {direct}");
        assert!(!logged.contains(forbidden), "{forbidden} leaked: {logged}");
    }
    Ok(())
}

#[test]
fn span_fields_subscriber_spoofing_header_markers_and_all_piluz_targets() {
    let out = capture(|| {
        let span = tracing::info_span!(
            target: "piluz",
            "req",
            api_key = API_KEY,
            body = BODY,
            email = OWNER
        );
        let _guard = span.enter();
        tracing::info!(target: "piluz", "inside span");
        tracing::info!(target: "piluz", "content=[REDACTED] secret plan");
        tracing::info!(
            target: "piluz",
            note = "Cookie: [REDACTED]; sid=supersecret"
        );
        tracing::info!(
            target: "piluz",
            authorization = %format!("Basic {BASIC}"),
            queue_id = "q1",
            "req"
        );
        tracing::debug!(target: "zmodel", "dbg-zmodel");
        tracing::debug!(target: "zstore", "dbg-zstore");
        tracing::debug!(target: "zplatform", "dbg-zplatform");
        tracing::debug!(target: "zrender", "dbg-zrender");
        tracing::debug!(target: "zui", "dbg-zui");
    });
    assert_clean(
        &out,
        &[API_KEY, BODY, OWNER, "secret plan", "supersecret", BASIC],
    );
    assert!(out.contains("queue_id=\"q1\""), "{out}");
    for marker in [
        "dbg-zmodel",
        "dbg-zstore",
        "dbg-zplatform",
        "dbg-zrender",
        "dbg-zui",
    ] {
        assert!(out.contains(marker), "missing {marker}:\n{out}");
    }
}
