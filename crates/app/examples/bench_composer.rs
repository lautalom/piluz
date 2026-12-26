//! Composer keystroke latency, end to end on a headless `rune::Runtime<AppHost>`.
//!
//! The host is loaded from a temporary data directory holding one Account whose SQLite store
//! has 50 rich messages in the open Topic, so every keystroke runs the real path: the key
//! event and the frame that dispatches it, `AppHost::poll_once` (`collect_composer_edits`,
//! `reduce`, the debounced SQLite Draft write, and the composer-only re-projection), and the
//! frame that draws the result. After 10 warmup keystrokes,
//! 200 timed ones cover plain characters, Shift+Return, `@` mention search with selection and
//! accept, `#` Channel search, `:` emoji search, and Backspace.
//!
//! Prints min, p50, p95, and max in milliseconds and exits non-zero when p95 or max reaches
//! 8 ms, or when typing changed `messages_version`.
//!
//! Run with `cargo run --release -p app --example bench_composer`.

#![allow(clippy::expect_used, clippy::print_stdout, clippy::print_stderr)]

use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Instant;

use app::{AppHost, derive_account_id};
use rune::{Env, Key, KeyEvent, Mods, Runtime};
use zmodel::{
    ChannelId, ChannelSummary, ConnectionState, ConversationKey, MessageId, ReactionView,
    TopicSummary, UserId, UserSummary,
};
use zplatform::MemorySecretStore;
use zstore::{AccountIndex, AccountIndexEntry, AccountStore, SidebarSnapshot, StoredMessage};

const REALM: &str = "https://bench.zune.test/";
const ME: u64 = 10;
const GENERAL: ChannelId = ChannelId(3);
const TOPIC: &str = "composer latency";
const MESSAGES: u64 = 50;
const WARMUP: usize = 10;
const TIMED: usize = 200;
const BUDGET_MS: f64 = 8.0;

const USERS: &[(u64, &str)] = &[
    (ME, "Ada Lovelace"),
    (8, "Iago"),
    (9, "Cordelia Lear"),
    (11, "Cordelia Chase"),
    (12, "Sam Smith"),
    (13, "Grace Hopper"),
];

const CHANNELS: &[(u64, &str)] = &[(3, "general"), (9, "design"), (14, "devel"), (15, "random")];

/// Message bodies in Zulip's rendered HTML: inline formatting, mentions, Channel links, emoji,
/// code blocks, lists, tables, quotes, and spoilers.
const BODIES: &[&str] = &[
    "<p>Hi <span class=\"user-mention\" data-user-id=\"8\">@Iago</span>, see \
     <a class=\"stream\" data-stream-id=\"9\" href=\"/#narrow/channel/9-design\">#design</a>. \
     <strong>Bold</strong>, <em>italic</em>, <del>struck</del>, <code>inline code</code>, a \
     <a href=\"https://zulip.com/help/\">help link</a> \
     <span aria-label=\"smile\" class=\"emoji emoji-1f604\" role=\"img\" title=\"smile\">:smile:</span></p>",
    "<div class=\"codehilite\" data-code-language=\"Rust\"><pre><span></span><code>\
     <span class=\"k\">fn</span> <span class=\"nf\">main</span><span class=\"p\">()</span> {\n\
     <span class=\"w\">    </span><span class=\"fm\">println!</span>(<span class=\"s\">\"hi\"</span>);\n\
     }\n</code></pre></div>",
    "<ol start=\"3\">\n<li>third</li>\n<li>fourth<ul>\n<li>nested bullet</li>\n</ul>\n</li>\n</ol>\
     <blockquote>\n<p>Quoted text with <strong>bold</strong>.</p>\n</blockquote>",
    "<table>\n<thead>\n<tr>\n<th>Language</th>\n<th>Votes</th>\n</tr>\n</thead>\n<tbody>\n\
     <tr>\n<td>Rust</td>\n<td>12</td>\n</tr>\n<tr>\n<td><code>zig</code></td>\n<td>3</td>\n</tr>\n\
     </tbody>\n</table>",
    "<div class=\"spoiler-block\"><div class=\"spoiler-header\">\n<p>Plot twist</p>\n</div>\
     <div class=\"spoiler-content\" aria-hidden=\"true\">\n<p>The butler did it.</p>\n</div></div>\
     <p>Ping <span class=\"user-mention silent\" data-user-id=\"9\">Cordelia Lear</span> and \
     <span class=\"topic-mention\">@topic</span> \
     <span aria-label=\"tada\" class=\"emoji emoji-1f389\" role=\"img\" title=\"tada\">:tada:</span></p>",
    "<p>A longer paragraph that wraps over several lines in the message list, so layout has \
     real work to do on every row: the quick brown fox jumps over the lazy dog, again and \
     again, while the build finishes and the release notes get their final review.</p>\
     <ul>\n<li>plain bullet</li>\n<li>another bullet with <em>emphasis</em></li>\n</ul>",
];

#[derive(Clone, Copy)]
enum Step {
    Char(char),
    ShiftReturn,
    Backspace,
    /// Down, then Tab, on an open autocomplete popup.
    SelectNext,
    /// Tab on an open autocomplete popup.
    Accept,
}

fn topic() -> ConversationKey {
    ConversationKey::channel_topic(GENERAL, TOPIC)
}

/// Writes `accounts.json` and an Account database with the sidebar and [`MESSAGES`] rich
/// messages in the open Topic.
fn seed(data_dir: &Path) {
    let account = derive_account_id(REALM, ME);
    let mut index = AccountIndex::load(data_dir).expect("account index");
    index
        .upsert(AccountIndexEntry {
            account_id: account.clone(),
            realm_url: REALM.to_owned(),
            display_name: "Ada Lovelace".to_owned(),
            user_id: UserId(ME),
            realm_icon_url: None,
        })
        .expect("index entry");
    index.save().expect("save index");

    let path = zstore::account_db_path(data_dir, &account).expect("db path");
    let mut store = AccountStore::open(path).expect("open store");
    let max_id = 1000 + MESSAGES;
    store
        .save_sidebar_snapshot(&SidebarSnapshot {
            realm_name: "Bench Organization".to_owned(),
            user_id: Some(UserId(ME)),
            feature_level: 517,
            users: USERS
                .iter()
                .map(|(id, name)| UserSummary {
                    id: UserId(*id),
                    full_name: (*name).to_owned(),
                    is_bot: false,
                    is_active: true,
                    avatar_url: None,
                })
                .collect(),
            channels: CHANNELS
                .iter()
                .map(|(id, name)| ChannelSummary {
                    id: ChannelId(*id),
                    name: (*name).to_owned(),
                    subscribed: true,
                    muted: false,
                    pinned: false,
                    color: None,
                    description: String::new(),
                    invite_only: false,
                })
                .collect(),
            topics: vec![(
                GENERAL,
                vec![
                    TopicSummary {
                        name: TOPIC.to_owned(),
                        max_message_id: MessageId(max_id),
                    },
                    TopicSummary {
                        name: "older topic".to_owned(),
                        max_message_id: MessageId(10),
                    },
                ],
            )],
            user_topics: Vec::new(),
            dm_conversations: Vec::new(),
            custom_emoji: Vec::new(),
        })
        .expect("sidebar snapshot");

    let rows: Vec<StoredMessage> = (1..=MESSAGES)
        .map(|n| {
            let (sender_id, sender_name) = USERS[usize::try_from(n).unwrap_or(0) % USERS.len()];
            let html = BODIES[usize::try_from(n).unwrap_or(0) % BODIES.len()];
            let reactions = if n % 3 == 0 {
                vec![ReactionView {
                    emoji_name: "tada".to_owned(),
                    emoji_code: "1f389".to_owned(),
                    reaction_type: "unicode_emoji".to_owned(),
                    user_ids: vec![UserId(8), UserId(ME)],
                }]
            } else {
                Vec::new()
            };
            StoredMessage {
                id: MessageId(1000 + n),
                conversation: topic(),
                sender_id: UserId(sender_id),
                sender_name: sender_name.to_owned(),
                timestamp: 1_797_762_600 + i64::try_from(n).unwrap_or(0) * 60,
                content_html: html.to_owned(),
                plain_text: String::new(),
                flags: vec!["read".to_owned()],
                last_edit_timestamp: None,
                reactions,
                submessages: Vec::new(),
            }
        })
        .collect();
    store.upsert_messages(&rows).expect("cache messages");
}

/// One pass of the typing script: 45 keystrokes (`SelectNext` sends two).
fn script_pass() -> Vec<Step> {
    let mut steps: Vec<Step> = "Hello team, ".chars().map(Step::Char).collect();
    steps.extend("@co".chars().map(Step::Char));
    steps.push(Step::SelectNext);
    steps.extend("see #de".chars().map(Step::Char));
    steps.push(Step::Accept);
    steps.extend(":tad".chars().map(Step::Char));
    steps.push(Step::Accept);
    steps.push(Step::ShiftReturn);
    steps.extend("Thanks!!".chars().map(Step::Char));
    steps.extend([Step::Backspace, Step::Backspace]);
    steps.push(Step::ShiftReturn);
    steps.extend("ok ".chars().map(Step::Char));
    steps
}

fn key_event(key: Key, shift: bool) -> KeyEvent {
    KeyEvent {
        key,
        mods: Mods {
            shift,
            ..Mods::default()
        },
    }
}

/// Runs one keystroke: Rune queues the key and dispatches it to the composer in the next
/// frame, the host poll then applies the edit (model, SQLite Draft, composer re-projection),
/// and a second frame draws the result.
fn press(rt: &mut Runtime<AppHost>, event: KeyEvent) {
    rt.key(event);
    rt.frame(1.0 / 60.0);
    rt.update(|host, _tx| {
        host.poll_once();
    });
    rt.frame(1.0 / 60.0);
}

fn popup_open(rt: &Runtime<AppHost>) -> bool {
    rt.state.view.composer.autocomplete.is_some()
}

/// Sends `step`'s key events, timing each one. Popup keys check that the popup is open
/// first, since Tab without it would move focus out of the composer.
fn run_step(rt: &mut Runtime<AppHost>, step: Step, timings: &mut Vec<f64>) {
    let mut timed = |rt: &mut Runtime<AppHost>, event: KeyEvent| {
        let started = Instant::now();
        press(rt, event);
        timings.push(started.elapsed().as_secs_f64() * 1000.0);
    };
    match step {
        Step::Char(c) => timed(rt, KeyEvent::from(Key::Text(c.to_string()))),
        Step::ShiftReturn => timed(rt, key_event(Key::Enter, true)),
        Step::Backspace => timed(rt, KeyEvent::from(Key::Backspace)),
        Step::SelectNext => {
            assert!(popup_open(rt), "autocomplete did not open");
            timed(rt, KeyEvent::from(Key::Down));
            assert!(popup_open(rt), "autocomplete closed on Down");
            timed(rt, KeyEvent::from(Key::Tab));
        }
        Step::Accept => {
            assert!(popup_open(rt), "autocomplete did not open");
            timed(rt, KeyEvent::from(Key::Tab));
        }
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    let rank = (p * (sorted.len() as f64 - 1.0)).round();
    sorted[rank as usize]
}

fn main() -> ExitCode {
    let data = tempfile::tempdir().expect("tempdir");
    seed(data.path());
    let mut host = AppHost::new_offline(
        data.path().to_path_buf(),
        Arc::new(MemorySecretStore::new()),
    );
    assert_eq!(host.view.conversation.key, Some(topic()), "Topic not open");
    assert_eq!(
        host.view.conversation.messages.len(),
        usize::try_from(MESSAGES).unwrap_or(0),
        "cached messages not loaded"
    );
    // Connected, so every edit also runs the outgoing typing logic. No supervisor exists,
    // so the typing notices are dropped.
    host.app_state.accounts[0].connection = ConnectionState::Connected;
    host.view.sync_from_app_state(&host.app_state);

    let mut rt = Runtime::new(
        host,
        zui::view::<AppHost>,
        (1100.0, 760.0),
        Env::new(true, 1.0),
    );
    for _ in 0..12 {
        rt.settle_all();
        rt.frame(1.0 / 60.0);
    }
    rt.click("composer/body");
    rt.frame(1.0 / 60.0);

    let mut warmup = Vec::new();
    for c in "warm up!! ".chars().take(WARMUP) {
        run_step(&mut rt, Step::Char(c), &mut warmup);
    }

    let version = rt.state.view.messages_version;
    let mut timings = Vec::with_capacity(TIMED);
    let mut script = std::iter::repeat_with(script_pass).flatten();
    while timings.len() < TIMED {
        let step = script.next().expect("endless script");
        run_step(&mut rt, step, &mut timings);
        assert_eq!(
            rt.state.view.messages_version, version,
            "typing changed messages_version"
        );
    }
    timings.truncate(TIMED);

    let body = rt.state.view.composer.body.text.clone();
    let saved = rt
        .state
        .app_state
        .accounts
        .first()
        .and_then(|a| a.drafts.get(&zmodel::DraftKey::Conversation(topic())))
        .map(|t| t.0.clone());
    assert_eq!(
        saved.as_deref(),
        Some(body.as_str()),
        "Draft not in the model"
    );
    for expected in ["@**Cordelia Lear**", "#**design**", ":tada:", "\n"] {
        assert!(body.contains(expected), "typed text lacks {expected:?}");
    }

    let mut sorted = timings.clone();
    sorted.sort_by(f64::total_cmp);
    let min = sorted[0];
    let p50 = percentile(&sorted, 0.50);
    let p95 = percentile(&sorted, 0.95);
    let max = sorted[sorted.len() - 1];
    println!(
        "composer keystrokes: {} timed after {} warmup, {} messages open",
        timings.len(),
        warmup.len(),
        MESSAGES
    );
    println!("min {min:.3} ms  p50 {p50:.3} ms  p95 {p95:.3} ms  max {max:.3} ms");
    println!("messages_version unchanged: {version}");
    if p95 >= BUDGET_MS || max >= BUDGET_MS {
        eprintln!("over budget: p95 and max must stay under {BUDGET_MS} ms");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
