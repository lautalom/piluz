//! The message composer: Draft text, the new-Topic name, autocomplete, the emoji picker,
//! attachments, the inline message edit box, and the send and error banners.
//!
//! Keystrokes stay local. `collect_composer_edits` turns changed text into `UiAction`s, and
//! `sync_composer_from_app_state` brings model changes back without touching the sidebar or
//! the message list. Composer text is overwritten from the model only when the active Draft
//! changes or the model bumps `draft_revision`.

use std::collections::BTreeMap;
use std::collections::hash_map::DefaultHasher;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;

use rune::{
    Align, Color, Direction, El, FileDialogOptions, Key, KeyEvent, ScrollSpec, Side, SurfaceFit,
    TextEdit, Tx, col, el, row, text, text_input,
};
use zmodel::{
    AccountId, AccountState, AppState, ChannelId, ConnectionState, ConversationKey, DeleteError,
    DraftKey, DraftText, MessageId, RedactedDraftKey, SendState, UiAction, UploadState, UserId,
    WriteError,
};
use zrender::{Block, RenderDoc};

use crate::autocomplete::{
    AutocompleteSources, Suggestion, Trigger, WILDCARDS, apply_suggestion, detect_trigger,
    replace_range, suggestions,
};
use crate::emoji::{CustomEmojiEntry, EmojiEntry, search_emoji};
use crate::i18n::{Tr, t};
use crate::intent::HostIntent;
use crate::shortcuts::modifier_name;
use crate::state::{
    DraftRow, HasViewState, PiluzViewState, SignInPrompt, SignInReason, display_topic,
    project_drafts,
};
use crate::theme::{BODY, HEADING, Palette, SMALL};
use crate::view::{current_unix_secs, format_message_time, push_action};

/// Rows the autocomplete popup lists.
pub const AUTOCOMPLETE_LIMIT: usize = 8;
/// Emoji the picker shows for one search.
pub const EMOJI_PICKER_LIMIT: usize = 48;
/// The height the emoji picker shrinks to when a long Draft needs the room: its title, its search
/// field, and one row of emoji.
pub(crate) const EMOJI_PICKER_MIN_HEIGHT: f32 = 120.0;

/// A file the user attached to a Draft of `account`, waiting for `app` to upload it there, even
/// when another Organization is active by then. `Debug` prints the path's length, never the path.
#[derive(Clone, PartialEq, Eq)]
pub struct PendingUpload {
    pub account: AccountId,
    pub key: DraftKey,
    pub path: PathBuf,
}

impl fmt::Debug for PendingUpload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingUpload")
            .field("account", &self.account)
            .field("key", &RedactedDraftKey(&self.key))
            .field("path_len", &self.path.as_os_str().len())
            .finish()
    }
}

/// Where the composer's text goes.
#[derive(Clone, PartialEq, Eq)]
pub enum ComposerMode {
    /// A reply in the open Conversation.
    Reply(ConversationKey),
    /// A message starting a Topic the user names in the composer.
    NewTopic {
        channel_id: ChannelId,
        channel_name: String,
    },
}

impl fmt::Debug for ComposerMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ComposerMode::Reply(key) => f
                .debug_tuple("Reply")
                .field(&RedactedDraftKey(&DraftKey::Conversation(key.clone())))
                .finish(),
            ComposerMode::NewTopic { channel_id, .. } => f
                .debug_struct("NewTopic")
                .field("channel_id", channel_id)
                .finish_non_exhaustive(),
        }
    }
}

impl ComposerMode {
    pub fn draft_key(&self) -> DraftKey {
        match self {
            ComposerMode::Reply(key) => DraftKey::Conversation(key.clone()),
            ComposerMode::NewTopic { channel_id, .. } => DraftKey::NewTopic {
                channel_id: *channel_id,
            },
        }
    }
}

/// The open autocomplete popup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutocompleteState {
    pub trigger: Trigger,
    pub items: Vec<Suggestion>,
    pub selected: usize,
}

/// What a pick in the emoji picker does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmojiPickerTarget {
    /// Insert `:name: ` at the composer caret.
    Composer,
    /// Toggle the user's reaction on this message.
    Reaction(MessageId),
}

/// The open emoji picker. `Debug` omits the search text.
#[derive(Clone, PartialEq)]
pub struct EmojiPickerState {
    pub target: EmojiPickerTarget,
    pub search: TextEdit,
}

impl fmt::Debug for EmojiPickerState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EmojiPickerState")
            .field("target", &self.target)
            .field("search_len", &self.search.text.len())
            .finish()
    }
}

/// The composer below the message list. `Debug` omits the Draft text, the Topic name, error
/// reasons, and every mirrored Draft.
#[derive(Clone, Default)]
pub struct ComposerState {
    /// `None` when no Conversation is open and no new Topic was started.
    pub mode: Option<ComposerMode>,
    pub body: TextEdit,
    /// The Topic name in [`ComposerMode::NewTopic`].
    pub new_topic: TextEdit,
    /// The body text last sent to the model as `EditDraft`, or loaded from it.
    pub last_emitted_body: String,
    /// The Topic name last sent as `SetNewTopicName`, or loaded from the model.
    pub last_emitted_topic: String,
    /// The Account's send state, which can belong to another Draft than the one shown. Views go
    /// through [`SendState::for_composer`] when they draw it, as the Draft can change without a
    /// model sync.
    pub send_state: SendState,
    pub upload_state: UploadState,
    /// A failed edit, delete, or reaction, until dismissed.
    pub write_error: Option<WriteError>,
    pub reminder_set_for: Option<i64>,
    pub scheduled_set_for: Option<i64>,
    /// Whether the active Draft currently has an in-flight `POST /scheduled_messages` request.
    pub pending_schedule: bool,
    /// The file picker could not open.
    pub attach_error: Option<String>,
    /// The file picker is on screen, or about to be. Only one opens at a time.
    pub(crate) file_dialog_open: bool,
    pub autocomplete: Option<AutocompleteState>,
    pub sources: AutocompleteSources,
    account: Option<AccountId>,
    conversation: Option<ConversationKey>,
    loaded_key: Option<DraftKey>,
    draft_revision: u64,
    /// The model's Drafts as of `draft_revision`, kept current with the edits sent since.
    pub(crate) drafts: BTreeMap<DraftKey, String>,
    topic_names: BTreeMap<ChannelId, String>,
    sources_signature: u64,
    /// Start byte of a trigger the user dismissed with Escape; it stays closed until the
    /// caret leaves it.
    dismissed_trigger: Option<usize>,
}

impl fmt::Debug for ComposerState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ComposerState")
            .field("mode", &self.mode)
            .field("body_len", &self.body.text.len())
            .field("new_topic_len", &self.new_topic.text.len())
            .field("sending", &self.send_state.is_sending())
            .field(
                "send_failed",
                &matches!(self.send_state, SendState::Failed { .. }),
            )
            .field(
                "uploading",
                &matches!(self.upload_state, UploadState::Uploading),
            )
            .field(
                "upload_failed",
                &matches!(self.upload_state, UploadState::Failed { .. }),
            )
            .field("has_write_error", &self.write_error.is_some())
            .field("reminder_set_for", &self.reminder_set_for)
            .field("scheduled_set_for", &self.scheduled_set_for)
            .field("pending_schedule", &self.pending_schedule)
            .field("file_dialog_open", &self.file_dialog_open)
            .field("autocomplete", &self.autocomplete)
            .field("sources", &self.sources)
            .field("drafts", &self.drafts.len())
            .finish_non_exhaustive()
    }
}

/// The inline edit box of a message the user is editing. `Debug` omits the text and the
/// error reason.
#[derive(Clone, Default)]
pub struct EditBoxState {
    pub message_id: Option<MessageId>,
    pub loading: bool,
    /// `text` came from the message. When loading failed there is nothing to edit.
    pub loaded: bool,
    pub saving: bool,
    pub error: Option<String>,
    pub text: TextEdit,
    /// The text last sent as `UpdateEditContent`, or loaded from the model.
    pub last_emitted_edit: String,
}

impl fmt::Debug for EditBoxState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EditBoxState")
            .field("message_id", &self.message_id)
            .field("loading", &self.loading)
            .field("loaded", &self.loaded)
            .field("saving", &self.saving)
            .field("has_error", &self.error.is_some())
            .field("text_len", &self.text.text.len())
            .finish()
    }
}

fn sources_signature(acct: &AccountState, tr: Tr) -> u64 {
    let mut h = DefaultHasher::new();
    acct.id.as_str().hash(&mut h);
    tr.id().hash(&mut h);
    for u in acct.users.values().filter(|u| u.is_active) {
        u.id.0.hash(&mut h);
        u.full_name.hash(&mut h);
    }
    0x_feed_u16.hash(&mut h);
    for c in acct.channels.values().filter(|c| c.subscribed) {
        c.id.0.hash(&mut h);
        c.name.hash(&mut h);
    }
    0x_cafe_u16.hash(&mut h);
    for (id, topics) in &acct.topics {
        id.0.hash(&mut h);
        topics.len().hash(&mut h);
        for t in topics {
            t.name.hash(&mut h);
        }
    }
    0x_babe_u16.hash(&mut h);
    for e in acct.active_custom_emoji() {
        e.id.hash(&mut h);
        e.name.hash(&mut h);
        e.source_url.hash(&mut h);
    }
    h.finish()
}

fn build_sources(acct: &AccountState, tr: Tr) -> AutocompleteSources {
    AutocompleteSources {
        users: acct
            .users
            .values()
            .filter(|u| u.is_active)
            .map(|u| (u.id, u.full_name.clone()))
            .collect(),
        channels: acct
            .channels
            .values()
            .filter(|c| c.subscribed)
            .map(|c| (c.id, c.name.clone()))
            .collect(),
        topics: acct
            .topics
            .iter()
            .map(|(id, topics)| (*id, topics.iter().map(|t| t.name.clone()).collect()))
            .collect(),
        empty_topic: display_topic(tr, "").to_owned(),
        custom_emoji: acct
            .active_custom_emoji_with_urls()
            .map(|(e, image_url)| CustomEmojiEntry {
                id: e.id.clone(),
                name: e.name.clone(),
                image_url,
            })
            .collect(),
    }
}

/// `body` in a fenced block that opens with `info`. The fence is longer than any run of backticks in
/// `body`, so nothing in it ends the block.
fn fenced(info: &str, body: &str) -> String {
    let body = body.trim_end();
    let longest = crate::render_doc::max_backtick_run(body);
    let fence = "`".repeat(longest.saturating_add(1).max(3));
    format!("{fence}{info}\n{body}\n{fence}\n")
}

/// Adds the text of `blocks` as a quote holds it: plain, but with every spoiler still a spoiler, so
/// that the quote does not show what the message hides.
fn push_quoted(blocks: &[Block], out: &mut String) {
    for block in blocks {
        match block {
            Block::Spoiler { header, content } => {
                let mut title = String::new();
                Block::Paragraph(header.clone()).push_text(&mut title);
                // Zulip does not take a line for the start of a spoiler when its title has one of
                // these, and the content would be in the open.
                let title = title.replace(['`', '~'], "");
                let info: Vec<&str> = ["spoiler"]
                    .into_iter()
                    .chain(title.split_whitespace())
                    .collect();
                let mut body = String::new();
                push_quoted(content, &mut body);
                out.push_str(&fenced(&info.join(" "), &body));
            }
            Block::Quote(inner) => push_quoted(inner, out),
            Block::List { items, .. } => items.iter().for_each(|item| push_quoted(item, out)),
            _ => {
                let mut text = String::new();
                block.push_text(&mut text);
                for line in text.split_inclusive('\n') {
                    // At the start of a line these would open a code block, and a spoiler after it
                    // would be part of the code. Zulip looks for them only there.
                    if line.starts_with("```") || line.starts_with("~~~") {
                        out.push(' ');
                    }
                    out.push_str(line);
                }
            }
        }
    }
}

/// A Zulip quote of `body`, which `sender` wrote. The mention is silent.
pub(crate) fn quote_block(sender: &str, sender_id: UserId, said: &str, body: &RenderDoc) -> String {
    let mut text = String::new();
    push_quoted(&body.blocks, &mut text);
    let quote = fenced("quote", &text);
    format!("@_**{sender}|{}** {said}:\n{quote}", sender_id.0)
}

pub(crate) fn with_quote(mut draft: String, quote: &str) -> String {
    if !draft.is_empty() && !draft.ends_with('\n') {
        draft.push('\n');
    }
    draft.push_str(quote);
    draft
}

impl PiluzViewState {
    /// The Draft the composer writes to, if any.
    pub fn active_draft_key(&self) -> Option<DraftKey> {
        self.composer.mode.as_ref().map(ComposerMode::draft_key)
    }

    pub fn waiting_drafts(&self) -> impl Iterator<Item = &DraftRow> {
        let typing_in = self.active_draft_key();
        self.draft_rows
            .iter()
            .filter(move |row| Some(&row.key) != typing_in.as_ref())
    }

    /// The Account and Draft a file attached now belongs to.
    fn upload_target(&self) -> Option<(AccountId, DraftKey)> {
        Some((self.composer.account.clone()?, self.active_draft_key()?))
    }

    /// Whether the message being edited is in the open list, with its text loaded or not, the list
    /// draws messages, and no sidebar covers it. The model keeps an edit open when the user moves
    /// to another view.
    pub(crate) fn edit_box_shown(&self) -> bool {
        !self.sidebar_covers_conversation()
            && !self.lists_topics_compactly()
            && self
                .edit_box
                .message_id
                .is_some_and(|id| self.conversation.messages.iter().any(|m| m.is_own(id)))
    }

    /// Queues `EditDraft`, `SetNewTopicName`, and `UpdateEditContent` for text that changed
    /// since it was last sent or loaded, then refreshes autocomplete for the caret.
    pub fn collect_composer_edits(&mut self) {
        if let Some(key) = self.active_draft_key() {
            let c = &mut self.composer;
            if c.body.text != c.last_emitted_body {
                c.last_emitted_body.clone_from(&c.body.text);
                if c.body.text.is_empty() {
                    c.drafts.remove(&key);
                } else {
                    c.drafts.insert(key.clone(), c.body.text.clone());
                }
                let text = DraftText(c.body.text.clone());
                self.push_action(UiAction::EditDraft { key, text });
            }
        }
        if let Some(ComposerMode::NewTopic { channel_id, .. }) = self.composer.mode {
            let c = &mut self.composer;
            if c.new_topic.text != c.last_emitted_topic {
                c.last_emitted_topic.clone_from(&c.new_topic.text);
                if c.new_topic.text.is_empty() {
                    c.topic_names.remove(&channel_id);
                } else {
                    c.topic_names.insert(channel_id, c.new_topic.text.clone());
                }
                let topic = c.new_topic.text.clone();
                self.push_action(UiAction::SetNewTopicName { channel_id, topic });
            }
        }
        let eb = &mut self.edit_box;
        // The model ignores `UpdateEditContent` while a save is in flight, so nothing is sent
        // then; the edit box is read-only meanwhile.
        if eb.message_id.is_some()
            && eb.loaded
            && !eb.saving
            && eb.text.text != eb.last_emitted_edit
        {
            eb.last_emitted_edit.clone_from(&eb.text.text);
            let text = DraftText(eb.text.text.clone());
            self.push_action(UiAction::UpdateEditContent(text));
        }
        self.refresh_autocomplete();
    }

    /// Opens, updates, or closes the autocomplete popup for the trigger at the caret.
    pub fn refresh_autocomplete(&mut self) {
        let c = &mut self.composer;
        let body = &c.body;
        let trigger = (c.mode.is_some() && body.anchor == body.focus)
            .then(|| detect_trigger(&body.text, body.focus))
            .flatten();
        let Some(trigger) = trigger else {
            c.autocomplete = None;
            c.dismissed_trigger = None;
            return;
        };
        if c.dismissed_trigger == Some(trigger.start) {
            c.autocomplete = None;
            return;
        }
        c.dismissed_trigger = None;
        let items = suggestions(&trigger, &c.sources, AUTOCOMPLETE_LIMIT);
        if items.is_empty() {
            c.autocomplete = None;
            return;
        }
        let selected = match &c.autocomplete {
            Some(old) if old.trigger.start == trigger.start && old.trigger.kind == trigger.kind => {
                old.selected.min(items.len() - 1)
            }
            _ => 0,
        };
        c.autocomplete = Some(AutocompleteState {
            trigger,
            items,
            selected,
        });
    }

    /// Moves the autocomplete selection by `delta`, wrapping at both ends.
    pub fn move_autocomplete_selection(&mut self, delta: isize) {
        if let Some(ac) = self.composer.autocomplete.as_mut() {
            let n = ac.items.len().max(1) as isize;
            ac.selected = (ac.selected as isize + delta).rem_euclid(n) as usize;
        }
    }

    /// Closes the popup until the caret leaves the current trigger.
    pub fn dismiss_autocomplete(&mut self) {
        let c = &mut self.composer;
        if let Some(ac) = c.autocomplete.take() {
            c.dismissed_trigger = Some(ac.trigger.start);
        }
    }

    /// Replaces the trigger with the selected suggestion and moves the caret after it.
    pub fn accept_autocomplete(&mut self) {
        let Some(ac) = self.composer.autocomplete.take() else {
            return;
        };
        let Some(choice) = ac.items.get(ac.selected) else {
            return;
        };
        let (text, caret) = apply_suggestion(&self.composer.body.text, &ac.trigger, choice);
        self.composer.body.replace_text_recorded(text);
        self.composer.body.set_caret(caret);
        self.collect_composer_edits();
    }

    /// Inserts `insert` over the composer selection, as an undoable step.
    pub fn insert_into_composer(&mut self, insert: &str) {
        if self.composer.mode.is_none() {
            return;
        }
        let (a, b) = self.composer.body.range();
        let (text, caret) = replace_range(&self.composer.body.text, a, b, insert);
        self.composer.body.replace_text_recorded(text);
        self.composer.body.set_caret(caret);
        self.collect_composer_edits();
    }

    /// Whether a message on screen can be quoted: there is a Draft to put the quote in.
    pub(crate) fn can_quote(&self) -> bool {
        self.composer.mode.is_some() && !self.hides_composer()
    }

    /// Adds the active Account's message `id` to the end of the Draft as a quote, on a line of its
    /// own, as an undoable step. Returns whether it did.
    pub(crate) fn quote_message(&mut self, id: MessageId) -> bool {
        if !self.can_quote() {
            return false;
        }
        let Some(m) = self.conversation.messages.iter().find(|m| m.is_own(id)) else {
            return false;
        };
        let quote = quote_block(&m.sender, m.sender_id, "said", &m.body);
        let text = with_quote(self.composer.body.text.clone(), &quote);
        let end = text.len();
        self.composer.body.replace_text_recorded(text);
        self.composer.body.set_caret(end);
        self.collect_composer_edits();
        true
    }

    /// Queues `SendDraft` for the active Draft when it holds more than whitespace, and empties the
    /// composer: what the user types next is a new message, also before the model has taken this
    /// one. A Draft it does not take comes back with the next `draft_revision`.
    pub fn submit_draft(&mut self) {
        self.collect_composer_edits();
        if self.composer.pending_schedule {
            return;
        }
        let Some(key) = self.active_draft_key() else {
            return;
        };
        if self.composer.body.text.trim().is_empty() {
            return;
        }
        self.push_action(UiAction::SendDraft(key.clone()));
        self.composer.drafts.remove(&key);
        self.load_composer_text();
    }

    /// Switches the composer to a new Topic in `channel_id`, loading any saved Draft for it.
    pub fn enter_new_topic(&mut self, channel_id: ChannelId, channel_name: String) {
        self.leave_sidebar();
        self.composer.mode = Some(ComposerMode::NewTopic {
            channel_id,
            channel_name,
        });
        self.load_composer_text();
    }

    /// Returns from a new Topic to replying in the open Conversation.
    pub fn leave_new_topic(&mut self) {
        self.composer.mode = self.composer.conversation.clone().map(ComposerMode::Reply);
        self.load_composer_text();
    }

    /// Picks `entry` for the open emoji picker's target and closes the picker.
    pub fn pick_emoji(&mut self, entry: &EmojiEntry) {
        let Some(picker) = self.emoji_picker.take() else {
            return;
        };
        match picker.target {
            EmojiPickerTarget::Composer => {
                self.insert_into_composer(&format!(":{}: ", entry.name()));
            }
            EmojiPickerTarget::Reaction(message_id) => {
                self.push_action(UiAction::ToggleReaction {
                    message_id,
                    emoji_name: entry.name().to_owned(),
                    emoji_code: entry.emoji_code().to_owned(),
                    reaction_type: entry.reaction_type().to_owned(),
                });
            }
        }
    }

    /// The emoji the open picker lists for its search, or none while it is closed.
    pub(crate) fn picker_emoji(&self) -> Vec<EmojiEntry> {
        let Some(picker) = &self.emoji_picker else {
            return Vec::new();
        };
        search_emoji(
            &picker.search.text,
            &self.composer.sources.custom_emoji,
            EMOJI_PICKER_LIMIT,
        )
    }

    /// Opens the emoji picker for `target`, replacing any open one.
    pub fn open_emoji_picker(&mut self, target: EmojiPickerTarget) {
        self.emoji_picker = Some(EmojiPickerState {
            target,
            search: TextEdit::default(),
        });
    }

    /// Fills the body and Topic name from the mirrored Drafts for the active Draft key.
    pub(crate) fn load_composer_text(&mut self) {
        let key = self.active_draft_key();
        let c = &mut self.composer;
        let body = key
            .as_ref()
            .and_then(|k| c.drafts.get(k))
            .cloned()
            .unwrap_or_default();
        if c.body.text != body {
            c.body.replace_text(body.clone());
        }
        c.last_emitted_body = body;
        let topic = match &c.mode {
            Some(ComposerMode::NewTopic { channel_id, .. }) => {
                c.topic_names.get(channel_id).cloned().unwrap_or_default()
            }
            _ => String::new(),
        };
        if c.new_topic.text != topic {
            c.new_topic.replace_text(topic.clone());
        }
        c.last_emitted_topic = topic;
        c.loaded_key = key;
        c.autocomplete = None;
        c.dismissed_trigger = None;
    }

    /// Takes over the Drafts, the new Topic's name, and the text of the edit box from `app` where
    /// they differ. A window whose Account another window shows too calls this when text was typed
    /// there, which changes no `draft_revision`. Call [`Self::collect_composer_edits`] and apply
    /// its actions first, or text typed here is lost.
    pub fn adopt_typed_text(&mut self, app: &AppState) {
        let acct = app.active();
        let Some(acct) = acct.filter(|a| self.composer.account.as_ref() == Some(&a.id)) else {
            return;
        };
        let c = &mut self.composer;
        let known = |(key, text): (&DraftKey, &DraftText)| c.drafts.get(key) == Some(&text.0);
        let same_drafts = c.drafts.len() == acct.drafts.len() && acct.drafts.iter().all(known);
        if !same_drafts || c.topic_names != acct.new_topic_names {
            c.drafts = acct
                .drafts
                .iter()
                .map(|(k, v)| (k.clone(), v.0.clone()))
                .collect();
            c.topic_names.clone_from(&acct.new_topic_names);
            self.load_composer_text();
        }
        let eb = &mut self.edit_box;
        if let Some(editing) = &acct.editing
            && eb.loaded
            && eb.message_id == Some(editing.message_id)
            && eb.text.text != editing.content.0
        {
            eb.text.replace_text(editing.content.0.clone());
            eb.last_emitted_edit.clone_from(&editing.content.0);
        }
    }

    /// Brings composer, Draft, send, upload, write-error, edit-box, status, and autocomplete
    /// state over from `app`, without projecting the sidebar or the messages.
    ///
    /// Composer text is replaced only when the active Draft key changes or the model bumped
    /// `draft_revision`; ordinary typing never round-trips. `messages_version` changes only
    /// when the edit box opens, closes, or changes its loading, saving, or error state.
    pub fn sync_composer_from_app_state(&mut self, app: &AppState) {
        self.sync_composer_inner(app, false);
    }

    /// Shows the new Topics that opened since the last sync because their first message was sent:
    /// expands their Channels, and turns the new-Topic composer into a reply. Comparing the open
    /// Conversation is not enough, as the Topic can have been open before the send.
    pub(crate) fn follow_new_topics(&mut self, app: &AppState) {
        for acct in &app.accounts {
            let seen = self.new_topics_seen.get(&acct.id).copied();
            if seen.unwrap_or_default() == acct.new_topics_opened {
                continue;
            }
            self.new_topics_seen
                .insert(acct.id.clone(), acct.new_topics_opened);
            let Some(conv) = &acct.active_conversation else {
                continue;
            };
            if let ConversationKey::ChannelTopic { channel_id, .. } = conv
                && let Some(collapsed) = self.collapsed_channels.get_mut(&acct.id)
            {
                collapsed.remove(channel_id);
            }
            let c = &mut self.composer;
            if c.account.as_ref() == Some(&acct.id)
                && matches!(c.mode, Some(ComposerMode::NewTopic { .. }))
            {
                c.mode = Some(ComposerMode::Reply(conv.clone()));
            }
        }
    }

    pub(crate) fn sync_composer_inner(&mut self, app: &AppState, rebuild_sources: bool) {
        self.status.connection = app.active().map(|a| a.connection).unwrap_or_default();
        self.status.has_accounts = !app.accounts.is_empty();
        self.follow_new_topics(app);
        let Some(acct) = app.active() else {
            let signed_out_now = self.composer.account.is_some();
            self.composer = ComposerState {
                file_dialog_open: self.composer.file_dialog_open,
                ..ComposerState::default()
            };
            self.draft_rows.clear();
            self.clear_account_ui();
            self.load_composer_text();
            self.sync_edit_box(None, signed_out_now);
            return;
        };
        let account_changed = self.composer.account.as_ref() != Some(&acct.id);
        if account_changed {
            self.clear_account_ui();
        }
        let tr = self.tr();
        self.draft_rows = project_drafts(acct, tr);
        let c = &mut self.composer;
        let mut reload = false;
        if account_changed || c.draft_revision != acct.draft_revision {
            c.drafts = acct
                .drafts
                .iter()
                .map(|(k, v)| (k.clone(), v.0.clone()))
                .collect();
            c.topic_names.clone_from(&acct.new_topic_names);
            c.account = Some(acct.id.clone());
            c.draft_revision = acct.draft_revision;
            reload = true;
        }
        if account_changed || c.conversation != acct.active_conversation {
            c.conversation.clone_from(&acct.active_conversation);
            c.mode = c.conversation.clone().map(ComposerMode::Reply);
            reload = true;
        }
        if c.send_state != acct.send_state {
            c.send_state.clone_from(&acct.send_state);
        }
        if c.upload_state != acct.upload_state {
            c.upload_state.clone_from(&acct.upload_state);
        }
        if c.write_error != acct.write_error {
            c.write_error.clone_from(&acct.write_error);
        }
        c.reminder_set_for = acct.reminder_set_for;
        c.scheduled_set_for = acct.scheduled_set_for;
        c.pending_schedule = c
            .mode
            .as_ref()
            .is_some_and(|mode| acct.pending_schedules.contains_key(&mode.draft_key()));
        let signature = sources_signature(acct, tr);
        if rebuild_sources || account_changed || c.sources_signature != signature {
            let sources = build_sources(acct, tr);
            if c.sources != sources {
                c.sources = sources;
            }
            c.sources_signature = signature;
        }
        let key_changed = c.loaded_key != c.mode.as_ref().map(ComposerMode::draft_key);
        self.sync_edit_box(acct.editing.as_ref(), account_changed);
        if reload || key_changed {
            self.load_composer_text();
        }
    }

    /// Drops UI state that belongs to the Organization being left: the emoji picker, a pending
    /// Delete confirmation, a file picker error, open spoilers, decoded images, and the
    /// virtual-view state listed on `clear_virtual_view_ui`. The message list starts over, too, as
    /// both Organizations can have the same Conversation open. Spoilers go because another server
    /// can use the same message IDs. Images go because each Organization decides which URLs may
    /// load, so one must never show what another one downloaded.
    fn clear_account_ui(&mut self) {
        self.clear_account_overlays();
        self.list_epoch = self.list_epoch.wrapping_add(1);
        self.emoji_picker = None;
        self.composer.attach_error = None;
        self.picture_picker_failed = false;
        let had_media = self.clear_media();
        let had_spoilers =
            !(self.open_spoilers.is_empty() && self.open_foreign_spoilers.is_empty());
        self.open_spoilers.clear();
        self.open_foreign_spoilers.clear();
        if self.confirm_delete.take().is_some() || had_media || had_spoilers {
            self.messages_version = self.messages_version.wrapping_add(1);
        }
        self.clear_virtual_view_ui();
    }

    /// Mirrors the model's edit box. `force` reloads it even when the flags and message ID
    /// match, as after switching Organizations, where message IDs can collide.
    fn sync_edit_box(&mut self, editing: Option<&zmodel::EditMessageState>, force: bool) {
        let eb = &mut self.edit_box;
        let message_id = editing.map(|e| e.message_id);
        let loading = editing.is_some_and(|e| e.loading);
        let loaded = editing.is_some_and(|e| e.loaded);
        let saving = editing.is_some_and(|e| e.saving);
        let error = editing.and_then(|e| e.error.clone());
        let changed = eb.message_id != message_id
            || eb.loading != loading
            || eb.loaded != loaded
            || eb.saving != saving
            || eb.error != error;
        // Forcing matters only when an edit box is open: the same message ID in another
        // Organization holds different content.
        if !changed && !(force && message_id.is_some()) {
            return;
        }
        let reload = force || eb.message_id != message_id || eb.loaded != loaded;
        let mut focus_edit = false;
        if reload {
            let content = editing.map(|e| e.content.0.clone()).unwrap_or_default();
            if eb.text.text != content {
                eb.text.replace_text(content.clone());
            }
            if loaded {
                eb.text.set_caret(content.len());
            }
            focus_edit = loaded && error.is_none();
            eb.last_emitted_edit = content;
        }
        eb.message_id = message_id;
        eb.loading = loading;
        eb.loaded = loaded;
        eb.saving = saving;
        eb.error = error;
        if reload {
            self.frame_commands.focus_edit_input = focus_edit;
        }
        if message_id.is_some() {
            self.confirm_delete = None;
        }
        self.messages_version = self.messages_version.wrapping_add(1);
    }
}

// Views.

/// A labelled button. `a11y` is its accessible name, which starts with the visible `label`.
pub(crate) fn small_button(
    p: &Palette,
    key: &'static str,
    label: &str,
    a11y: &str,
    primary: bool,
) -> El {
    el().key(key)
        .role("button")
        .label(a11y.to_owned())
        .h(28.0)
        .px(10.0)
        .radius(6.0)
        .center()
        .fill(if primary { p.accent } else { p.raised })
        .hover(if primary { p.mention_text } else { p.hairline })
        .child(
            text(label.to_owned())
                .key("text")
                .font(SMALL)
                .color(if primary { p.accent_text } else { p.text })
                .a11y_hidden(),
        )
}

pub(crate) fn action_button(p: &Palette, key: &'static str, label: &str, a11y: &str) -> El {
    el().key(key)
        .role("button")
        .label(a11y.to_owned())
        .h(24.0)
        .min_w(24.0)
        .px(8.0)
        .radius(6.0)
        .center()
        .fill(p.raised)
        .hover(p.hairline)
        .child(
            text(label.to_owned())
                .key("text")
                .font(SMALL)
                .color(p.text_muted)
                .a11y_hidden(),
        )
}

/// The box of a banner, without its text. `message` is its accessible name.
fn banner_box(
    p: &Palette,
    key: &'static str,
    role: &'static str,
    message: &str,
    danger: bool,
) -> El {
    // Only an error is outlined.
    let (fill, border) = if danger {
        (p.danger.alpha(0.15), p.danger)
    } else {
        (p.raised, Color::TRANSPARENT)
    };
    row()
        .key(key)
        .role(role)
        .label(message.to_owned())
        .w_full()
        .min_h(30.0)
        .px(10.0)
        .py(4.0)
        .gap(8.0)
        .center_y()
        .radius(6.0)
        .fill(fill)
        .border(1.0, border)
}

pub(crate) fn banner(
    p: &Palette,
    key: &'static str,
    role: &'static str,
    message: &str,
    danger: bool,
) -> El {
    banner_box(p, key, role, message, danger).flex_wrap().child(
        text(message.to_owned())
            .key("text")
            .font(SMALL)
            .color(p.text)
            .grow(1.0)
            // Next to too little text, the button wraps onto a line of its own.
            .min_w_frac(0.6)
            .wrap_anywhere()
            .a11y_hidden(),
    )
}

fn banners<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Vec<El> {
    let tr = v.tr();
    let c = &v.composer;
    let mut out = Vec::new();
    let retry = t!(tr, "composer.retry");
    let dismiss = t!(tr, "composer.dismiss");
    match c.send_state.for_composer(v.active_draft_key().as_ref()) {
        // The message list shows what is on its way.
        SendState::Idle | SendState::Sending { .. } => {}
        SendState::Failed { key, error } => {
            let key = key.clone();
            out.push(banner(p, "send-error", "alert", error, true).child(
                small_button(p, "retry", retry, retry, false).on_press(move |s: &mut S| {
                    s.view_state_mut()
                        .push_action(UiAction::RetrySend(key.clone()));
                }),
            ));
        }
    }
    match &c.upload_state {
        UploadState::Idle => {}
        UploadState::Uploading => {
            out.push(banner(
                p,
                "upload-status",
                "status",
                t!(tr, "composer.uploading"),
                false,
            ));
        }
        UploadState::Failed { reason } => {
            out.push(banner(p, "upload-error", "alert", reason, true));
        }
    }
    if let Some(reason) = &c.attach_error {
        out.push(banner(p, "attach-error", "alert", reason, true).child(
            small_button(p, "dismiss", dismiss, dismiss, false).on_press(|s: &mut S| {
                s.view_state_mut().composer.attach_error = None;
            }),
        ));
    }
    out
}

/// A failed edit, delete, or reaction with its Dismiss button. Drawn above the composer by
/// the Conversation pane, so it shows in the read-only views too.
pub(crate) fn write_error_banner<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Option<El> {
    let tr = v.tr();
    let failed;
    let reason = match v.composer.write_error.as_ref()? {
        WriteError::Delete(DeleteError::Gone) => t!(tr, "message.delete_gone"),
        WriteError::Delete(DeleteError::TooLate) => t!(tr, "message.delete_too_late"),
        WriteError::Delete(DeleteError::NotAllowed) => t!(tr, "message.delete_not_allowed"),
        WriteError::Delete(DeleteError::Archived) => t!(tr, "message.delete_archived"),
        WriteError::Delete(DeleteError::Unexplained) => t!(tr, "message.delete_unexplained"),
        WriteError::DeleteFailed(error) => {
            failed = t!(tr, "message.delete_failed", error = error);
            &failed
        }
        WriteError::Other(text) => text,
    };
    let dismiss = t!(tr, "composer.dismiss");
    Some(banner(p, "write-error", "alert", reason, true).child(
        small_button(p, "dismiss", dismiss, dismiss, false).on_press(|s: &mut S| {
            s.view_state_mut().push_action(UiAction::DismissWriteError);
        }),
    ))
}

pub(crate) fn reminder_banner<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Option<El> {
    let at = v.composer.reminder_set_for?;
    let tr = v.tr();
    let now = v.timestamp_now_secs.unwrap_or_else(current_unix_secs);
    let time = format_message_time(tr, at, now, v.timestamp_tz);
    let dismiss = t!(tr, "composer.dismiss");
    let message = t!(tr, "message.reminder_set", time = time);
    Some(
        banner(p, "reminder-set", "status", &message, false).child(
            small_button(p, "dismiss", dismiss, dismiss, false)
                .on_press(push_action::<S>(UiAction::DismissReminderNotice)),
        ),
    )
}

pub(crate) fn scheduled_banner<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Option<El> {
    let at = v.composer.scheduled_set_for?;
    let tr = v.tr();
    let now = v.timestamp_now_secs.unwrap_or_else(current_unix_secs);
    let time = format_message_time(tr, at, now, v.timestamp_tz);
    let dismiss = t!(tr, "composer.dismiss");
    let message = t!(tr, "composer.scheduled_set", time = time);
    Some(
        banner(p, "scheduled-set", "status", &message, false).child(
            small_button(p, "dismiss", dismiss, dismiss, false)
                .on_press(push_action::<S>(UiAction::DismissScheduledNotice)),
        ),
    )
}

/// A failed fetch with its Retry button. Shown only while connected: offline the button could
/// do nothing, and the model fetches everything that failed again on the next connection.
fn shows_fetch_error(v: &PiluzViewState, failed: bool) -> bool {
    failed && v.status.connection == ConnectionState::Connected
}

fn retry_fetches<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let retry = t!(v.tr(), "composer.retry");
    small_button(p, "retry", retry, retry, false).on_press(|s: &mut S| {
        s.view_state_mut().push_action(UiAction::RetryFailedFetches);
    })
}

/// Says that messages of the open Conversation or feed did not load.
pub(crate) fn load_error_banner<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Option<El> {
    shows_fetch_error(v, v.conversation.load_failed).then(|| {
        let message = t!(v.tr(), "fetch.messages_failed");
        banner(p, "load-error", "alert", message, true).child(retry_fetches::<S>(p, v))
    })
}

/// Says that some Channel's Topic list did not load. Drawn in the sidebar.
pub(crate) fn topics_error_banner<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Option<El> {
    shows_fetch_error(v, v.sidebar.topics_failed).then(|| {
        let message = t!(v.tr(), "fetch.topics_failed");
        banner_box(p, "topics-error", "alert", message, true)
            .help(message)
            .child(
                text(message)
                    .key("text")
                    .font(SMALL)
                    .color(p.text)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate()
                    .a11y_hidden(),
            )
            .child(retry_fetches::<S>(p, v).shrink_by(0.0))
    })
}

/// Why the Organization on screen needs a new sign-in, if it does.
pub(crate) fn sign_in_prompt(v: &PiluzViewState) -> Option<&SignInPrompt> {
    v.active_account()
        .and_then(|id| v.shared.sign_in_required.get(id))
}

/// Says why the Account needs a new sign-in. The button opens the login form with the server
/// filled in.
pub(crate) fn signed_out_banner<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Option<El> {
    let prompt = sign_in_prompt(v)?;
    let tr = v.tr();
    let message = match prompt.reason {
        SignInReason::AuthRejected => t!(tr, "account.signed_out"),
        SignInReason::MissingCredentials => t!(tr, "account.sign_in_missing"),
        SignInReason::KeychainError => t!(tr, "account.sign_in_keychain_error"),
    };
    let sign_in = t!(tr, "login.sign_in");
    let realm = prompt.realm_url.clone();
    Some(
        banner(p, "signed-out", "alert", message, true).child(
            small_button(p, "sign-in-again", sign_in, sign_in, true)
                .on_press(move |s: &mut S| s.view_state_mut().open_login_for(&realm)),
        ),
    )
}

/// Moves focus to the composer's text. Clicking a button takes focus away from it, and keys
/// typed after that run the window's single-key shortcuts.
pub(crate) fn focus_body(tx: &mut Tx) {
    tx.focus_in("composer", "body", false);
}

/// Closes the emoji picker. The composer's hands focus back to the text, which the emoji goes
/// into, unless the user is typing in a field outside the picker. One opened for a reaction
/// leaves focus alone.
pub(crate) fn close_emoji_picker(v: &mut PiluzViewState, tx: &mut Tx) {
    let picker = v.emoji_picker.take();
    let typing_elsewhere = tx.text_focused() && !tx.focus_within("emoji-picker");
    if picker.is_some_and(|p| p.target == EmojiPickerTarget::Composer) && !typing_elsewhere {
        focus_body(tx);
    }
}

/// [`PiluzViewState::pick_emoji`], handing focus back as [`close_emoji_picker`] does.
fn pick_emoji(v: &mut PiluzViewState, entry: &EmojiEntry, tx: &mut Tx) {
    let target = v.emoji_picker.as_ref().map(|p| p.target);
    v.pick_emoji(entry);
    if target == Some(EmojiPickerTarget::Composer) {
        focus_body(tx);
    }
}

/// Routes keys to the open autocomplete popup while the composer body has focus. Keys typed
/// into another field (the emoji search, a message edit box) pass through, and so does
/// everything while the emoji picker is open. The window's `on_key_preview` calls it.
pub(crate) fn autocomplete_key(v: &mut PiluzViewState, ev: &KeyEvent) -> bool {
    if v.composer.autocomplete.is_none() || !v.composer.body.focused || v.emoji_picker.is_some() {
        return false;
    }
    let m = ev.mods;
    let plain = !(m.shift || m.cmd || m.alt || m.ctrl || m.logo);
    match &ev.key {
        Key::Up if plain => v.move_autocomplete_selection(-1),
        Key::Down if plain => v.move_autocomplete_selection(1),
        Key::Tab | Key::Enter if plain => v.accept_autocomplete(),
        Key::Escape => v.dismiss_autocomplete(),
        _ => return false,
    }
    true
}

/// A suggestion's detail line in the view's locale. [`crate::autocomplete`] stays free of the
/// catalog and writes its details in English; the ones it generates are translated here.
fn suggestion_detail(tr: Tr, detail: &str) -> String {
    let wildcard = |name: &str| WILDCARDS.iter().find(|(n, _)| *n == name).map(|(_, d)| *d);
    if Some(detail) == wildcard("topic") {
        return t!(tr, "autocomplete.wildcard_topic").to_owned();
    }
    if Some(detail) == wildcard("channel") {
        return t!(tr, "autocomplete.wildcard_channel").to_owned();
    }
    if let Some(id) = detail
        .strip_prefix("User ")
        .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
    {
        return t!(tr, "autocomplete.user", id = id);
    }
    detail.to_owned()
}

/// The chord that sends the Draft, as tooltips and the shortcuts help name it.
pub(crate) fn send_chord(tr: Tr) -> String {
    t!(
        tr,
        "key.ctrl_n",
        modifier = modifier_name(tr, cfg!(target_os = "macos")),
        n = t!(tr, "key.enter")
    )
}

fn autocomplete_popup<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Option<El> {
    let ac = v.composer.autocomplete.as_ref()?;
    let tr = v.tr();
    let rows = ac.items.iter().enumerate().map(|(i, item)| {
        let selected = i == ac.selected;
        let detail = item
            .detail
            .as_deref()
            .filter(|d| !d.trim().is_empty())
            .map(|d| suggestion_detail(tr, d));
        // Two users can share a name, so the detail joins the name to tell their options
        // apart; the name stays first for label-in-name.
        let label = match &detail {
            Some(d) => format!("{}, {d}", item.label),
            None => item.label.clone(),
        };
        row()
            .key(format!("ac-{i}"))
            .role("option")
            .label(label)
            .a11y_selected(selected)
            .w_full()
            .h(28.0)
            .px(10.0)
            .gap(8.0)
            .center_y()
            .radius(4.0)
            .fill(if selected { p.raised } else { p.sidebar })
            .hover(p.raised)
            // The text keeps focus, so what the user types next goes into the message.
            .preserve_focus_on_press(true)
            .on_press(move |s: &mut S| {
                let v = s.view_state_mut();
                if let Some(ac) = v.composer.autocomplete.as_mut() {
                    ac.selected = i;
                }
                v.accept_autocomplete();
            })
            .children(
                item.glyph
                    .clone()
                    .map(|g| text(g).key("glyph").font(BODY).color(p.text).a11y_hidden()),
            )
            .child(
                text(item.label.clone())
                    .key("label")
                    .font(BODY)
                    .color(p.text)
                    .min_w(0.0)
                    .truncate()
                    .a11y_hidden(),
            )
            .children(detail.map(|d| {
                text(d)
                    .key("detail")
                    .font(SMALL)
                    .color(p.text_faint)
                    .truncate()
                    .a11y_hidden()
            }))
    });
    Some(
        col()
            .key("autocomplete")
            .role("listbox")
            .label(t!(v.tr(), "composer.suggestions"))
            .w_full()
            .padding(4.0)
            .gap(2.0)
            .radius(8.0)
            .fill(p.sidebar)
            .border(1.0, p.hairline)
            .children(rows),
    )
}

fn picker_search<S: HasViewState>(s: &mut S) -> Option<&mut TextEdit> {
    s.view_state_mut()
        .emoji_picker
        .as_mut()
        .map(|p| &mut p.search)
}

pub(crate) fn emoji_picker<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Option<El> {
    let picker = v.emoji_picker.as_ref()?;
    let tr = v.tr();
    let title = match picker.target {
        EmojiPickerTarget::Composer => t!(tr, "composer.insert_emoji"),
        EmojiPickerTarget::Reaction(_) => t!(tr, "message.react"),
    };
    let cells = v.picker_emoji().into_iter().enumerate().map(|(i, entry)| {
        let shown = match entry.image_url().and_then(|url| v.media.pixels(url)) {
            Some(px) => el()
                .key("emoji-img")
                .size(20.0, 20.0)
                .pixels_fit(px, SurfaceFit::Fit),
            None => text(
                entry
                    .glyph()
                    .map_or_else(|| format!(":{}:", entry.name()), str::to_owned),
            )
            .key("glyph")
            .font(HEADING)
            .color(p.text)
            .min_w(0.0)
            .max_w_full()
            .truncate(),
        };
        let label = entry.name().to_owned();
        el().key(format!("emoji-{i}"))
            .role("button")
            .label(label.clone())
            .help(format!(":{label}:"))
            .min_w(32.0)
            .max_w_full()
            .h(32.0)
            .px(4.0)
            .radius(6.0)
            .center()
            .hover(p.raised)
            .on_press(move |s: &mut S, tx: &mut Tx| pick_emoji(s.view_state_mut(), &entry, tx))
            .child(shown.a11y_hidden())
    });
    let search = crate::view::modal_search_input(
        p,
        &picker.search,
        "emoji-search",
        t!(tr, "composer.search_emoji"),
    )
    .on_edit_opt(picker_search::<S>)
    .on_submit(|s: &mut S, tx: &mut Tx| {
        let v = s.view_state_mut();
        let Some(picker) = v.emoji_picker.as_ref() else {
            return;
        };
        let top = search_emoji(&picker.search.text, &v.composer.sources.custom_emoji, 1);
        if let Some(entry) = top.first() {
            pick_emoji(v, entry, tx);
        }
    });
    Some(
        col()
            .key("emoji-picker")
            .role("dialog")
            .label(title)
            .w_full()
            .shrink()
            .min_h(EMOJI_PICKER_MIN_HEIGHT)
            .max_h(260.0)
            .padding(8.0)
            .gap(6.0)
            .radius(8.0)
            .fill(p.sidebar)
            .border(1.0, p.hairline)
            .on_escape(|s: &mut S, tx: &mut Tx| close_emoji_picker(s.view_state_mut(), tx))
            .child(
                row()
                    .key("emoji-header")
                    .w_full()
                    .shrink_by(0.0)
                    .gap(8.0)
                    .center_y()
                    .justify_between()
                    .child(text(title).key("title").font(HEADING).color(p.text))
                    .child(
                        small_button(
                            p,
                            "emoji-close",
                            t!(tr, "composer.close"),
                            t!(tr, "composer.close_picker"),
                            false,
                        )
                        .on_press(|s: &mut S, tx: &mut Tx| {
                            close_emoji_picker(s.view_state_mut(), tx);
                        }),
                    ),
            )
            .child(search)
            // As tall as its rows, until the picker reaches its height limit.
            .child(
                col()
                    .key("emoji-scroll")
                    .w_full()
                    .shrink()
                    .min_h(0.0)
                    .scroll(ScrollSpec::default())
                    .child(
                        row()
                            .key("emoji-grid")
                            .w_full()
                            .flex_wrap()
                            .gap(2.0)
                            .children(cells),
                    ),
            ),
    )
}

fn composer_body<S: HasViewState>(s: &mut S) -> &mut TextEdit {
    &mut s.view_state_mut().composer.body
}

fn composer_topic<S: HasViewState>(s: &mut S) -> &mut TextEdit {
    &mut s.view_state_mut().composer.new_topic
}

/// Opens the file picker for the active Draft. The user can switch Organization while it is open,
/// so the answer goes to the Account the picker was opened in.
fn attach<S: HasViewState>(s: &mut S, tx: &mut Tx) {
    let v = s.view_state_mut();
    if v.composer.file_dialog_open {
        return;
    }
    let Some((account, key)) = v.upload_target() else {
        return;
    };
    v.composer.file_dialog_open = true;
    tx.open_file(
        FileDialogOptions::default(),
        move |s: &mut S, result, tx: &mut Tx| {
            // Unless the user went elsewhere while the dialog was open.
            if tx.focus_within("attach") {
                focus_body(tx);
            }
            let v = s.view_state_mut();
            v.composer.file_dialog_open = false;
            if v.composer.account.as_ref() == Some(&account) {
                // Rune's error text is for developers.
                v.composer.attach_error = result
                    .is_err()
                    .then(|| t!(v.tr(), "composer.attach_unavailable").to_owned());
            }
            if let Ok(Some(path)) = result {
                v.push_intent(HostIntent::Upload(PendingUpload { account, key, path }));
            }
        },
    );
}

/// Queues every dropped file for the active Draft.
pub(crate) fn drop_files<S: HasViewState>(s: &mut S, paths: &[PathBuf], _tx: &mut Tx) {
    let v = s.view_state_mut();
    let Some((account, key)) = v.upload_target() else {
        return;
    };
    for path in paths {
        v.push_intent(HostIntent::Upload(PendingUpload {
            account: account.clone(),
            key: key.clone(),
            path: path.clone(),
        }));
    }
}

/// The composer area: banners, the autocomplete popup, the Topic name in new-Topic mode, the
/// body, and the Attach, Emoji, and Send buttons. The emoji picker and the write-error banner
/// sit above it in the Conversation pane, which also draws them where the composer is hidden.
pub(crate) fn composer<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let c = &v.composer;
    let Some(mode) = &c.mode else {
        return row()
            .key("composer")
            .role("note")
            .label(t!(tr, "composer.pick_conversation"))
            .h(40.0)
            .mx(20.0)
            .mb(16.0)
            .px(14.0)
            .center_y()
            .radius(10.0)
            .fill(p.raised)
            .child(
                text(t!(tr, "composer.pick_conversation"))
                    .key("placeholder")
                    .font(BODY)
                    .color(p.text_faint)
                    .truncate()
                    .a11y_hidden(),
            );
    };
    let placeholder = match mode {
        ComposerMode::Reply(_) if !v.conversation.title.is_empty() => {
            t!(tr, "composer.message_to", title = v.conversation.title)
        }
        ComposerMode::Reply(_) => t!(tr, "composer.message").to_owned(),
        ComposerMode::NewTopic { channel_name, .. } => {
            t!(tr, "composer.message_channel", channel = channel_name)
        }
    };
    let topic_row = match mode {
        ComposerMode::NewTopic { channel_name, .. } => Some(
            row()
                .key("new-topic-row")
                .w_full()
                .flex_wrap()
                .gap(8.0)
                .center_y()
                .child(
                    text(t!(tr, "sidebar.new_topic_in", channel = channel_name))
                        .key("title")
                        .font(SMALL)
                        .color(p.text_muted)
                        .min_w(0.0)
                        .max_w_full()
                        .truncate(),
                )
                .child(
                    text_input(&c.new_topic, BODY)
                        .key("topic-name")
                        .single_line()
                        .label(t!(tr, "composer.topic_name"))
                        .placeholder(t!(tr, "composer.topic_name"), p.text_faint)
                        .dir(Direction::Auto)
                        .color(p.text)
                        .grow(1.0)
                        .min_w(160.0)
                        .h(30.0)
                        .px(8.0)
                        .align_y(Align::Center)
                        .radius(6.0)
                        .fill(p.raised)
                        .border(1.0, Color::TRANSPARENT)
                        .focus_border(p.accent)
                        .on_edit(composer_topic::<S>)
                        .on_input_change(|s: &mut S, _tx: &mut Tx| {
                            s.view_state_mut().collect_composer_edits();
                        }),
                )
                .child(
                    small_button(
                        p,
                        "leave-new-topic",
                        t!(tr, "composer.cancel"),
                        t!(tr, "composer.cancel_new_topic"),
                        false,
                    )
                    .on_press(|s: &mut S| s.view_state_mut().leave_new_topic()),
                ),
        ),
        ComposerMode::Reply(_) => None,
    };
    let body = text_input(&c.body, BODY)
        .key("body")
        .label(t!(tr, "composer.message"))
        .placeholder(placeholder, p.text_faint)
        .dir(Direction::Auto)
        .color(p.text)
        .w_full()
        .min_w(0.0)
        // An upload's link is one long word.
        .wrap_anywhere()
        .min_h(40.0)
        .max_h(200.0)
        .px(12.0)
        .py(10.0)
        .radius(8.0)
        .help(t!(
            tr,
            "composer.newline_hint",
            enter = t!(tr, "key.enter"),
            send = send_chord(tr)
        ))
        // Enter is a new line; `on_submit` runs for Cmd+Enter on macOS, Ctrl+Enter elsewhere.
        .return_inserts_newline(true)
        .fill(p.raised)
        .border(1.0, Color::TRANSPARENT)
        .focus_border(p.accent)
        .active_descendant(
            c.autocomplete
                .as_ref()
                .map(|a| format!("ac-{}", a.selected))
                .unwrap_or_default(),
        )
        .on_edit(composer_body::<S>)
        .on_input_change(|s: &mut S, _tx: &mut Tx| s.view_state_mut().collect_composer_edits())
        .on_input_selection(|s: &mut S, _tx: &mut Tx| s.view_state_mut().refresh_autocomplete())
        .on_submit(|s: &mut S, _tx: &mut Tx| s.view_state_mut().submit_draft());
    let controls = row()
        .key("controls")
        .w_full()
        .flex_wrap()
        .gap(6.0)
        .center_y()
        .child(
            small_button(
                p,
                "attach",
                t!(tr, "composer.attach"),
                t!(tr, "composer.attach_label"),
                false,
            )
            .on_press(attach::<S>),
        )
        .child(
            small_button(
                p,
                "emoji",
                t!(tr, "composer.emoji"),
                t!(tr, "composer.emoji_label"),
                false,
            )
            .checked(matches!(
                v.emoji_picker.as_ref().map(|e| e.target),
                Some(EmojiPickerTarget::Composer)
            ))
            .on_press(|s: &mut S, tx: &mut Tx| {
                let v = s.view_state_mut();
                if matches!(
                    v.emoji_picker.as_ref().map(|e| e.target),
                    Some(EmojiPickerTarget::Composer)
                ) {
                    close_emoji_picker(v, tx);
                } else {
                    v.open_emoji_picker(EmojiPickerTarget::Composer);
                    tx.focus_when_shown("emoji-search", false);
                }
            }),
        )
        .child(el().key("spacer").grow(1.0))
        .child(
            small_button(
                p,
                "composer-schedule",
                t!(tr, "composer.schedule"),
                t!(tr, "composer.schedule_label"),
                false,
            )
            .checked(v.is_schedule_menu_open())
            .on_press(|s: &mut S, tx: &mut Tx| {
                let v = s.view_state_mut();
                if v.composer.pending_schedule || v.composer.body.text.trim().is_empty() {
                    return;
                }
                if v.is_schedule_menu_open() {
                    v.close_overlay();
                    focus_body(tx);
                } else {
                    v.open_overlay(crate::overlay::ActiveOverlay::ScheduleMenu);
                    tx.focus_when_shown("remind-1-hour", tx.focus_visible());
                }
            }),
        )
        .child(
            small_button(
                p,
                "send",
                t!(tr, "composer.send"),
                t!(tr, "composer.send"),
                true,
            )
            .help(send_chord(tr))
            .on_press(|s: &mut S, tx: &mut Tx| {
                s.view_state_mut().submit_draft();
                focus_body(tx);
            }),
        );
    col()
        .key("composer")
        .role("form")
        .label(t!(tr, "composer.label"))
        .w_full()
        .px(20.0)
        .pb(12.0)
        .gap(6.0)
        .children(banners::<S>(p, v))
        .children(scheduled_banner::<S>(p, v))
        .children(autocomplete_popup::<S>(p, v))
        .children(topic_row)
        .child(body)
        .child(controls)
}

fn schedule_menu_key<S: HasViewState>(s: &mut S, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let v = s.view_state_mut();
    if let Some(handled) = crate::shortcuts::handle_global_chord(v, ev, tx) {
        return handled;
    }
    if ev.key == Key::Escape {
        v.close_overlay();
        tx.focus("composer-schedule", tx.focus_visible());
        return true;
    }
    let Some(delta) = crate::menu::menu_step(ev) else {
        return false;
    };
    let now = v.timestamp_now_secs.unwrap_or_else(current_unix_secs);
    let keys: Vec<String> = crate::message_menu::reminder_times(now, v.timestamp_tz)
        .into_iter()
        .map(|(k, _)| k.to_owned())
        .collect();
    crate::menu::focus_step(tx, &keys, delta);
    true
}

/// Popover menu anchored to the composer's Schedule button with preset delivery times.
pub(crate) fn schedule_menu<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Option<El> {
    if !v.is_schedule_menu_open() {
        return None;
    }
    let draft_key = v.active_draft_key()?;
    let tr = v.tr();
    let now = v.timestamp_now_secs.unwrap_or_else(current_unix_secs);
    let tz = v.timestamp_tz;
    let items: Vec<El> = crate::message_menu::reminder_times(now, tz)
        .into_iter()
        .enumerate()
        .map(|(idx, (item_key, time))| {
            let at = time.at(now, tz);
            let shown = match time {
                crate::message_menu::ReminderTime::InHours(hours) => {
                    t!(tr, "message.remind_hours", count = hours.unsigned_abs())
                }
                crate::message_menu::ReminderTime::Tomorrow => {
                    let clock =
                        tr.date_time(at.saturating_mul(1000), rune_i18n::DateSkeleton::Jm, tz);
                    t!(tr, "message.remind_tomorrow", time = clock)
                }
                crate::message_menu::ReminderTime::NextMonday => {
                    format_message_time(tr, at, now, tz)
                }
            };
            let dk = draft_key.clone();
            let item = crate::menu::menu_text_item(p, item_key, &shown, shown.clone(), p.text)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    let v = s.view_state_mut();
                    v.close_overlay();
                    v.collect_composer_edits();
                    v.push_action(UiAction::ScheduleDraft {
                        key: dk.clone(),
                        deliver_at: at,
                    });
                    focus_body(tx);
                });
            if idx == 0 { item.autofocus() } else { item }
        })
        .collect();
    Some(
        col()
            .key("schedule-menu")
            .role("menu")
            .label(t!(tr, "composer.schedule_label"))
            .modal_tx(true, |s: &mut S, tx: &mut Tx| {
                s.view_state_mut().close_overlay();
                tx.focus("composer-schedule", tx.focus_visible());
            })
            .key_layer(schedule_menu_key::<S>)
            .w(240.0)
            .padding(6.0)
            .gap(2.0)
            .radius(8.0)
            .fill(p.sidebar)
            .border(1.0, p.hairline)
            .children(items)
            .anchored_fit("composer-schedule", Side::Top, Align::End, 4.0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources_signature_detects_renames_and_locale_changes() {
        let app = crate::demo_app_state();
        let acct = &app.accounts[0];
        let en = Tr::new("en");
        let es = Tr::new("es");
        let base = sources_signature(acct, en);
        assert_ne!(base, sources_signature(acct, es));

        let mut renamed_user = acct.clone();
        if let Some(u) = renamed_user.users.values_mut().next() {
            u.full_name.push('!');
        }
        assert_ne!(base, sources_signature(&renamed_user, en));

        let mut renamed_channel = acct.clone();
        if let Some(c) = renamed_channel.channels.values_mut().next() {
            c.name.push('!');
        }
        assert_ne!(base, sources_signature(&renamed_channel, en));

        let mut renamed_emoji = acct.clone();
        renamed_emoji.custom_emoji.push(zmodel::CustomEmoji {
            id: "99".to_owned(),
            name: "shipit".to_owned(),
            source_url: "/user_avatars/2/emoji/99.png".to_owned(),
            deactivated: false,
        });
        let with_emoji = sources_signature(&renamed_emoji, en);
        assert_ne!(base, with_emoji);
        renamed_emoji.custom_emoji[0].name = "shipit2".to_owned();
        assert_ne!(with_emoji, sources_signature(&renamed_emoji, en));
    }

    #[test]
    fn submit_draft_keeps_composer_text_while_schedule_is_pending() {
        let mut app = crate::demo_app_state();
        let Some(conv) = app.accounts[0].active_conversation.clone() else {
            panic!("expected active conversation");
        };
        let key = DraftKey::Conversation(conv);
        app.accounts[0]
            .drafts
            .insert(key.clone(), DraftText("scheduled text".to_owned()));
        app.accounts[0]
            .pending_schedules
            .insert(key.clone(), "scheduled text".to_owned());

        let mut view = PiluzViewState::default();
        view.sync_from_app_state(&app);
        assert!(view.composer.pending_schedule);
        assert_eq!(view.composer.body.text, "scheduled text");

        view.submit_draft();
        assert_eq!(view.composer.body.text, "scheduled text");
        assert!(
            !crate::intent::test_support::ui_actions(&view)
                .iter()
                .any(|a| matches!(a, UiAction::SendDraft(_)))
        );
    }
}
