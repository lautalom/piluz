//! Message list scroll latency with 100,000 rich messages in one open Topic, on a headless
//! `rune::Runtime<PiluzViewState>` (1280x800 at scale 1.0).
//!
//! The rows cycle through paragraphs with mentions and Channel links, code blocks, lists with
//! quotes, tables, spoilers, and long wrapped text, and every third row carries reactions.
//! After the initial frame settles and 10 short warmup steps, 200 timed steps wheel the list
//! in legs of 50: up across most of the list toward the oldest message, then back down, twice.
//! Every step jumps far enough to land on rows the virtual list has not mounted. A step is the
//! wheel input plus one `rt.frame(1.0 / 60.0)`.
//!
//! Prints min, p50, p95, and max in milliseconds and exits non-zero when p95 or max reaches
//! 16 ms, or when the list did not move.
//!
//! Run with `cargo run --release -p app --example bench_scroll_100k`.

#![allow(clippy::expect_used, clippy::print_stdout, clippy::print_stderr)]

use std::process::ExitCode;
use std::time::Instant;

use rune::{Env, Runtime};
use zmodel::{ChannelId, ConversationKey, MessageId, UserId};
use zrender::RenderDoc;
use zui::{MessageRow, PiluzViewState, ReactionPill};

const MESSAGES: u64 = 100_000;
const VIEWPORT: (f32, f32) = (1280.0, 800.0);
const WARMUP: usize = 10;
const TIMED: usize = 200;
/// Steps in one direction before turning around.
const LEG: usize = 50;
/// Wheel distance per step, in points. At the 72-point row estimate the list is about 7.2M
/// points tall, so one leg of [`LEG`] steps covers most of it and every step lands on rows
/// the virtual list has not mounted.
const WHEEL: f32 = 120_000.0;
const BUDGET_MS: f64 = 16.0;
const REALM: &str = "https://bench.zune.test/";
const CHANNEL: ChannelId = ChannelId(3);
const TOPIC: &str = "scroll latency";

const USERS: &[(u64, &str)] = &[
    (10, "Ada Lovelace"),
    (8, "Iago"),
    (9, "Cordelia Lear"),
    (12, "Sam Smith"),
    (13, "Grace Hopper"),
];

/// Message bodies in Zulip's rendered HTML.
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
     <blockquote>\n<p>Quoted text with <strong>bold</strong> and \
     <span class=\"user-mention silent\" data-user-id=\"9\">Cordelia Lear</span>.</p>\n</blockquote>",
    "<table>\n<thead>\n<tr>\n<th>Language</th>\n<th>Votes</th>\n</tr>\n</thead>\n<tbody>\n\
     <tr>\n<td>Rust</td>\n<td>12</td>\n</tr>\n<tr>\n<td><code>zig</code></td>\n<td>3</td>\n</tr>\n\
     </tbody>\n</table>",
    "<div class=\"spoiler-block\"><div class=\"spoiler-header\">\n<p>Plot twist</p>\n</div>\
     <div class=\"spoiler-content\" aria-hidden=\"true\">\n<p>The butler did it.</p>\n</div></div>\
     <p>Ping <span class=\"topic-mention\">@topic</span> \
     <span aria-label=\"tada\" class=\"emoji emoji-1f389\" role=\"img\" title=\"tada\">:tada:</span></p>",
    "<p>A longer paragraph that wraps over several lines in the message list, so layout has \
     real work to do on every row: the quick brown fox jumps over the lazy dog, again and \
     again, while the build finishes and the release notes get their final review.</p>\
     <ul>\n<li>plain bullet</li>\n<li>another bullet with <em>emphasis</em></li>\n</ul>",
    "<p>Short reply.</p>",
];

fn reactions(n: u64) -> Vec<ReactionPill> {
    if !n.is_multiple_of(3) {
        return Vec::new();
    }
    let mut pills = vec![ReactionPill {
        emoji_name: "tada".to_owned(),
        emoji_code: "1f389".to_owned(),
        reaction_type: "unicode_emoji".to_owned(),
        image_url: None,
        count: 2,
        reacted_by_me: true,
        reactors: "You, Iago".to_owned(),
    }];
    if n.is_multiple_of(2) {
        pills.push(ReactionPill {
            emoji_name: "thumbs_up".to_owned(),
            emoji_code: "1f44d".to_owned(),
            reaction_type: "unicode_emoji".to_owned(),
            image_url: None,
            count: 5,
            reacted_by_me: false,
            reactors: "You, Iago".to_owned(),
        });
    }
    pills
}

/// The demo window with its open Topic replaced by [`MESSAGES`] rows.
fn state() -> PiluzViewState {
    let mut view = PiluzViewState::demo_daily_driver();
    let docs: Vec<std::sync::Arc<RenderDoc>> = BODIES
        .iter()
        .map(|html| std::sync::Arc::new(zrender::parse_zulip_html(html, REALM)))
        .collect();
    let conv = ConversationKey::channel_topic(CHANNEL, TOPIC);
    let label = format!("#general › {TOPIC}");
    let len = u64::try_from(docs.len()).unwrap_or(1);
    let users = u64::try_from(USERS.len()).unwrap_or(1);
    view.conversation.messages = (0..MESSAGES)
        .map(|n| {
            let (sender_id, sender) = USERS[usize::try_from(n % users).unwrap_or(0)];
            MessageRow {
                id: MessageId(1_000 + n),
                sender_id: UserId(sender_id),
                is_mine: sender_id == 10,
                sender: sender.to_owned(),
                timestamp: 1_797_000_000 + i64::try_from(n).unwrap_or(0) * 30,
                body: docs[usize::try_from(n % len).unwrap_or(0)].clone(),
                widget: None,
                last_edit_timestamp: (n.is_multiple_of(11)).then_some(1_797_000_100),
                reactions: reactions(n),
                starred: n.is_multiple_of(97),
                unread: false,
                conversation: conv.clone(),
                conversation_label: label.clone(),
                origin: None,
            }
        })
        .collect();
    view.conversation.key = Some(conv);
    view.conversation.title = format!("general › {TOPIC}");
    view.conversation.unread = 0;
    view.messages_version = view.messages_version.wrapping_add(1);
    view
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    let rank = (p * (sorted.len() as f64 - 1.0)).round();
    sorted[rank as usize]
}

/// Wheels the list by `delta` (positive scrolls toward older messages) and draws one frame.
fn step(rt: &mut Runtime<PiluzViewState>, at: (f32, f32), delta: f32) -> f64 {
    let started = Instant::now();
    rt.wheel(at.0, at.1, delta);
    rt.frame(1.0 / 60.0);
    started.elapsed().as_secs_f64() * 1000.0
}

/// The lowest and highest of `ids` whose rows (`m<id>`) are mounted.
fn mounted_range(rt: &Runtime<PiluzViewState>, ids: &[MessageId]) -> Option<(u64, u64)> {
    let present: Vec<u64> = ids
        .iter()
        .filter(|id| rt.find(&format!("m{}", id.0)).is_some())
        .map(|id| id.0)
        .collect();
    Some((*present.first()?, *present.last()?))
}

fn main() -> ExitCode {
    let built = Instant::now();
    let view = state();
    let newest = view
        .conversation
        .messages
        .last()
        .map(|m| m.id)
        .expect("rows");
    println!(
        "built {MESSAGES} rows in {} ms",
        built.elapsed().as_millis()
    );

    let mut rt = Runtime::new(view, zui::view, VIEWPORT, Env::new(true, 1.0));
    for _ in 0..12 {
        rt.settle_all();
        rt.frame(1.0 / 60.0);
    }
    assert!(
        rt.find(&format!("m{}", newest.0)).is_some(),
        "the newest message is not on screen after settling"
    );
    let at = rt.find("messages").expect("message list");
    rt.pointer_move(at.0, at.1);
    rt.frame(1.0 / 60.0);

    let mut warmup = Vec::with_capacity(WARMUP);
    for i in 0..WARMUP {
        let delta = if i < WARMUP / 2 { 2_400.0 } else { -2_400.0 };
        warmup.push(step(&mut rt, at, delta));
    }

    // Legs alternate: up toward the oldest message, then back down toward the newest.
    let mut timings = Vec::with_capacity(TIMED);
    let mut farthest_up = newest.0;
    // Mounted rows are contiguous, so every fourth ID is enough to find the window.
    let probe: Vec<MessageId> = (0..MESSAGES)
        .step_by(4)
        .map(|n| MessageId(1_000 + n))
        .collect();
    for i in 0..TIMED {
        let leg = i / LEG;
        let delta = if leg.is_multiple_of(2) { WHEEL } else { -WHEEL };
        timings.push(step(&mut rt, at, delta));
        if i % LEG == LEG - 1
            && leg.is_multiple_of(2)
            && let Some((low, _)) = mounted_range(&rt, &probe)
        {
            farthest_up = farthest_up.min(low);
        }
    }
    let travelled = newest.0 - farthest_up;
    println!("scrolled back {travelled} messages from the newest at the farthest point");
    if travelled < 500 {
        eprintln!("the list barely moved: {travelled} messages");
        return ExitCode::FAILURE;
    }

    let mut sorted = timings.clone();
    sorted.sort_by(f64::total_cmp);
    let min = sorted[0];
    let p50 = percentile(&sorted, 0.50);
    let p95 = percentile(&sorted, 0.95);
    let max = sorted[sorted.len() - 1];
    println!(
        "scroll steps: {} timed after {} warmup, {MESSAGES} messages open, {} x {} viewport",
        timings.len(),
        warmup.len(),
        VIEWPORT.0,
        VIEWPORT.1
    );
    println!("min {min:.3} ms  p50 {p50:.3} ms  p95 {p95:.3} ms  max {max:.3} ms");
    if p95 >= BUDGET_MS || max >= BUDGET_MS {
        eprintln!("over budget: p95 and max must stay under {BUDGET_MS} ms");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
