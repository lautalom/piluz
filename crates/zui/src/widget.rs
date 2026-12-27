//! Poll and todo cards: vote, add an option, tick a task, add a task.
//!
//! The "Add option" and "Add task" fields keep their text in
//! [`PiluzViewState::widget_drafts`] by message, so a draft survives the row scrolling out of
//! the virtual list.

use rune::{Align, Color, Direction, El, TextEdit, Tx, col, el, row, text, text_input};
use zmodel::{MessageId, PollView, TodoView, UiAction, UserId, WidgetView};

use crate::composer::action_button;
use crate::dm_picker::check_box;
use crate::i18n::{Tr, t};
use crate::state::{HasViewState, MessageRow, PiluzViewState};
use crate::theme::{BODY, HEADING, Palette, SMALL};

/// What a card needs to know about its message.
struct CardCx<'a> {
    message_id: MessageId,
    /// The signed-in user of the message's Account.
    me: Option<UserId>,
    draft: Option<&'a TextEdit>,
    /// The message is another Account's, so its card only shows the state.
    read_only: bool,
    /// The card's surface, which differs from the row's.
    surface: Color,
}

/// The poll or todo card of `m`.
pub(crate) fn widget_card<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    m: &MessageRow,
    widget: &WidgetView,
    surface: Color,
) -> El {
    let read_only = m.is_foreign();
    let cx = CardCx {
        message_id: m.id,
        me: m.origin.as_ref().map_or(v.current_user, |o| o.user),
        draft: v.widget_drafts.get(&m.id).filter(|_| !read_only),
        read_only,
        surface,
    };
    let tr = v.tr();
    match widget {
        WidgetView::Poll(poll) => poll_card::<S>(p, tr, &cx, poll),
        WidgetView::Todo(todo) => todo_card::<S>(p, tr, &cx, todo),
    }
}

/// What submitting an "Add" field queues, given its trimmed text.
#[derive(Clone, Copy)]
enum AddKind {
    PollOption,
    TodoTask,
}

/// Takes the trimmed draft of `message_id`'s add field and queues the matching action. A blank
/// draft queues nothing.
fn submit_widget_draft(v: &mut PiluzViewState, message_id: MessageId, kind: AddKind) {
    let Some(draft) = v.widget_drafts.get_mut(&message_id) else {
        return;
    };
    let entry = draft.text.trim().to_owned();
    if entry.is_empty() {
        return;
    }
    draft.replace_text(String::new());
    v.pending_actions.push(match kind {
        AddKind::PollOption => UiAction::PollAddOption {
            message_id,
            option_text: entry,
        },
        AddKind::TodoTask => UiAction::TodoAddTask {
            message_id,
            task: entry,
            desc: String::new(),
        },
    });
}

/// The inline "Add option" or "Add task" field with its Add button.
fn add_row<S: HasViewState>(p: &Palette, tr: Tr, cx: &CardCx, kind: AddKind) -> El {
    let message_id = cx.message_id;
    let empty = TextEdit::default();
    let edit = cx.draft.unwrap_or(&empty);
    let (key, placeholder, button_label) = match kind {
        AddKind::PollOption => (
            "add-option",
            t!(tr, "poll.add_option"),
            t!(tr, "poll.add_option_label"),
        ),
        AddKind::TodoTask => ("add-task", t!(tr, "todo.add_task"), t!(tr, "todo.add_task")),
    };
    let submit = move |s: &mut S| submit_widget_draft(s.view_state_mut(), message_id, kind);
    row()
        .key(key)
        .w_full()
        .gap(6.0)
        .center_y()
        .child(
            text_input(edit, BODY)
                .key("input")
                .single_line()
                .label(placeholder)
                .placeholder(placeholder, p.text_faint)
                .dir(Direction::Auto)
                .color(p.text)
                .grow(1.0)
                .min_w(0.0)
                .h(28.0)
                .px(8.0)
                .align_y(Align::Center)
                .radius(6.0)
                .fill(p.sidebar)
                .border(1.0, Color::TRANSPARENT)
                .focus_border(p.accent)
                .on_edit(move |s: &mut S| {
                    s.view_state_mut()
                        .widget_drafts
                        .entry(message_id)
                        .or_default()
                })
                .on_submit(move |s: &mut S, _tx: &mut Tx| submit(s)),
        )
        .child(
            action_button(p, "submit", t!(tr, "widget.add"), button_label)
                // The button's usual fill is the card's own, unless the row is selected.
                .fill(if cx.surface == p.raised {
                    p.sidebar
                } else {
                    p.raised
                })
                .on_press(submit),
        )
}

fn card(surface: Color) -> El {
    col()
        .key("widget")
        .max_w(480.0)
        .gap(10.0)
        .padding(12.0)
        .radius(8.0)
        .fill(surface)
}

fn poll_card<S: HasViewState>(p: &Palette, tr: Tr, cx: &CardCx, poll: &PollView) -> El {
    let message_id = cx.message_id;
    let total: usize = poll.options.iter().map(|o| o.voter_ids.len()).sum();
    let question = if poll.question.is_empty() {
        t!(tr, "poll.default")
    } else {
        poll.question.as_str()
    };
    let options = poll.options.iter().enumerate().map(|(i, o)| {
        let votes = o.voter_ids.len();
        let voted_by_me = cx.me.is_some_and(|me| o.voter_ids.contains(&me));
        let vote = UiAction::PollVote {
            message_id,
            option_key: o.key.clone(),
        };
        let (filled, rest) = if total == 0 {
            (0.0, 1.0)
        } else {
            (votes as f32, (total - votes) as f32)
        };
        let bar = row()
            .key("bar")
            .w_full()
            .h(4.0)
            .radius(2.0)
            .fill(p.hairline)
            .a11y_hidden()
            .children((filled > 0.0).then(|| {
                el().key("filled")
                    .grow(filled)
                    .h(4.0)
                    .radius(2.0)
                    .fill(p.accent)
            }))
            .children((rest > 0.0).then(|| el().key("rest").grow(rest).h(4.0)));
        let label = if voted_by_me {
            t!(tr, "poll.option_mine", option = o.text, count = votes)
        } else {
            t!(tr, "poll.option", option = o.text, count = votes)
        };
        let option = col()
            .key(format!("option-{i}"))
            .w_full()
            .gap(4.0)
            .padding(6.0)
            .radius(6.0)
            .label(label)
            .fill(if voted_by_me {
                p.accent.alpha(0.2)
            } else {
                Color::TRANSPARENT
            });
        let option = if cx.read_only {
            option.role("group")
        } else {
            option
                .role("button")
                .checked(voted_by_me)
                .hover(p.hairline)
                .on_press(move |s: &mut S| s.view_state_mut().pending_actions.push(vote.clone()))
        };
        option
            .child(
                row()
                    .key("line")
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(
                        el().key("count")
                            .h(20.0)
                            .min_w(28.0)
                            .px(6.0)
                            .radius(10.0)
                            .center()
                            .fill(if votes > 0 { p.mention_bg } else { p.sidebar })
                            .a11y_hidden()
                            .child(text(votes.to_string()).key("n").font(SMALL).color(
                                if votes > 0 {
                                    p.mention_text
                                } else {
                                    p.text_muted
                                },
                            )),
                    )
                    .child(
                        text(o.text.clone())
                            .key("text")
                            .font(BODY)
                            .color(p.text)
                            .dir(Direction::Auto)
                            .grow(1.0)
                            .min_w(0.0)
                            .wrap(),
                    ),
            )
            .child(bar)
    });
    card(cx.surface)
        .role("group")
        .label(t!(tr, "poll.label", question = question))
        .child(
            text(question.to_owned())
                .key("question")
                .font(HEADING)
                .color(p.text)
                .dir(Direction::Auto)
                .w_full()
                .wrap(),
        )
        .children(options)
        .children((!cx.read_only).then(|| add_row::<S>(p, tr, cx, AddKind::PollOption)))
        .child(
            text(t!(tr, "poll.total", count = total))
                .key("total")
                .font(SMALL)
                .color(p.text_faint),
        )
}

fn todo_card<S: HasViewState>(p: &Palette, tr: Tr, cx: &CardCx, todo: &TodoView) -> El {
    let message_id = cx.message_id;
    let title = if todo.title.is_empty() {
        t!(tr, "todo.default")
    } else {
        todo.title.as_str()
    };
    let tasks = todo.tasks.iter().enumerate().map(|(i, t)| {
        let task_text = text(t.task.clone())
            .key("task")
            .font(BODY)
            .color(if t.completed { p.text_muted } else { p.text })
            .dir(Direction::Auto)
            .w_full()
            .wrap();
        let task_text = if t.completed {
            let len = t.task.len();
            task_text.strike(0, len, None)
        } else {
            task_text
        };
        // The description joins the checkbox's accessible name after the task text.
        let desc = (!t.desc.is_empty()).then(|| {
            text(t.desc.clone())
                .key("desc")
                .font(SMALL)
                .color(p.text_faint)
                .dir(Direction::Auto)
                .w_full()
                .wrap()
                .a11y_hidden()
        });
        let label = if t.desc.is_empty() {
            t.task.clone()
        } else {
            format!("{}, {}", t.task, t.desc)
        };
        let toggle = UiAction::TodoToggleTask {
            message_id,
            task_key: t.key.clone(),
        };
        let task = row()
            .key(format!("task-{i}"))
            .w_full()
            .gap(8.0)
            .padding(4.0)
            .radius(6.0)
            .items_start()
            .role("checkbox")
            .label(label)
            .checked(t.completed)
            .read_only(cx.read_only)
            // Also when read-only, so a screen reader can reach it and say whether it is done.
            .focusable(true);
        let task = if cx.read_only {
            task
        } else {
            task.hover(p.hairline)
                .on_press(move |s: &mut S| s.view_state_mut().pending_actions.push(toggle.clone()))
        };
        task.child(check_box(p, t.completed)).child(
            col()
                .key("text")
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(task_text)
                .children(desc),
        )
    });
    card(cx.surface)
        .role("group")
        .label(t!(tr, "todo.label", title = title))
        .child(
            text(title.to_owned())
                .key("title")
                .font(HEADING)
                .color(p.text)
                .dir(Direction::Auto)
                .w_full()
                .wrap(),
        )
        .children(tasks)
        .children((!cx.read_only).then(|| add_row::<S>(p, tr, cx, AddKind::TodoTask)))
}
