//! Read-only poll and todo widgets, rebuilt from a message's submessages.
//!
//! The rules follow Zulip's web client (`web/src/poll_data.ts` and `web/src/todo_data.ts`):
//!
//! - Poll option keys are `"{sender_id},{idx}"`; options from `extra_data` use `"canned,{idx}"`.
//! - Todo task keys are `"{idx},{sender_id}"`; tasks from `extra_data` use `"{idx},canned"`.
//!   The order differs from polls upstream, and `strike` events name tasks by these keys.
//! - Only the message author (the sender of the initial widget submessage) may change the
//!   poll question or the task list title.
//! - Options and tasks whose text is already present are skipped.
//!
//! `Debug` on every type here prints counts only, never question, option, title, or task text.

use std::fmt;

use serde::{Deserialize, Serialize};
use zapi::SubmessageDto;

use crate::UserId;

/// Zulip rejects poll option indices outside this range.
pub(crate) const MAX_OPTION_IDX: u64 = 1000;

/// A widget attached to a message.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WidgetView {
    Poll(PollView),
    Todo(TodoView),
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PollView {
    pub question: String,
    pub options: Vec<PollOptionView>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PollOptionView {
    pub key: String,
    pub text: String,
    /// Sorted ascending.
    pub voter_ids: Vec<UserId>,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoView {
    pub title: String,
    pub tasks: Vec<TodoTaskView>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoTaskView {
    pub key: String,
    pub task: String,
    pub desc: String,
    pub completed: bool,
}

impl fmt::Debug for WidgetView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WidgetView::Poll(poll) => f.debug_tuple("Poll").field(poll).finish(),
            WidgetView::Todo(todo) => f.debug_tuple("Todo").field(todo).finish(),
        }
    }
}

impl fmt::Debug for PollView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PollView")
            .field("question_len", &self.question.len())
            .field("options", &self.options)
            .finish()
    }
}

impl fmt::Debug for PollOptionView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PollOptionView")
            .field("text_len", &self.text.len())
            .field("voter_ids", &self.voter_ids)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for TodoView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TodoView")
            .field("title_len", &self.title.len())
            .field("tasks", &self.tasks)
            .finish()
    }
}

impl fmt::Debug for TodoTaskView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TodoTaskView")
            .field("task_len", &self.task.len())
            .field("desc_len", &self.desc.len())
            .field("completed", &self.completed)
            .finish_non_exhaustive()
    }
}

/// The first widget submessage: `{"widget_type": ..., "extra_data": {...}}`.
#[derive(Deserialize)]
struct WidgetInit {
    widget_type: String,
    #[serde(default)]
    extra_data: Option<ExtraData>,
}

#[derive(Default, Deserialize)]
struct ExtraData {
    #[serde(default)]
    question: Option<String>,
    #[serde(default)]
    options: Option<Vec<String>>,
    #[serde(default)]
    task_list_title: Option<String>,
    #[serde(default)]
    tasks: Option<Vec<CannedTask>>,
}

#[derive(Deserialize)]
struct CannedTask {
    task: String,
    #[serde(default)]
    desc: String,
}

/// A number or a numeric string; Zulip clients have sent both for indices.
#[derive(Deserialize)]
#[serde(untagged)]
enum Idx {
    Num(u64),
    Str(String),
}

impl Idx {
    fn as_u64(&self) -> Option<u64> {
        match self {
            Idx::Num(n) => Some(*n),
            Idx::Str(s) => s.trim().parse().ok(),
        }
    }
}

/// A later widget submessage.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum WidgetEvent {
    Question {
        question: String,
    },
    NewOption {
        idx: Idx,
        option: String,
    },
    Vote {
        key: String,
        vote: i64,
    },
    NewTaskListTitle {
        title: String,
    },
    NewTask {
        key: Idx,
        task: String,
        #[serde(default)]
        desc: String,
    },
    Strike {
        key: String,
    },
    #[serde(other)]
    Unknown,
}

impl PollView {
    fn add_option(&mut self, key: String, text: String) {
        if self.options.iter().any(|o| o.text == text || o.key == key) {
            return;
        }
        self.options.push(PollOptionView {
            key,
            text,
            voter_ids: Vec::new(),
        });
    }

    fn apply(&mut self, author: u64, sender: u64, event: WidgetEvent) {
        match event {
            WidgetEvent::Question { question } if sender == author => self.question = question,
            WidgetEvent::NewOption { idx, option } => {
                if let Some(idx) = idx.as_u64().filter(|i| *i <= MAX_OPTION_IDX) {
                    self.add_option(format!("{sender},{idx}"), option);
                }
            }
            WidgetEvent::Vote { key, vote } => {
                let Some(option) = self.options.iter_mut().find(|o| o.key == key) else {
                    return;
                };
                let voter = UserId(sender);
                let pos = option.voter_ids.binary_search(&voter);
                match (vote, pos) {
                    (1, Err(i)) => option.voter_ids.insert(i, voter),
                    (-1, Ok(i)) => {
                        option.voter_ids.remove(i);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

impl TodoView {
    fn add_task(&mut self, key: String, task: String, desc: String) {
        if self.tasks.iter().any(|t| t.task == task || t.key == key) {
            return;
        }
        self.tasks.push(TodoTaskView {
            key,
            task,
            desc,
            completed: false,
        });
    }

    fn apply(&mut self, author: u64, sender: u64, event: WidgetEvent) {
        match event {
            WidgetEvent::NewTaskListTitle { title } if sender == author => self.title = title,
            WidgetEvent::NewTask { key, task, desc } => {
                if let Some(idx) = key.as_u64() {
                    self.add_task(format!("{idx},{sender}"), task, desc);
                }
            }
            WidgetEvent::Strike { key } => {
                if let Some(task) = self.tasks.iter_mut().find(|t| t.key == key) {
                    task.completed = !task.completed;
                }
            }
            _ => {}
        }
    }
}

fn init_widget(init: WidgetInit) -> Option<WidgetView> {
    let extra = init.extra_data.unwrap_or_default();
    match init.widget_type.as_str() {
        "poll" => {
            let mut poll = PollView {
                question: extra.question.unwrap_or_default(),
                options: Vec::new(),
            };
            for (i, text) in extra.options.unwrap_or_default().into_iter().enumerate() {
                poll.add_option(format!("canned,{i}"), text);
            }
            Some(WidgetView::Poll(poll))
        }
        "todo" => {
            let mut todo = TodoView {
                title: extra.task_list_title.unwrap_or_default(),
                tasks: Vec::new(),
            };
            for (i, t) in extra.tasks.unwrap_or_default().into_iter().enumerate() {
                todo.add_task(format!("{i},canned"), t.task, t.desc);
            }
            Some(WidgetView::Todo(todo))
        }
        _ => None,
    }
}

/// Rebuilds the widget state from `submessages` in ID order. Returns `None` when no
/// `widget` submessage initializes a poll or todo list. Malformed or unknown events are
/// skipped.
pub fn replay_submessages(submessages: &[SubmessageDto]) -> Option<WidgetView> {
    let mut ordered: Vec<&SubmessageDto> = submessages
        .iter()
        .filter(|s| s.msg_type == "widget")
        .collect();
    ordered.sort_by_key(|s| s.id);
    let mut rest = ordered.into_iter();
    let (author, mut widget) = rest.by_ref().find_map(|s| {
        let init: WidgetInit = s.parse_content()?;
        Some((s.sender_id, init_widget(init)?))
    })?;
    for sub in rest {
        let Some(event) = sub.parse_content::<WidgetEvent>() else {
            continue;
        };
        match &mut widget {
            WidgetView::Poll(poll) => poll.apply(author, sub.sender_id, event),
            WidgetView::Todo(todo) => todo.apply(author, sub.sender_id, event),
        }
    }
    Some(widget)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use zapi::GetMessagesResponse;

    const MESSAGES_CHANNEL: &str =
        include_str!("../../../fixtures/zulip-13.5/messages_channel.json");

    fn fixture_submessages(message_id: u64) -> Vec<SubmessageDto> {
        let resp: GetMessagesResponse = match serde_json::from_str(MESSAGES_CHANNEL) {
            Ok(r) => r,
            Err(e) => panic!("fixture does not parse: {e:?}"),
        };
        resp.messages
            .into_iter()
            .find(|m| m.id == message_id)
            .map(|m| m.submessages)
            .unwrap_or_default()
    }

    fn sub(id: u64, sender_id: u64, content: serde_json::Value) -> SubmessageDto {
        SubmessageDto {
            id,
            message_id: 0,
            sender_id,
            msg_type: "widget".to_owned(),
            content: content.to_string(),
        }
    }

    fn raw(id: u64, sender_id: u64, content: &str) -> SubmessageDto {
        SubmessageDto {
            id,
            message_id: 0,
            sender_id,
            msg_type: "widget".to_owned(),
            content: content.to_owned(),
        }
    }

    #[test]
    fn fixture_poll_replays_with_votes_and_new_options() {
        let mut subs = fixture_submessages(22);
        assert_eq!(subs.len(), 1);
        let author = subs[0].sender_id;
        subs.extend([
            sub(10, 9, json!({"type": "vote", "key": "canned,1", "vote": 1})),
            sub(
                11,
                author,
                json!({"type": "vote", "key": "canned,1", "vote": 1}),
            ),
            sub(12, 9, json!({"type": "vote", "key": "canned,1", "vote": 1})),
            sub(
                13,
                9,
                json!({"type": "new_option", "idx": 1, "option": "Ramen"}),
            ),
            sub(14, author, json!({"type": "vote", "key": "9,1", "vote": 1})),
            sub(
                15,
                9,
                json!({"type": "vote", "key": "canned,1", "vote": -1}),
            ),
            // Only the author may change the question.
            sub(16, 9, json!({"type": "question", "question": "Hijacked?"})),
            sub(
                17,
                author,
                json!({"type": "question", "question": "Lunch where?"}),
            ),
            // Duplicate option text, out-of-range idx, unknown option key.
            sub(
                18,
                9,
                json!({"type": "new_option", "idx": 2, "option": "Pizza"}),
            ),
            sub(
                19,
                9,
                json!({"type": "new_option", "idx": 5000, "option": "Far"}),
            ),
            sub(20, 9, json!({"type": "vote", "key": "nope", "vote": 1})),
            raw(21, 9, "{not json"),
            sub(22, 9, json!({"type": "dance"})),
        ]);
        // Replay sorts by id; feed the slice out of order without mutating it.
        subs.reverse();
        let before = subs.clone();
        let Some(WidgetView::Poll(poll)) = replay_submessages(&subs) else {
            panic!("expected a poll");
        };
        assert_eq!(subs, before);
        assert_eq!(poll.question, "Lunch where?");
        let texts: Vec<&str> = poll.options.iter().map(|o| o.text.as_str()).collect();
        assert_eq!(texts, ["Pizza", "Sushi", "Tacos", "Ramen"]);
        assert_eq!(poll.options[1].key, "canned,1");
        assert_eq!(poll.options[1].voter_ids, vec![UserId(author)]);
        assert_eq!(poll.options[3].key, "9,1");
        assert_eq!(poll.options[3].voter_ids, vec![UserId(author)]);
        assert!(poll.options[0].voter_ids.is_empty());
    }

    #[test]
    fn fixture_todo_replays_tasks_strikes_and_title() {
        let mut subs = fixture_submessages(23);
        assert_eq!(subs.len(), 1);
        let author = subs[0].sender_id;
        subs.extend([
            sub(10, 9, json!({"type": "strike", "key": "1,canned"})),
            sub(11, 9, json!({"type": "new_task", "key": 1, "task": "Ship it", "desc": "", "completed": false})),
            sub(12, author, json!({"type": "strike", "key": "1,9"})),
            sub(13, author, json!({"type": "strike", "key": "0,canned"})),
            sub(14, 9, json!({"type": "strike", "key": "0,canned"})),
            sub(15, 9, json!({"type": "new_task_list_title", "title": "Not yours"})),
            sub(16, author, json!({"type": "new_task_list_title", "title": "Launch"})),
            sub(17, 9, json!({"type": "new_task", "key": 2, "task": "Write tests"})),
            raw(18, 9, "[1, 2"),
            sub(19, 9, json!({"type": "strike"})),
        ]);
        let Some(WidgetView::Todo(todo)) = replay_submessages(&subs) else {
            panic!("expected a todo list");
        };
        assert_eq!(todo.title, "Launch");
        let tasks: Vec<(&str, &str, bool)> = todo
            .tasks
            .iter()
            .map(|t| (t.key.as_str(), t.task.as_str(), t.completed))
            .collect();
        assert_eq!(
            tasks,
            [
                ("0,canned", "Todo list tasks", false),
                ("1,canned", "Write tests", true),
                ("2,canned", "Tag release", false),
                ("1,9", "Ship it", true),
            ]
        );
        assert_eq!(todo.tasks[1].desc, "cover the scrubber");
    }

    #[test]
    fn widget_debug_hides_text() {
        for id in [22, 23] {
            let Some(widget) = replay_submessages(&fixture_submessages(id)) else {
                panic!("fixture {id} has no widget");
            };
            let shown = format!("{widget:?}");
            for secret in [
                "Where should we eat",
                "Pizza",
                "Sushi",
                "Release checklist",
                "Write tests",
                "cover the scrubber",
            ] {
                assert!(!shown.contains(secret), "{shown}");
            }
        }
    }

    #[test]
    fn no_valid_initializer_means_no_widget() {
        assert_eq!(replay_submessages(&[]), None);
        assert_eq!(replay_submessages(&[raw(1, 8, "{oops")]), None);
        let unknown = sub(1, 8, json!({"widget_type": "zform", "extra_data": {}}));
        assert_eq!(replay_submessages(&[unknown]), None);
        let mut other_type = sub(1, 8, json!({"widget_type": "poll"}));
        other_type.msg_type = "other".to_owned();
        assert_eq!(replay_submessages(&[other_type]), None);
        // Missing extra_data and null fields are tolerated.
        let bare = sub(1, 8, json!({"widget_type": "poll", "extra_data": null}));
        assert_eq!(
            replay_submessages(&[bare]),
            Some(WidgetView::Poll(PollView::default()))
        );
        let bare = sub(
            1,
            8,
            json!({"widget_type": "todo", "extra_data": {"tasks": null}}),
        );
        assert_eq!(
            replay_submessages(&[bare]),
            Some(WidgetView::Todo(TodoView::default()))
        );
    }
}
