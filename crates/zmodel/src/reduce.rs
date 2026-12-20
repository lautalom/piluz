//! Inputs, effects, and the reducer.

use zapi::{
    FlagOp, GetMessagesQuery, MessageDestination, MessageDto, NarrowTerm, RegisterResponse,
    SendMessageRequest, ZulipEvent, ZulipEventEnvelope,
};

use crate::state::conversation_of;
use crate::{
    AccountId, AccountState, AppState, ChannelId, ConnectionState, ConversationKey, DraftKey,
    DraftText, MessageId, MessageView, SendState, UserId, VisibilityPolicy,
};

/// Messages requested when a Conversation opens.
pub const HISTORY_PAGE: u32 = 100;

/// User intents raised by the UI. `zui` re-exports this type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiAction {
    SelectAccount(AccountId),
    OpenConversation(ConversationKey),
    EditDraft {
        key: DraftKey,
        text: DraftText,
    },
    SendDraft(DraftKey),
    RetrySend(DraftKey),
    MarkConversationRead(ConversationKey),
    SetTopicVisibility {
        channel_id: ChannelId,
        topic: String,
        policy: VisibilityPolicy,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct HistoryLoaded {
    pub account: AccountId,
    pub conversation: ConversationKey,
    pub messages: Vec<MessageDto>,
    pub found_oldest: bool,
    pub found_newest: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct QueueReset {
    pub account: AccountId,
    pub register: Box<RegisterResponse>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftLoaded {
    pub account: AccountId,
    pub key: DraftKey,
    pub text: DraftText,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendFinished {
    pub account: AccountId,
    pub key: DraftKey,
    pub result: Result<MessageId, String>,
}

/// Everything that can change the model.
///
/// `Server` is much larger than the other variants. The contract in docs/contracts.md fixes
/// its shape, and inputs are consumed one at a time, so the size is accepted.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum ModelInput {
    Server(AccountId, ZulipEventEnvelope),
    HistoryLoaded(HistoryLoaded),
    /// A new event queue was registered, replacing all queue-derived state.
    QueueReset(QueueReset),
    Ui(UiAction),
    DraftLoaded(DraftLoaded),
    SendFinished(SendFinished),
    Tick {
        now_ms: u64,
    },
}

/// Commands for `app` to carry out. The model never performs IO itself.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    FetchHistory {
        account: AccountId,
        conversation: ConversationKey,
        query: GetMessagesQuery,
    },
    SendMessage {
        account: AccountId,
        key: DraftKey,
        request: SendMessageRequest,
    },
    PersistDraft {
        account: AccountId,
        key: DraftKey,
        text: DraftText,
    },
    ClearDraft {
        account: AccountId,
        key: DraftKey,
    },
    PersistMessages {
        account: AccountId,
        messages: Vec<MessageDto>,
    },
    MarkFlags {
        account: AccountId,
        message_ids: Vec<MessageId>,
        op: FlagOp,
        flag: String,
    },
    UpdateUserTopic {
        account: AccountId,
        channel_id: ChannelId,
        topic: String,
        policy: VisibilityPolicy,
    },
    FetchMedia {
        account: AccountId,
        url: String,
    },
    /// Notify about a new message. `app` decides what text to show.
    Notify {
        account: AccountId,
        conversation: ConversationKey,
        message_id: MessageId,
    },
    SetTrayBadge {
        count: u32,
    },
}

/// Applies `input` to `state` and returns the effects to run.
pub fn reduce(state: &mut AppState, input: ModelInput) -> Vec<Effect> {
    let unread_before = state.total_unread();
    let mut fx = Vec::new();
    match input {
        ModelInput::Server(account, envelope) => {
            if let Some(acct) = state.account_mut(&account) {
                acct.last_event_id = Some(envelope.id);
                apply_event(acct, envelope.event, &mut fx);
            }
        }
        ModelInput::HistoryLoaded(h) => {
            if let Some(acct) = state.account_mut(&h.account) {
                for dto in &h.messages {
                    if let Some(view) = MessageView::from_dto(dto, &acct.realm_url) {
                        acct.messages.upsert(view);
                    }
                }
                if !h.messages.is_empty() {
                    fx.push(Effect::PersistMessages {
                        account: h.account,
                        messages: h.messages,
                    });
                }
            }
        }
        ModelInput::QueueReset(q) => {
            if let Some(acct) = state.account_mut(&q.account) {
                acct.apply_register(&q.register);
                if let Some(conv) = acct.active_conversation.clone() {
                    fx.push(fetch_history(acct, conv));
                }
            }
        }
        ModelInput::Ui(action) => ui_action(state, action, &mut fx),
        ModelInput::DraftLoaded(d) => {
            if let Some(acct) = state.account_mut(&d.account) {
                acct.drafts.insert(d.key, d.text);
            }
        }
        ModelInput::SendFinished(s) => {
            if let Some(acct) = state.account_mut(&s.account) {
                match s.result {
                    Ok(_) => {
                        acct.send_state = SendState::Idle;
                        acct.drafts.remove(&s.key);
                        fx.push(Effect::ClearDraft {
                            account: s.account,
                            key: s.key,
                        });
                    }
                    Err(reason) => acct.send_state = SendState::Failed { reason },
                }
            }
        }
        ModelInput::Tick { now_ms } => state.now_ms = now_ms,
    }
    let unread_after = state.total_unread();
    if unread_after != unread_before {
        fx.push(Effect::SetTrayBadge {
            count: u32::try_from(unread_after).unwrap_or(u32::MAX),
        });
    }
    fx
}

fn narrow_for(acct: &AccountState, conv: &ConversationKey) -> Vec<NarrowTerm> {
    match conv {
        ConversationKey::ChannelTopic { channel_id, topic } => {
            vec![
                NarrowTerm::channel(channel_id.0),
                NarrowTerm::topic(topic.clone()),
            ]
        }
        ConversationKey::DirectMessage(_) => {
            let users = conv.dm_recipients(acct.user_id).unwrap_or_default();
            vec![NarrowTerm::dm(&users)]
        }
    }
}

fn fetch_history(acct: &AccountState, conversation: ConversationKey) -> Effect {
    let mut query = GetMessagesQuery::newest(narrow_for(acct, &conversation), HISTORY_PAGE);
    query.allow_empty_topic_name = acct.feature_level >= 334;
    Effect::FetchHistory {
        account: acct.id.clone(),
        conversation,
        query,
    }
}

fn apply_event(acct: &mut AccountState, event: ZulipEvent, fx: &mut Vec<Effect>) {
    match event {
        ZulipEvent::Message {
            mut message, flags, ..
        } => {
            message.flags = flags;
            let Some(conv) = conversation_of(&message) else {
                return;
            };
            let id = MessageId(message.id);
            let has = |f: &str| message.flags.iter().any(|x| x == f);
            let unread = !has("read");
            if unread {
                acct.unread.add_message(id, &conv);
                if has("mentioned") {
                    acct.unread.add_mention(id);
                } else if has("stream_wildcard_mentioned") || has("topic_wildcard_mentioned") {
                    acct.unread.add_wildcard_mention(id);
                }
            }
            if let ConversationKey::ChannelTopic { channel_id, topic } = &conv {
                acct.note_topic(*channel_id, topic, id);
            }
            let notify = unread
                && Some(UserId(message.sender_id)) != acct.user_id
                && match &conv {
                    ConversationKey::DirectMessage(_) => true,
                    ConversationKey::ChannelTopic { channel_id, topic } => {
                        has("mentioned")
                            || acct.unread.topic_policy(*channel_id, topic)
                                == VisibilityPolicy::Followed
                    }
                };
            if let Some(view) = MessageView::from_dto(&message, &acct.realm_url) {
                acct.messages.upsert(view);
            }
            if notify {
                fx.push(Effect::Notify {
                    account: acct.id.clone(),
                    conversation: conv,
                    message_id: id,
                });
            }
            fx.push(Effect::PersistMessages {
                account: acct.id.clone(),
                messages: vec![message],
            });
        }
        ZulipEvent::UpdateMessageFlags {
            op,
            flag,
            messages,
            all,
        } if flag == "read" => match op {
            FlagOp::Add if all => acct.unread.mark_all_read(),
            FlagOp::Add => {
                let ids: Vec<MessageId> = messages.into_iter().map(MessageId).collect();
                acct.unread.mark_read(&ids);
            }
            FlagOp::Remove => {
                let restored: Vec<(MessageId, ConversationKey)> = messages
                    .into_iter()
                    .filter_map(|id| {
                        let id = MessageId(id);
                        let conv = acct
                            .messages
                            .iter()
                            .find(|m| m.id == id)?
                            .conversation
                            .clone();
                        Some((id, conv))
                    })
                    .collect();
                for (id, conv) in restored {
                    acct.unread.add_message(id, &conv);
                }
            }
        },
        ZulipEvent::UserTopic(t) => {
            if let Ok(policy) = VisibilityPolicy::try_from(t.visibility_policy) {
                acct.unread
                    .set_topic_policy(ChannelId(t.stream_id), &t.topic_name, policy);
            }
        }
        ZulipEvent::Subscription {
            op,
            stream_id: Some(stream_id),
            property: Some(property),
            value: Some(value),
            ..
        } if op == "update" => {
            let muted = match property.as_str() {
                "is_muted" => value.as_bool(),
                "in_home_view" => value.as_bool().map(|v| !v),
                _ => None,
            };
            if let Some(muted) = muted {
                let id = ChannelId(stream_id);
                acct.unread.set_channel_muted(id, muted);
                if let Some(ch) = acct.channels.get_mut(&id) {
                    ch.muted = muted;
                }
            }
        }
        ZulipEvent::DeleteMessage {
            message_ids,
            message_id,
            ..
        } => {
            let ids: Vec<MessageId> = message_ids
                .into_iter()
                .chain(message_id)
                .map(MessageId)
                .collect();
            acct.unread.mark_read(&ids);
            for id in ids {
                acct.messages.remove(id);
            }
        }
        ZulipEvent::UpdateMessage {
            message_id: Some(message_id),
            rendered_content: Some(html),
            ..
        } => {
            let realm = acct.realm_url.clone();
            if let Some(view) = acct.messages.get_mut(MessageId(message_id)) {
                view.body = zrender::parse_zulip_html(&html, &realm);
            }
        }
        ZulipEvent::Restart(_) => acct.connection = ConnectionState::Connecting,
        _ => {}
    }
}

fn active_account_mut(state: &mut AppState) -> Option<&mut AccountState> {
    let id = state.active_account.clone()?;
    state.account_mut(&id)
}

fn send_request(
    acct: &AccountState,
    key: &DraftKey,
    content: String,
) -> Option<SendMessageRequest> {
    let to = match key {
        DraftKey::Conversation(ConversationKey::ChannelTopic { channel_id, topic }) => {
            MessageDestination::Channel {
                channel_id: channel_id.0,
                topic: topic.clone(),
            }
        }
        DraftKey::Conversation(conv @ ConversationKey::DirectMessage(_)) => {
            MessageDestination::Direct {
                user_ids: conv.dm_recipients(acct.user_id)?,
            }
        }
        DraftKey::NewTopic { .. } => return None,
    };
    Some(SendMessageRequest {
        to,
        content,
        queue_id: None,
        local_id: None,
        read_by_sender: Some(true),
    })
}

fn ui_action(state: &mut AppState, action: UiAction, fx: &mut Vec<Effect>) {
    if let UiAction::SelectAccount(id) = &action {
        if state.account(id).is_some() {
            state.active_account = Some(id.clone());
        }
        return;
    }
    let Some(acct) = active_account_mut(state) else {
        return;
    };
    match action {
        UiAction::SelectAccount(_) => {}
        UiAction::OpenConversation(conv) => {
            acct.active_conversation = Some(conv.clone());
            acct.messages.reset(Some(conv.clone()));
            fx.push(fetch_history(acct, conv));
        }
        UiAction::EditDraft { key, text } => {
            if text.0.is_empty() {
                acct.drafts.remove(&key);
                fx.push(Effect::ClearDraft {
                    account: acct.id.clone(),
                    key,
                });
            } else {
                acct.drafts.insert(key.clone(), text.clone());
                fx.push(Effect::PersistDraft {
                    account: acct.id.clone(),
                    key,
                    text,
                });
            }
        }
        UiAction::SendDraft(key) | UiAction::RetrySend(key) => {
            if acct.send_state == SendState::Sending {
                return;
            }
            let Some(text) = acct.drafts.get(&key).filter(|t| !t.0.trim().is_empty()) else {
                return;
            };
            if let Some(request) = send_request(acct, &key, text.0.clone()) {
                acct.send_state = SendState::Sending;
                fx.push(Effect::SendMessage {
                    account: acct.id.clone(),
                    key,
                    request,
                });
            }
        }
        UiAction::MarkConversationRead(conv) => {
            let ids = acct.unread.unread_ids(&conv);
            if !ids.is_empty() {
                acct.unread.mark_read(&ids);
                fx.push(Effect::MarkFlags {
                    account: acct.id.clone(),
                    message_ids: ids,
                    op: FlagOp::Add,
                    flag: "read".to_owned(),
                });
            }
        }
        UiAction::SetTopicVisibility {
            channel_id,
            topic,
            policy,
        } => {
            acct.unread.set_topic_policy(channel_id, &topic, policy);
            fx.push(Effect::UpdateUserTopic {
                account: acct.id.clone(),
                channel_id,
                topic,
                policy,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> (AppState, AccountId) {
        let id = AccountId("acct-1".to_owned());
        let mut acct = AccountState::new(id.clone(), "https://chat.zune.test");
        acct.user_id = Some(UserId(1));
        let state = AppState {
            accounts: vec![acct],
            active_account: Some(id.clone()),
            now_ms: 0,
        };
        (state, id)
    }

    fn message_event(id: i64, flags: &[&str]) -> Result<ZulipEventEnvelope, serde_json::Error> {
        let flags: Vec<String> = flags.iter().map(|f| (*f).to_owned()).collect();
        serde_json::from_value(serde_json::json!({
            "id": id,
            "type": "message",
            "flags": flags,
            "message": {
                "id": 100 + id, "sender_id": 2, "sender_full_name": "Two", "sender_email": "",
                "type": "stream", "stream_id": 9, "subject": "release",
                "display_recipient": "general", "content": "<p>hi</p>", "timestamp": 1
            }
        }))
    }

    #[test]
    fn message_event_counts_unread_and_updates_badge() -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        let fx = reduce(
            &mut state,
            ModelInput::Server(id.clone(), message_event(1, &[])?),
        );
        assert_eq!(state.total_unread(), 1);
        assert!(fx.contains(&Effect::SetTrayBadge { count: 1 }));
        assert!(
            fx.iter()
                .any(|e| matches!(e, Effect::PersistMessages { .. }))
        );

        let conv = ConversationKey::channel_topic(ChannelId(9), "release");
        let fx = reduce(
            &mut state,
            ModelInput::Ui(UiAction::MarkConversationRead(conv)),
        );
        assert_eq!(state.total_unread(), 0);
        assert!(fx.iter().any(|e| matches!(
            e,
            Effect::MarkFlags {
                op: FlagOp::Add,
                ..
            }
        )));
        Ok(())
    }

    #[test]
    fn open_conversation_fetches_history_and_fills_window() -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        let conv = ConversationKey::channel_topic(ChannelId(9), "release");
        let fx = reduce(
            &mut state,
            ModelInput::Ui(UiAction::OpenConversation(conv.clone())),
        );
        assert!(matches!(&fx[0], Effect::FetchHistory { query, .. } if query.narrow.len() == 2));
        reduce(
            &mut state,
            ModelInput::Server(id.clone(), message_event(2, &["read"])?),
        );
        let acct = state.active().map(|a| a.messages.len());
        assert_eq!(acct, Some(1));
        assert_eq!(state.total_unread(), 0);
        Ok(())
    }

    #[test]
    fn send_flow_clears_draft_on_success() {
        let (mut state, id) = app();
        let key = DraftKey::Conversation(ConversationKey::direct_message([UserId(1), UserId(5)]));
        reduce(
            &mut state,
            ModelInput::Ui(UiAction::EditDraft {
                key: key.clone(),
                text: DraftText("hello".to_owned()),
            }),
        );
        let fx = reduce(&mut state, ModelInput::Ui(UiAction::SendDraft(key.clone())));
        assert!(matches!(&fx[0], Effect::SendMessage { request, .. }
            if request.to == MessageDestination::Direct { user_ids: vec![5] }));
        assert_eq!(
            state.active().map(|a| a.send_state.clone()),
            Some(SendState::Sending)
        );
        let fx = reduce(
            &mut state,
            ModelInput::SendFinished(SendFinished {
                account: id,
                key: key.clone(),
                result: Ok(MessageId(7)),
            }),
        );
        assert!(matches!(&fx[0], Effect::ClearDraft { .. }));
        assert!(
            state
                .active()
                .is_some_and(|a| a.drafts.is_empty() && a.send_state == SendState::Idle)
        );
    }
}
