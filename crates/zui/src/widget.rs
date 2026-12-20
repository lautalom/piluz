//! Read-only poll and todo cards.

use rune::{El, col, el, row, text};
use zmodel::{PollView, TodoView, WidgetView};

use crate::theme::{BODY, HEADING, MONO, Palette, SMALL};

pub(crate) fn widget_card(p: &Palette, widget: &WidgetView) -> El {
    match widget {
        WidgetView::Poll(poll) => poll_card(p, poll),
        WidgetView::Todo(todo) => todo_card(p, todo),
    }
}

fn card(p: &Palette) -> El {
    col()
        .key("widget")
        .max_w(480.0)
        .gap(10.0)
        .padding(12.0)
        .radius(8.0)
        .fill(p.raised)
        .border(1.0, p.hairline)
}

fn poll_card(p: &Palette, poll: &PollView) -> El {
    let total: usize = poll.options.iter().map(|o| o.voter_ids.len()).sum();
    let question = if poll.question.is_empty() {
        "Poll"
    } else {
        poll.question.as_str()
    };
    let options = poll.options.iter().enumerate().map(|(i, o)| {
        let votes = o.voter_ids.len();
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
        col()
            .key(format!("option-{i}"))
            .w_full()
            .gap(4.0)
            .role("listitem")
            .label(format!(
                "{}: {votes} vote{}",
                o.text,
                if votes == 1 { "" } else { "s" }
            ))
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
                            .grow(1.0)
                            .min_w(0.0)
                            .wrap(),
                    ),
            )
            .child(bar)
    });
    card(p)
        .role("group")
        .label(format!("Poll: {question}"))
        .child(
            text(question.to_owned())
                .key("question")
                .font(HEADING)
                .color(p.text)
                .w_full()
                .wrap(),
        )
        .children(options)
        .child(
            text(format!(
                "{total} vote{} · read-only",
                if total == 1 { "" } else { "s" }
            ))
            .key("total")
            .font(SMALL)
            .color(p.text_faint),
        )
}

fn todo_card(p: &Palette, todo: &TodoView) -> El {
    let title = if todo.title.is_empty() {
        "Task list"
    } else {
        todo.title.as_str()
    };
    let tasks = todo.tasks.iter().enumerate().map(|(i, t)| {
        let task_text = text(t.task.clone())
            .key("task")
            .font(BODY)
            .color(if t.completed { p.text_muted } else { p.text })
            .w_full()
            .wrap();
        let task_text = if t.completed {
            let len = t.task.len();
            task_text.strike(0, len, None)
        } else {
            task_text
        };
        let desc = (!t.desc.is_empty()).then(|| {
            text(t.desc.clone())
                .key("desc")
                .font(SMALL)
                .color(p.text_faint)
                .w_full()
                .wrap()
        });
        row()
            .key(format!("task-{i}"))
            .w_full()
            .gap(8.0)
            .items_start()
            .role("checkbox")
            .label(t.task.clone())
            .checked(t.completed)
            .read_only(true)
            .child(
                text(if t.completed { "[x]" } else { "[ ]" })
                    .key("box")
                    .font(MONO)
                    .color(if t.completed { p.online } else { p.text_muted })
                    .a11y_hidden(),
            )
            .child(
                col()
                    .key("text")
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(task_text)
                    .children(desc),
            )
    });
    card(p)
        .role("group")
        .label(format!("Task list: {title}"))
        .child(
            text(title.to_owned())
                .key("title")
                .font(HEADING)
                .color(p.text)
                .w_full()
                .wrap(),
        )
        .children(tasks)
}
