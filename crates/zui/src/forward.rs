use std::collections::BTreeSet;
use std::fmt;

use rune::{Color, El, ScrollSpec, TextEdit, Tx, col, row, text};
use zmodel::{ConversationKey, DraftKey, DraftText, UiAction};

use crate::composer::{action_button, quote_block, with_quote};
use crate::dm_picker::picker_names;
use crate::fold::SearchQuery;
use crate::i18n::t;
use crate::shortcuts::layer_key;
use crate::state::{HasViewState, MessageRow, PiluzViewState, display_topic};
use crate::theme::{BODY, Palette};
use crate::view::{dialog_header, go_to_conversation, modal_card, modal_search_input};

const FORWARD_TARGETS_LIMIT: usize = 40;
const SEARCH: &str = "forward-search";
const LIST_HEIGHT: f32 = 320.0;

#[derive(Clone)]
pub struct ForwardState {
    pub quote: Option<String>,
    pub search: TextEdit,
}

impl fmt::Debug for ForwardState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ForwardState")
            .field("quote_len", &self.quote.as_ref().map(String::len))
            .field("search_len", &self.search.text.len())
            .finish()
    }
}

pub(crate) fn open(v: &mut PiluzViewState, m: &MessageRow, tx: &mut Tx) {
    let said = format!("[said]({})", v.message_link(m));
    v.forward = Some(ForwardState {
        quote: Some(quote_block(&m.sender, m.sender_id, &said, &m.body)),
        search: TextEdit::default(),
    });
    tx.focus_when_shown(SEARCH, false);
}

pub(crate) fn open_jump(v: &mut PiluzViewState, tx: &mut Tx) -> bool {
    if v.login.open || !v.organizations.iter().any(|o| o.active) {
        return false;
    }
    v.close_dialogs();
    v.emoji_picker = None;
    v.show_shortcuts_help = false;
    v.close_remove_question();
    v.forward = Some(ForwardState {
        quote: None,
        search: TextEdit::default(),
    });
    tx.focus_when_shown(SEARCH, false);
    true
}

fn targets(v: &PiluzViewState, query: &str) -> Vec<(ConversationKey, String)> {
    let tr = v.tr();
    let recent = &v.sidebar.direct_messages;
    let has_row: BTreeSet<&ConversationKey> = recent.iter().map(|dm| &dm.key).collect();
    let names = picker_names(tr, &v.active_users, v.current_user);
    let people = v.active_users.iter().filter_map(|u| {
        let key = ConversationKey::direct_message([u.id].into_iter().chain(v.current_user));
        (!has_row.contains(&key)).then_some(())?;
        Some((key, names.get(&u.id)?.label()))
    });
    let topics = v.sidebar.channels.iter().flat_map(|c| {
        c.topics.iter().map(move |t| {
            (
                ConversationKey::channel_topic(c.id, t.name.clone()),
                format!("#{} › {}", c.name, display_topic(tr, &t.name)),
            )
        })
    });
    let query = SearchQuery::new(query.trim());
    let mut found: Vec<_> = recent
        .iter()
        .map(|dm| (dm.key.clone(), dm.label.clone()))
        .chain(topics)
        .chain(people)
        .filter_map(|(key, label)| Some((query.match_name(&label)?, key, label)))
        .collect();
    found.sort_by_key(|(rank, _, _)| *rank);
    found.truncate(FORWARD_TARGETS_LIMIT);
    found
        .into_iter()
        .map(|(_, key, label)| (key, label))
        .collect()
}

impl PiluzViewState {
    fn forward_to(&mut self, key: ConversationKey, tx: &mut Tx) {
        let Some(forward) = self.forward.take() else {
            return;
        };
        self.collect_composer_edits();
        let Some(quote) = forward.quote else {
            go_to_conversation(self, key);
            tx.focus_when_shown_in("composer", "body", false);
            return;
        };
        let draft = DraftKey::Conversation(key.clone());
        let written = self.composer.drafts.remove(&draft).unwrap_or_default();
        let text = with_quote(written, &quote);
        self.composer.drafts.insert(draft.clone(), text.clone());
        self.pending_actions.push(UiAction::EditDraft {
            key: draft.clone(),
            text: DraftText(text),
        });
        go_to_conversation(self, key);
        if self.active_draft_key() == Some(draft) {
            self.load_composer_text();
        }
        tx.focus_when_shown_in("composer", "body", false);
    }
}

pub(crate) fn forward_dialog<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Option<El> {
    let forward = v.forward.as_ref()?;
    let tr = v.tr();
    let title = if forward.quote.is_some() {
        t!(tr, "message.forward")
    } else {
        t!(tr, "jump.title")
    };
    let close = |s: &mut S| s.view_state_mut().forward = None;
    let search = modal_search_input(p, &forward.search, SEARCH, t!(tr, "forward.search"))
        .on_edit_opt(|s: &mut S| s.view_state_mut().forward.as_mut().map(|f| &mut f.search))
        .on_submit(|s: &mut S, tx: &mut Tx| {
            let v = s.view_state_mut();
            let typed = v.forward.as_ref().map(|f| f.search.text.clone());
            let first = typed.and_then(|typed| targets(v, &typed).into_iter().next());
            if let Some((key, _)) = first {
                v.forward_to(key, tx);
            }
        });
    let found = targets(v, &forward.search.text);
    let list = col()
        .key("forward-list")
        .w_full()
        .h(LIST_HEIGHT)
        .shrink()
        .min_h(0.0);
    let list = if found.is_empty() {
        list.child(
            text(t!(tr, "forward.empty"))
                .key("text")
                .role("status")
                .font(BODY)
                .color(p.text_muted)
                .w_full()
                .wrap(),
        )
    } else {
        list.role("group")
            .label(t!(tr, "forward.search"))
            .gap(2.0)
            .scroll(ScrollSpec::default())
            .children(found.into_iter().enumerate().map(|(i, (key, label))| {
                row()
                    .key(format!("forward-to-{i}"))
                    .role("button")
                    .label(label.clone())
                    .w_full()
                    .h(28.0)
                    .shrink_by(0.0)
                    .px(8.0)
                    .center_y()
                    .radius(6.0)
                    .hover(p.raised)
                    .focus_ring(2.0, -2.0, p.accent)
                    .on_press(move |s: &mut S, tx: &mut Tx| {
                        s.view_state_mut().forward_to(key.clone(), tx);
                    })
                    .child(
                        text(label)
                            .key("text")
                            .font(BODY)
                            .color(p.text)
                            .min_w(0.0)
                            .truncate()
                            .a11y_hidden(),
                    )
            }))
    };
    Some(
        col()
            .key("forward-backdrop")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .px(16.0)
            .pt(48.0)
            .pb(16.0)
            .items_center()
            .justify_start()
            .fill(Color::BLACK.alpha(0.4))
            .child(
                modal_card(p, "forward", title, 10.0, close, layer_key::<S>)
                    .w_full()
                    .max_w(440.0)
                    .max_h_full()
                    .child(dialog_header(
                        p,
                        title,
                        action_button(p, "forward-close", "×", t!(tr, "message.cancel"))
                            .on_press(close),
                        false,
                    ))
                    .child(search)
                    .child(list),
            ),
    )
}
