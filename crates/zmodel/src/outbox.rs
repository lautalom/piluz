//! Messages the user has submitted and the server has not confirmed yet.
//!
//! One message of an Account is sent at a time, in the order they were submitted. An entry is
//! saved before its request leaves, so a restart knows which messages may have been sent. What
//! happens to one of those depends on the server: from Zulip 14.0 on it recognises a repeated
//! request by its key; older servers are asked whether the message is there.

use std::fmt;

use serde::{Deserialize, Serialize};
use zapi::{Anchor, GetMessagesQuery, IDEMPOTENCY_KEY_FEATURE_LEVEL, NarrowTerm};
use zapi::{SendMessageRequest, new_uuid_v4};

use crate::reduce::{
    destination, jump_to_latest, narrow_for, open_conversation, persist_sidebar, stop_typing,
};
use crate::{
    AccountId, AccountState, ConnectionState, ConversationKey, DraftKey, DraftText, Effect,
    MessageId, MessageView, RedactedDraftKey, SendState, SidebarChange, UploadState,
};

/// How long a server is trusted to recognise a request again. Zulip keeps an `Idempotency-Key` for
/// at least 24 hours; the rest is for clocks that disagree.
const KEY_LIFETIME_SECS: i64 = 23 * 60 * 60;

/// Requests in a row without an answer, on a live connection, after which the user has to decide.
const MAX_UNANSWERED: u32 = 6;

const MIN_RETRY_MS: u64 = 2_000;
const MAX_RETRY_MS: u64 = 60_000;

/// Messages searched for one that may have been sent.
const LOOKUP_PAGE: u32 = 100;

/// The time as the last [`ModelInput::Tick`](crate::ModelInput::Tick) reported it.
#[derive(Clone, Copy)]
pub(crate) struct Now {
    /// Milliseconds on the app's own clock, for waiting.
    pub ms: u64,
    /// Unix time, for what is saved.
    pub unix_secs: i64,
}

/// Why the message of an [`OutboxEntry`] was not sent, as far as this client knows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum OutboxError {
    /// The server got the request, or may have, and nothing says whether it sent the message.
    MaybeDelivered,
    /// The server refused the message. The text describes the HTTP error, without the server's
    /// own words.
    Refused(String),
}

/// Where the message of an [`OutboxEntry`] is on its way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutboxState {
    /// Waits for the connection, for the messages before it, or for the next attempt.
    Queued,
    /// The request is running. `first` says that no earlier one can have reached the server.
    Sending { first: bool },
    /// The answer to the request was lost, and the server is being asked whether it has the
    /// message.
    Unconfirmed,
    /// The server has the message. The entry stands in for it until it arrives. Never saved.
    Sent(MessageId),
    /// Waits for the user, and does not hold up the messages after it.
    Failed {
        error: OutboxError,
        /// Whether Retry repeats the same request, which the server recognises. Otherwise Retry
        /// sends a new one, which adds a second message if the first did arrive.
        retryable: bool,
    },
}

/// A submitted message. `Debug` prints neither the text, the Topic, nor the key.
#[derive(Clone, PartialEq, Eq)]
pub struct OutboxEntry {
    /// Position in the send order.
    pub seq: u64,
    /// Sent as `local_id`, and unique among all entries.
    pub local_id: String,
    /// A version 4 UUID, replaced when a new request is to be a new message.
    pub idempotency_key: String,
    /// The Draft the text came from.
    pub draft_key: DraftKey,
    pub conversation: ConversationKey,
    pub body: String,
    /// Unix time of the submission, in seconds.
    pub created_at: i64,
    pub state: OutboxState,
    /// Unix time in seconds of the first request that may have reached the server. `None` means
    /// that the server has certainly not seen the message.
    pub sent_at: Option<i64>,
    /// That request went to a server that honours `idempotency_key`.
    pub keyed: bool,
    /// The newest message known when that request went out. The message has a higher ID.
    pub after_id: Option<MessageId>,
    /// Attempts in a row that failed. Not saved.
    pub attempts: u32,
    /// No request starts before this [`AppState::now_ms`](crate::AppState::now_ms). Not saved.
    pub retry_at_ms: Option<u64>,
}

impl fmt::Debug for OutboxEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let conversation = DraftKey::Conversation(self.conversation.clone());
        f.debug_struct("OutboxEntry")
            .field("seq", &self.seq)
            .field("local_id", &self.local_id)
            .field("has_idempotency_key", &!self.idempotency_key.is_empty())
            .field("draft_key", &RedactedDraftKey(&self.draft_key))
            .field("conversation", &RedactedDraftKey(&conversation))
            .field("body_len", &self.body.len())
            .field("created_at", &self.created_at)
            .field("state", &self.state)
            .field("sent_at", &self.sent_at)
            .field("keyed", &self.keyed)
            .field("after_id", &self.after_id)
            .field("attempts", &self.attempts)
            .field("retry_at_ms", &self.retry_at_ms)
            .finish()
    }
}

impl OutboxEntry {
    /// The entry as a new start finds it: a request that was running then is not any more, and
    /// whether it reached the server is unknown.
    pub fn after_restart(mut self) -> Self {
        if !matches!(self.state, OutboxState::Failed { .. }) {
            self.state = if self.sent_at.is_some() {
                OutboxState::Unconfirmed
            } else {
                OutboxState::Queued
            };
        }
        self.attempts = 0;
        self.retry_at_ms = None;
        self
    }

    /// Whether the user can take the message back: it is not on its way at this moment.
    pub fn can_cancel(&self) -> bool {
        !matches!(
            self.state,
            OutboxState::Sending { .. } | OutboxState::Sent(_)
        )
    }

    /// Whether a request sent now cannot add a second message.
    fn is_safe_to_send(&self, feature_level: u32, now: Now) -> bool {
        self.sent_at.is_none_or(|at| {
            self.keyed
                && feature_level >= IDEMPOTENCY_KEY_FEATURE_LEVEL
                && now.unix_secs < at.saturating_add(KEY_LIFETIME_SECS)
        })
    }

    /// The server certainly does not have the message.
    fn forget_attempts(&mut self) {
        self.sent_at = None;
        self.keyed = false;
        self.after_id = None;
    }

    /// Puts the next attempt off: 2 s, then twice as long each time, up to a minute, and not before
    /// the server allows it.
    fn back_off(&mut self, now: Now, retry_after_secs: Option<u64>) {
        let wait = MIN_RETRY_MS
            .saturating_mul(1 << self.attempts.min(10))
            .min(MAX_RETRY_MS)
            .max(retry_after_secs.unwrap_or(0).saturating_mul(1000));
        self.attempts = self.attempts.saturating_add(1);
        self.retry_at_ms = Some(now.ms.saturating_add(wait));
    }
}

/// How a `POST /messages` ended without an answer that holds the message's ID. The texts are safe
/// to show and log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendFailure {
    /// The server did not send the message and may take it later: it could not be reached, or it
    /// limits the rate.
    NotSent {
        error: String,
        retry_after_secs: Option<u64>,
    },
    /// The request may have reached the server: the connection broke, the answer did not come in
    /// time, or the server or a gateway failed.
    Unknown { error: String },
    /// The server refused the message, and would refuse it again.
    Refused { error: String },
}

/// What [`Effect::FindSent`] looks for: a message of the user with this text that is newer than the
/// request. `Debug` omits the text and the narrow, which holds the Topic.
#[derive(Clone, PartialEq)]
pub struct SentLookup {
    pub local_id: String,
    pub query: GetMessagesQuery,
    pub content: String,
    pub after_id: Option<MessageId>,
    /// Unix time in seconds, used without an `after_id`.
    pub sent_at: i64,
}

impl fmt::Debug for SentLookup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SentLookup")
            .field("local_id", &self.local_id)
            .field("content_len", &self.content.len())
            .field("after_id", &self.after_id)
            .field("sent_at", &self.sent_at)
            .finish_non_exhaustive()
    }
}

impl SentLookup {
    /// Seconds the server's clock may be behind this computer's.
    const CLOCK_SLACK_SECS: i64 = 60;

    /// Whether the message `id` with the Markdown `content`, sent at `timestamp`, is the one looked
    /// for. The server drops whitespace around the text.
    pub fn matches(&self, id: MessageId, timestamp: i64, content: &str) -> bool {
        let newer = match self.after_id {
            Some(after) => id > after,
            None => timestamp >= self.sent_at.saturating_sub(Self::CLOCK_SLACK_SECS),
        };
        newer && content.trim() == self.content.trim()
    }
}

fn position(acct: &AccountState, local_id: &str) -> Option<usize> {
    acct.outbox.iter().position(|e| e.local_id == local_id)
}

fn save(acct: &AccountState, i: usize, fx: &mut Vec<Effect>) {
    if let Some(entry) = acct.outbox.get(i) {
        fx.push(Effect::SaveOutboxEntry {
            account: acct.id.clone(),
            entry: entry.clone(),
        });
    }
}

fn forget(account: &AccountId, local_id: String, fx: &mut Vec<Effect>) {
    fx.push(Effect::DeleteOutboxEntry {
        account: account.clone(),
        local_id,
    });
}

/// Leaves the Draft `key` as it is and says why it cannot be submitted.
fn refuse_draft(acct: &mut AccountState, key: DraftKey, error: String) {
    // The composer emptied itself when the user submitted the text.
    acct.draft_revision += 1;
    acct.refused_draft = Some((key, error));
    update_send_state(acct);
}

/// Handles [`UiAction::SendDraft`](crate::UiAction::SendDraft) and
/// [`UiAction::RetrySend`](crate::UiAction::RetrySend): moves the text of a Draft to the end of the
/// outbox, online or not. The first message of a new Topic opens that Topic, where the entry is
/// shown.
pub(crate) fn submit(acct: &mut AccountState, key: DraftKey, now: Now, fx: &mut Vec<Effect>) {
    if acct.pending_schedules.contains_key(&key) {
        return;
    }
    let Some(body) = acct
        .drafts
        .get(&key)
        .filter(|t| !t.0.trim().is_empty())
        .map(|t| t.0.clone())
    else {
        return;
    };
    let conversation = match &key {
        DraftKey::Conversation(conv) => conv.clone(),
        DraftKey::NewTopic { channel_id } => {
            let topic = acct
                .new_topic_names
                .get(channel_id)
                .map(|s| s.trim())
                .unwrap_or_default();
            // Servers before FL 334 reject an empty Topic name.
            if topic.is_empty() && acct.feature_level < 334 {
                return refuse_draft(acct, key, "Enter a topic name.".to_owned());
            }
            // A Topic that exists keeps its spelling. The message would otherwise come back under
            // a name that no open window matches.
            let topic = acct
                .listed_topic(*channel_id, topic)
                .map_or(topic, |t| t.name.as_str());
            ConversationKey::channel_topic(*channel_id, topic)
        }
    };
    acct.refused_draft = None;
    if let Err(error) = queue(acct, key.clone(), conversation.clone(), body, now, fx) {
        return refuse_draft(acct, key, error);
    }
    acct.drafts.remove(&key);
    acct.draft_revision += 1;
    if let DraftKey::NewTopic { channel_id } = &key {
        acct.new_topic_names.remove(channel_id);
        acct.new_topics_opened += 1;
        if acct.upload_state == UploadState::Uploading {
            let opened = DraftKey::Conversation(conversation.clone());
            acct.upload_target_moved = Some((key.clone(), opened));
        }
    }
    let new_topic = matches!(key, DraftKey::NewTopic { .. });
    fx.push(Effect::ClearDraft {
        account: acct.id.clone(),
        key,
    });
    if new_topic {
        return open_conversation(acct, conversation, fx);
    }
    if acct
        .outgoing_typing
        .as_ref()
        .is_some_and(|t| t.conversation == conversation)
    {
        stop_typing(acct, fx);
    }
    // The entry is shown after the newest messages.
    if acct.detached_from_live && acct.active_conversation.as_ref() == Some(&conversation) {
        jump_to_latest(acct, fx);
    }
}

pub(crate) fn queue(
    acct: &mut AccountState,
    draft_key: DraftKey,
    conversation: ConversationKey,
    body: String,
    now: Now,
    fx: &mut Vec<Effect>,
) -> Result<(), String> {
    let (local_id, idempotency_key) = match (new_uuid_v4(), new_uuid_v4()) {
        (Ok(local_id), Ok(key)) => (local_id, key),
        (Err(err), _) | (_, Err(err)) => return Err(err.to_string()),
    };
    acct.outbox.push(OutboxEntry {
        seq: acct.outbox.last().map_or(1, |e| e.seq + 1),
        local_id: local_id.clone(),
        idempotency_key,
        draft_key,
        conversation,
        body,
        created_at: now.unix_secs,
        state: OutboxState::Queued,
        sent_at: None,
        keyed: false,
        after_id: None,
        attempts: 0,
        retry_at_ms: None,
    });
    drain(acct, now, fx);
    // An entry that is on its way was saved as such. The text leaves the Draft afterwards, so a
    // crash in between leaves it in both places and not in none.
    if let Some(i) = position(acct, &local_id)
        && acct.outbox[i].state == OutboxState::Queued
    {
        save(acct, i, fx);
    }
    Ok(())
}

/// Sends the first entry that waits, unless one is on its way or being looked for.
pub(crate) fn drain(acct: &mut AccountState, now: Now, fx: &mut Vec<Effect>) {
    if acct.connection != ConnectionState::Connected {
        return;
    }
    if acct.outbox.iter().any(|e| {
        matches!(
            e.state,
            OutboxState::Sending { .. } | OutboxState::Unconfirmed
        )
    }) {
        return;
    }
    let next = acct
        .outbox
        .iter()
        .position(|e| !matches!(e.state, OutboxState::Failed { .. } | OutboxState::Sent(_)));
    let Some(i) = next else {
        return;
    };
    let entry = &acct.outbox[i];
    if entry.state != OutboxState::Queued || entry.retry_at_ms.is_some_and(|at| at > now.ms) {
        return;
    }
    let Some(to) = destination(acct, &entry.conversation) else {
        return;
    };
    if !entry.is_safe_to_send(acct.feature_level, now) {
        look_for(acct, i, fx);
        return;
    }
    let honours_keys = acct.feature_level >= IDEMPOTENCY_KEY_FEATURE_LEVEL;
    let newest = newest_known_message(acct);
    let entry = &mut acct.outbox[i];
    let first = entry.sent_at.is_none();
    if first {
        entry.sent_at = Some(now.unix_secs);
        entry.keyed = honours_keys;
        entry.after_id = newest;
    }
    entry.state = OutboxState::Sending { first };
    entry.retry_at_ms = None;
    let request = SendMessageRequest {
        to,
        content: entry.body.clone(),
        queue_id: None,
        local_id: Some(entry.local_id.clone()),
        read_by_sender: Some(true),
        idempotency_key: honours_keys.then(|| entry.idempotency_key.clone()),
    };
    // On disk first: after a crash, a request nobody knows of would be sent again.
    save(acct, i, fx);
    fx.push(Effect::Request {
        account: acct.id.clone(),
        request: crate::AccountRequest::SendMessage { request },
    });
}

/// The highest message ID this client has seen. IDs grow across the whole server.
fn newest_known_message(acct: &AccountState) -> Option<MessageId> {
    let topics = acct.topics.values().flatten().map(|t| t.max_message_id);
    let dms = acct.dm_conversations.iter().map(|d| d.max_message_id);
    let open = acct.messages.id_range().map(|(_, newest)| newest);
    let sent = acct.outbox.iter().filter_map(|e| match e.state {
        OutboxState::Sent(id) => Some(id),
        _ => None,
    });
    topics.chain(dms).chain(open).chain(sent).max()
}

/// Asks the server whether it has the message of entry `i`.
fn look_for(acct: &mut AccountState, i: usize, fx: &mut Vec<Effect>) {
    let entry = &acct.outbox[i];
    let mut narrow = narrow_for(acct, &entry.conversation);
    narrow.extend(acct.user_id.map(|id| NarrowTerm::sender_id(id.0)));
    let mut query = GetMessagesQuery::newest(narrow, LOOKUP_PAGE);
    if let Some(after) = entry.after_id {
        query.anchor = Anchor::Message(after.0);
        query.include_anchor = false;
        query.num_before = 0;
        query.num_after = LOOKUP_PAGE;
    }
    query.apply_markdown = false;
    query.allow_empty_topic_name = acct.feature_level >= 334;
    fx.push(Effect::Request {
        account: acct.id.clone(),
        request: crate::AccountRequest::FindSent {
            lookup: SentLookup {
                local_id: entry.local_id.clone(),
                query,
                content: entry.body.clone(),
                after_id: entry.after_id,
                sent_at: entry.sent_at.unwrap_or(entry.created_at),
            },
        },
    });
    acct.outbox[i].state = OutboxState::Unconfirmed;
}

/// The connection is back, so everything that waited for it goes on at once.
pub(crate) fn connected(acct: &mut AccountState, now: Now, fx: &mut Vec<Effect>) {
    for entry in &mut acct.outbox {
        if entry.state == OutboxState::Unconfirmed {
            entry.state = OutboxState::Queued;
        }
        entry.attempts = 0;
        entry.retry_at_ms = None;
    }
    drain(acct, now, fx);
}

/// Handles [`ModelInput::SendFinished`](crate::ModelInput::SendFinished). An entry that is gone was
/// settled by the message's own event, which came first.
pub(crate) fn send_finished(
    acct: &mut AccountState,
    local_id: &str,
    result: Result<MessageId, SendFailure>,
    now: Now,
    fx: &mut Vec<Effect>,
) {
    let Some(i) = position(acct, local_id) else {
        return drain(acct, now, fx);
    };
    let failure = match result {
        Ok(id) => {
            delivered(acct, i, id, fx);
            return drain(acct, now, fx);
        }
        Err(failure) => failure,
    };
    let feature_level = acct.feature_level;
    let entry = &mut acct.outbox[i];
    let OutboxState::Sending { first } = entry.state else {
        return;
    };
    match failure {
        SendFailure::NotSent {
            retry_after_secs, ..
        } => {
            if first {
                entry.forget_attempts();
            }
            entry.state = OutboxState::Queued;
            entry.back_off(now, retry_after_secs);
        }
        SendFailure::Refused { error } => {
            entry.forget_attempts();
            entry.state = OutboxState::Failed {
                error: OutboxError::Refused(error),
                retryable: false,
            };
        }
        SendFailure::Unknown { .. } if entry.is_safe_to_send(feature_level, now) => {
            entry.back_off(now, None);
            entry.state = if entry.attempts < MAX_UNANSWERED {
                OutboxState::Queued
            } else {
                OutboxState::Failed {
                    error: OutboxError::MaybeDelivered,
                    retryable: true,
                }
            };
        }
        SendFailure::Unknown { .. } if acct.connection == ConnectionState::Connected => {
            look_for(acct, i, fx);
        }
        SendFailure::Unknown { .. } => entry.state = OutboxState::Unconfirmed,
    }
    save(acct, i, fx);
    drain(acct, now, fx);
}

/// Handles [`ModelInput::SentLookedUp`](crate::ModelInput::SentLookedUp).
pub(crate) fn sent_looked_up(
    acct: &mut AccountState,
    local_id: &str,
    result: Result<Option<MessageId>, String>,
    now: Now,
    fx: &mut Vec<Effect>,
) {
    let Some(i) = position(acct, local_id) else {
        return;
    };
    if acct.outbox[i].state != OutboxState::Unconfirmed {
        return;
    }
    let asks_again = match result {
        Ok(Some(id)) => {
            delivered(acct, i, id, fx);
            return drain(acct, now, fx);
        }
        // The next connection asks again.
        Err(_) if acct.connection != ConnectionState::Connected => return,
        Ok(None) => false,
        Err(_) => {
            let entry = &mut acct.outbox[i];
            entry.back_off(now, None);
            entry.attempts < MAX_UNANSWERED
        }
    };
    if asks_again {
        acct.outbox[i].state = OutboxState::Queued;
    } else {
        acct.outbox[i].state = OutboxState::Failed {
            error: OutboxError::MaybeDelivered,
            retryable: false,
        };
        save(acct, i, fx);
    }
    drain(acct, now, fx);
}

/// The server has the message of entry `i` as `id`.
fn delivered(acct: &mut AccountState, i: usize, id: MessageId, fx: &mut Vec<Effect>) {
    let entry = &mut acct.outbox[i];
    entry.state = OutboxState::Sent(id);
    let new_topic = matches!(entry.draft_key, DraftKey::NewTopic { .. });
    let (local_id, conversation) = (entry.local_id.clone(), entry.conversation.clone());
    forget(&acct.id, local_id, fx);
    let open = acct.active_conversation.as_ref() == Some(&conversation);
    if let ConversationKey::ChannelTopic { channel_id, topic } = &conversation {
        // The message's event, if it came first, names the Topic as the server stored it.
        let from_event = acct
            .topics
            .get(channel_id)
            .and_then(|topics| topics.iter().find(|t| t.max_message_id == id));
        let topic = from_event
            .or_else(|| acct.listed_topic(*channel_id, topic))
            .map_or_else(|| topic.clone(), |t| t.name.clone());
        acct.note_topic(*channel_id, &topic, id);
        if new_topic && let Some(listed) = acct.listed_topic(*channel_id, &topic).cloned() {
            persist_sidebar(
                acct,
                SidebarChange::UpsertTopicMeta(*channel_id, listed),
                fx,
            );
        }
        let stored = ConversationKey::channel_topic(*channel_id, topic);
        if open && stored != conversation {
            return open_conversation(acct, stored, fx);
        }
    } else {
        acct.note_conversation(&conversation, id);
    }
    // A detached window does not take the new message.
    if open && acct.detached_from_live {
        jump_to_latest(acct, fx);
    }
}

/// A message with this ID arrived, with the `local_message_id` of its event if it came from this
/// client.
pub(crate) fn message_arrived(
    acct: &mut AccountState,
    id: MessageId,
    view: Option<&MessageView>,
    local_id: Option<&str>,
    now: Now,
    fx: &mut Vec<Effect>,
) {
    let entry = acct.outbox.iter().position(|e| {
        e.state == OutboxState::Sent(id) || local_id.is_some_and(|local| e.local_id == local)
    });
    let Some(i) = entry else {
        return;
    };
    if !matches!(acct.outbox[i].state, OutboxState::Sent(_)) {
        delivered(acct, i, id, fx);
    } else if let Some(view) = view
        && acct.outbox[i].conversation != view.conversation
    {
        let entry_conv = acct.outbox[i].conversation.clone();
        if let ConversationKey::ChannelTopic { channel_id, topic } = &entry_conv
            && let Some(topics) = acct.topics.get_mut(channel_id)
        {
            topics.retain(|t| !(t.name == *topic && t.max_message_id == id));
        }
        if acct.active_conversation.as_ref() == Some(&entry_conv) {
            open_conversation(acct, view.conversation.clone(), fx);
            acct.messages.upsert(view.clone());
        }
    }
    acct.outbox.remove(i);
    drain(acct, now, fx);
}

/// Handles [`UiAction::RetryOutboxEntry`](crate::UiAction::RetryOutboxEntry).
pub(crate) fn retry(acct: &mut AccountState, local_id: &str, now: Now, fx: &mut Vec<Effect>) {
    let Some(i) = position(acct, local_id) else {
        return;
    };
    let feature_level = acct.feature_level;
    let entry = &mut acct.outbox[i];
    match entry.state {
        OutboxState::Failed { retryable, .. } => {
            if !retryable || !entry.is_safe_to_send(feature_level, now) {
                // A server can answer a key it refused before with the same refusal.
                let Ok(key) = new_uuid_v4() else {
                    return;
                };
                entry.idempotency_key = key;
                entry.forget_attempts();
            }
            entry.state = OutboxState::Queued;
        }
        OutboxState::Queued => {}
        OutboxState::Sending { .. } | OutboxState::Unconfirmed | OutboxState::Sent(_) => return,
    }
    entry.retry_at_ms = None;
    entry.attempts = 0;
    save(acct, i, fx);
    drain(acct, now, fx);
}

/// Handles [`UiAction::CancelOutboxEntry`](crate::UiAction::CancelOutboxEntry): the entry goes, and
/// its text returns to the Draft of its Conversation, before anything written there since.
pub(crate) fn cancel(acct: &mut AccountState, local_id: &str, now: Now, fx: &mut Vec<Effect>) {
    let Some(i) = position(acct, local_id).filter(|i| acct.outbox[*i].can_cancel()) else {
        return;
    };
    let entry = acct.outbox.remove(i);
    let key = DraftKey::Conversation(entry.conversation);
    let text = match acct.drafts.get(&key) {
        Some(draft) if !draft.0.trim().is_empty() => format!("{}\n\n{}", entry.body, draft.0),
        _ => entry.body,
    };
    let text = DraftText(text);
    acct.drafts.insert(key.clone(), text.clone());
    acct.draft_revision += 1;
    fx.push(Effect::PersistDraft {
        account: acct.id.clone(),
        key,
        text,
    });
    // Last, so that a crash cannot lose the text.
    forget(&acct.id, entry.local_id, fx);
    drain(acct, now, fx);
}

/// Handles [`ModelInput::OutboxLoaded`](crate::ModelInput::OutboxLoaded). Entries the Account has
/// already are kept as they are.
pub(crate) fn loaded(
    acct: &mut AccountState,
    entries: Vec<OutboxEntry>,
    now: Now,
    fx: &mut Vec<Effect>,
) {
    for entry in entries {
        if position(acct, &entry.local_id).is_none() {
            acct.outbox.push(entry.after_restart());
        }
    }
    acct.outbox.sort_by_key(|e| e.seq);
    if acct.connection == ConnectionState::Connected {
        connected(acct, now, fx);
    }
}

/// Drops the entries whose message is on screen, and those of Conversations that are not open:
/// opening one loads the message. Then brings [`AccountState::send_state`] up to date.
pub(crate) fn settle(acct: &mut AccountState) {
    if !acct.outbox.is_empty() {
        let (messages, active) = (&acct.messages, acct.active_conversation.as_ref());
        acct.outbox.retain(|e| match e.state {
            OutboxState::Sent(id) => active == Some(&e.conversation) && !messages.contains(id),
            _ => true,
        });
    }
    update_send_state(acct);
}

/// Drops the entries that wait for the event of their message: the queue that held it is gone, and
/// the history fetched next has the message.
pub(crate) fn queue_lost(acct: &mut AccountState) {
    acct.outbox
        .retain(|e| !matches!(e.state, OutboxState::Sent(_)));
}

fn update_send_state(acct: &mut AccountState) {
    let sending = acct
        .outbox
        .iter()
        .find(|e| matches!(e.state, OutboxState::Sending { .. }));
    let state = match (sending, &acct.refused_draft) {
        (Some(e), _) => SendState::Sending {
            key: e.draft_key.clone(),
            body: e.body.clone(),
            to: e.conversation.clone(),
        },
        (None, Some((key, error))) => SendState::Failed {
            key: key.clone(),
            error: error.clone(),
        },
        (None, None) => SendState::Idle,
    };
    if acct.send_state != state {
        acct.send_state = state;
    }
}

/// When the next attempt of an entry that waits for one is due.
pub fn next_outbox_retry(acct: &AccountState) -> Option<u64> {
    if acct.connection != ConnectionState::Connected {
        return None;
    }
    acct.outbox
        .iter()
        .filter(|e| e.state == OutboxState::Queued)
        .find_map(|e| e.retry_at_ms)
}
