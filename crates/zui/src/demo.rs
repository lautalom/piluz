//! A rich M1 demo state built from Zulip 13.5 message HTML, covering every block, inline, and
//! widget the views draw, an M2 variant with edits, reactions, typing, and unreads, an M3
//! variant with a multi-line Draft and the write controls, and an M4 variant with two
//! Organizations, starred messages, mentions, and display math. The Inbox variants add presence,
//! Direct Message previews, avatars, and Organization logos.

use std::sync::Arc;

use rune::Pixels;
use rune_i18n::TimeZone;
use zmodel::{
    AccountId, AccountState, ActiveView, AppState, ChannelId, ChannelSummary, ConnectionState,
    ConversationKey, CustomEmoji, DEFAULT_TYPING_EXPIRY_MS, DmPreview, DraftKey, DraftText,
    MessageId, MessageView, PollOptionView, PollView, TodoTaskView, TodoView, TopicSummary,
    TypingEntry, UserId, UserPresence, UserSummary, WidgetView,
};

use crate::{
    ChannelBrowserState, McpBarVariant, McpClientStatus, McpPanelState, PiluzViewState,
    SignInPrompt, SignInReason, SsoMethodItem,
};

/// The demo Organization's URL; every relative URL in the demo HTML resolves against it.
pub const DEMO_REALM: &str = "https://chat.zune.test/";

const ME: UserId = UserId(10);
const IAGO: UserId = UserId(8);
const CORDELIA: UserId = UserId(9);
const GENERAL: ChannelId = ChannelId(3);
const DESIGN: ChannelId = ChannelId(9);
const TOPIC: &str = "M1 demo";

/// Inline formatting, mentions, links, emoji, a timestamp, and inline math.
const INLINE_HTML: &str = concat!(
    "<h1>Release notes</h1>",
    "<p>Hi <span class=\"user-mention\" data-user-id=\"8\">@Iago</span> and ",
    "<span class=\"user-mention silent\" data-user-id=\"9\">Cordelia</span>, see ",
    "<a class=\"stream\" data-stream-id=\"9\" href=\"/#narrow/channel/9-design\">#design</a> and ",
    "<a class=\"stream-topic\" data-stream-id=\"9\" href=\"/#narrow/channel/9-design/topic/mockups\">",
    "#design &gt; mockups</a>. <strong>Bold</strong>, <em>italic</em>, <del>struck</del>, ",
    "<strong><em>both</em></strong>, <code>inline code</code>, and a ",
    "<a href=\"https://zulip.com/help/\" title=\"Zulip help\">help link</a> ",
    "<span aria-label=\"smile\" class=\"emoji emoji-1f604\" role=\"img\" title=\"smile\">:smile:</span> ",
    "<span aria-label=\"woman shrugging\" class=\"emoji emoji-1f937-200d-2640\" role=\"img\" ",
    "title=\"woman shrugging\">:woman_shrugging:</span> ",
    "<img alt=\":zune:\" class=\"emoji\" src=\"/user_avatars/2/emoji/images/zune.png\" title=\"zune\"> ",
    "due <time datetime=\"2026-12-24T15:00:00Z\">Thu, Dec 24, 2026, 3:00 PM</time><br>",
    "with math <span class=\"katex\"><span class=\"katex-mathml\"><math><semantics><mrow><mi>E</mi>",
    "</mrow><annotation encoding=\"application/x-tex\">E=mc^2</annotation></semantics></math>",
    "</span><span class=\"katex-html\" aria-hidden=\"true\">E=mc2</span></span>. ",
    "Ping <span class=\"user-group-mention\" data-user-group-id=\"3\">@support</span>, ",
    "<span class=\"topic-mention\">@topic</span>, and ",
    "<span class=\"user-mention channel-wildcard-mention\" data-user-id=\"*\">@all</span>. ",
    "Context: <a class=\"message-link\" href=\"/#narrow/channel/9-design/topic/mockups/near/120\">",
    "#design &gt; mockups @ 💬</a> <img alt=\":zune:\" class=\"emoji\" ",
    "src=\"/user_avatars/2/emoji/images/zune.png\" title=\"zune\"></p>",
    "<h3>Smaller heading</h3>",
);

/// Code, quote, nested lists, a table, and a rule.
const STRUCTURE_HTML: &str = concat!(
    "<div class=\"codehilite\" data-code-language=\"Rust\"><pre><span></span><code>",
    "<span class=\"k\">fn</span><span class=\"w\"> </span><span class=\"nf\">main</span>",
    "<span class=\"p\">()</span><span class=\"w\"> </span><span class=\"p\">{</span>\n",
    "<span class=\"w\">    </span><span class=\"kd\">let</span><span class=\"w\"> </span>",
    "<span class=\"n\">n</span><span class=\"w\"> </span><span class=\"o\">=</span>",
    "<span class=\"w\"> </span><span class=\"mi\">42</span><span class=\"p\">;</span>\n",
    "<span class=\"w\">    </span><span class=\"fm\">println!</span><span class=\"p\">(</span>",
    "<span class=\"s\">\"n = {n}\"</span><span class=\"p\">);</span><span class=\"w\"> </span>",
    "<span class=\"c1\">// greet</span>\n<span class=\"p\">}</span>\n</code></pre></div>",
    "<blockquote>\n<p>Quoted text with <strong>bold</strong>.</p>\n</blockquote>",
    "<ol start=\"3\">\n<li>third</li>\n<li>fourth<ul>\n<li>nested bullet</li>\n</ul>\n</li>\n</ol>",
    "<ul>\n<li>plain bullet</li>\n</ul>",
    "<table>\n<thead>\n<tr>\n<th>Language</th>\n<th>Votes</th>\n</tr>\n</thead>\n<tbody>\n",
    "<tr>\n<td>Rust</td>\n<td>12</td>\n</tr>\n<tr>\n<td><code>zig</code></td>\n<td>3</td>\n</tr>\n",
    "</tbody>\n</table>",
    "<hr>",
    "<pre><code>plain preformatted text</code></pre>",
);

/// A spoiler, image, video, audio, a link preview, display math, and an inline image.
const MEDIA_HTML: &str = concat!(
    "<div class=\"spoiler-block\"><div class=\"spoiler-header\">\n<p>Plot twist</p>\n</div>",
    "<div class=\"spoiler-content\" aria-hidden=\"true\">\n<p>The butler did it.</p>\n</div></div>",
    "<div class=\"message_inline_image\"><a href=\"/user_uploads/2/ab/screenshot.png\" ",
    "title=\"screenshot.png\"><img data-original-dimensions=\"1920x1080\" ",
    "src=\"/user_uploads/thumbnail/2/ab/screenshot.png/840x560.webp\"></a></div>",
    "<div class=\"message_inline_image message_inline_video\"><a href=\"/user_uploads/2/cd/demo.mp4\" ",
    "title=\"demo.mp4\"><video preload=\"metadata\" src=\"/user_uploads/2/cd/demo.mp4\"></video></a></div>",
    "<p><audio controls preload=\"metadata\" src=\"/user_uploads/2/ef/voice.m4a\" title=\"voice.m4a\">",
    "</audio></p>",
    "<div class=\"message_embed\"><a class=\"message_embed_image\" href=\"https://zulip.com/\" ",
    "style=\"background-image: url(&quot;https://zulip.com/static/images/logo/zulip-icon-128x128.png&quot;)\">",
    "</a><div class=\"data-container\"><div class=\"message_embed_title\">",
    "<a href=\"https://zulip.com/\" title=\"Zulip\">Zulip</a></div>",
    "<div class=\"message_embed_description\">Organized team chat for distributed teams.</div>",
    "</div></div>",
    "<p><span class=\"katex-display\"><span class=\"katex\"><span class=\"katex-mathml\">",
    "<math display=\"block\"><semantics><mrow><mi>x</mi></mrow>",
    "<annotation encoding=\"application/x-tex\">\\int_0^1 x\\,dx = \\tfrac12</annotation>",
    "</semantics></math></span><span class=\"katex-html\" aria-hidden=\"true\">x</span></span></span></p>",
    "<p>Inline preview: <img alt=\"diagram\" class=\"inline-image\" ",
    "src=\"/user_uploads/thumbnail/2/gh/diagram.png/840x560.webp\" ",
    "data-original-src=\"/user_uploads/2/gh/diagram.png\"></p>",
);

fn user(id: UserId, name: &str) -> (UserId, UserSummary) {
    (
        id,
        UserSummary {
            id,
            full_name: name.to_owned(),
            is_bot: false,
            is_active: true,
            avatar_url: None,
        },
    )
}

fn channel(id: ChannelId, name: &str, color: &str, pinned: bool) -> (ChannelId, ChannelSummary) {
    (
        id,
        ChannelSummary {
            id,
            name: name.to_owned(),
            subscribed: true,
            muted: false,
            pinned,
            color: Some(color.to_owned()),
            description: String::new(),
            invite_only: false,
        },
    )
}

fn topic(name: &str, max: u64) -> TopicSummary {
    TopicSummary {
        name: name.to_owned(),
        max_message_id: MessageId(max),
    }
}

fn message(
    id: u64,
    sender: (UserId, &str),
    timestamp: i64,
    conversation: &ConversationKey,
    html: &str,
    widget: Option<WidgetView>,
) -> MessageView {
    MessageView {
        id: MessageId(id),
        sender_id: sender.0,
        sender_name: sender.1.to_owned(),
        timestamp,
        conversation: conversation.clone(),
        body: Arc::new(zrender::parse_zulip_html(html, DEMO_REALM)),
        flags: Vec::new(),
        widget,
        last_edit_timestamp: None,
        reactions: Vec::new(),
        submessages: Vec::new(),
    }
}

fn poll() -> WidgetView {
    let option = |key: &str, text: &str, voters: &[u64]| PollOptionView {
        key: key.to_owned(),
        text: text.to_owned(),
        voter_ids: voters.iter().copied().map(UserId).collect(),
    };
    WidgetView::Poll(PollView {
        question: "Where should the team offsite be?".to_owned(),
        options: vec![
            option("canned,0", "Lisbon", &[8, 9, 10]),
            option("canned,1", "Montréal", &[8]),
            option("10,2", "Online again", &[]),
        ],
    })
}

fn todo() -> WidgetView {
    let task = |key: &str, task: &str, desc: &str, completed: bool| TodoTaskView {
        key: key.to_owned(),
        task: task.to_owned(),
        desc: desc.to_owned(),
        completed,
    };
    WidgetView::Todo(TodoView {
        title: "M1 launch checklist".to_owned(),
        tasks: vec![
            task(
                "0,canned",
                "Ship read-only UI",
                "Rune views for every block",
                true,
            ),
            task("1,canned", "Wire app to zsync", "", false),
            task(
                "2,10",
                "Write release notes",
                "Mention the offline cache",
                false,
            ),
        ],
    })
}

/// The demo's model: one Account with two Channels, Topics, a Direct Message, and an open
/// Topic holding the rich messages.
pub fn demo_app_state() -> AppState {
    let id = AccountId("demo".to_owned());
    let mut acct = AccountState::new(id.clone(), DEMO_REALM);
    acct.realm_name = "Piluz Demo".to_owned();
    acct.user_id = Some(ME);
    acct.connection = ConnectionState::Connected;
    acct.users = [
        user(ME, "Ada Lovelace"),
        user(IAGO, "Iago"),
        user(CORDELIA, "Cordelia Lear"),
    ]
    .into_iter()
    .collect();
    acct.channels = [
        channel(GENERAL, "general", "#76ce90", true),
        channel(DESIGN, "design", "#a6c7e5", false),
    ]
    .into_iter()
    .collect();
    acct.apply_topics(
        GENERAL,
        vec![topic(TOPIC, 105), topic("welcome", 90), topic("lunch", 80)],
    );
    acct.apply_topics(DESIGN, vec![topic("mockups", 120), topic("icons", 60)]);
    let dm = ConversationKey::direct_message([ME, IAGO]);
    acct.note_dm(dm.clone(), MessageId(130));
    acct.note_dm(ConversationKey::direct_message([ME]), MessageId(40));
    if let ConversationKey::DirectMessage(users) = &dm {
        acct.unread.add_dm_message(MessageId(130), users);
    }
    acct.unread
        .add_channel_message(MessageId(120), DESIGN, "mockups");

    let open = ConversationKey::channel_topic(GENERAL, TOPIC);
    acct.active_conversation = Some(open.clone());
    acct.messages.reset(Some(open.clone()));
    let iago = (IAGO, "Iago");
    let cordelia = (CORDELIA, "Cordelia Lear");
    let me = (ME, "Ada Lovelace");
    // 2026-12-20 09:15 UTC and onwards.
    let t0 = 1_797_758_100;
    for view in [
        message(101, iago, t0, &open, INLINE_HTML, None),
        message(102, cordelia, t0 + 120, &open, STRUCTURE_HTML, None),
        message(103, me, t0 + 360, &open, MEDIA_HTML, None),
        message(
            104,
            iago,
            t0 + 600,
            &open,
            "<p>/poll Where should the team offsite be?</p>",
            Some(poll()),
        ),
        message(
            105,
            me,
            t0 + 3_660,
            &open,
            "<p>/todo M1 launch checklist</p>",
            Some(todo()),
        ),
    ] {
        acct.messages.upsert(view);
    }

    AppState {
        accounts: vec![acct],
        active_account: Some(id),
        now_ms: 0,
        unix_secs: 0,
    }
}

/// [`demo_app_state`] with live-event state: an edited message, reactions from several users
/// (some by the current user), Iago typing in the open Topic, and unreads in other Topics and
/// a Direct Message.
pub fn demo_live_app_state() -> AppState {
    let mut app = demo_app_state();
    let acct = &mut app.accounts[0];
    let open = ConversationKey::channel_topic(GENERAL, TOPIC);
    // 2026-12-20 10:20 UTC, after the last rich message.
    let t = 1_797_762_000;
    let mut shipping = message(
        106,
        (CORDELIA, "Cordelia Lear"),
        t,
        &open,
        "<p>Live updates are in. Reactions and typing show up without a reload.</p>",
        None,
    );
    shipping.last_edit_timestamp = Some(t + 90);
    for user in [IAGO, CORDELIA, ME] {
        shipping.add_reaction("unicode_emoji", "1f44d", "thumbs_up", user);
    }
    shipping.add_reaction("unicode_emoji", "1f389", "tada", IAGO);
    shipping.add_reaction("realm_emoji", "2", "shipit", ME);
    acct.messages.upsert(shipping);
    acct.note_topic(GENERAL, TOPIC, MessageId(106));
    if let Some(todo) = acct.messages.get_mut(MessageId(105)) {
        todo.add_reaction("unicode_emoji", "1f389", "tada", IAGO);
        todo.add_reaction("unicode_emoji", "1f389", "tada", CORDELIA);
        todo.add_reaction("zulip_extra_emoji", "zulip", "zulip", CORDELIA);
    }

    acct.typing.insert(
        open,
        vec![TypingEntry {
            user_id: IAGO,
            expires_at_ms: DEFAULT_TYPING_EXPIRY_MS,
        }],
    );

    acct.unread
        .add_channel_message(MessageId(88), GENERAL, "welcome");
    acct.unread
        .add_channel_message(MessageId(89), GENERAL, "welcome");
    acct.unread
        .add_channel_message(MessageId(59), DESIGN, "icons");
    if let ConversationKey::DirectMessage(users) = ConversationKey::direct_message([ME, IAGO]) {
        acct.unread.add_dm_message(MessageId(129), &users);
    }
    app
}

/// The Draft [`demo_write_app_state`] leaves in the open Topic: two lines with a finished
/// mention, a Topic link, and an emoji, ending in an open `@` mention for autocomplete.
pub const DEMO_WRITE_DRAFT: &str =
    "Thanks @**Iago**, the notes are in #**design>mockups** :tada:\nNext up: a review from @Cor";

/// [`demo_live_app_state`] set up for writing: Organization custom emoji, more users to
/// mention, a reply of the current user's with reactions, and a multi-line Draft in the open
/// Topic.
pub fn demo_write_app_state() -> AppState {
    let mut app = demo_live_app_state();
    let acct = &mut app.accounts[0];
    let open = ConversationKey::channel_topic(GENERAL, TOPIC);
    acct.custom_emoji = vec![
        CustomEmoji {
            id: "2".to_owned(),
            name: "shipit".to_owned(),
            source_url: "/user_avatars/2/emoji/images/2.png".to_owned(),
            deactivated: false,
        },
        CustomEmoji {
            id: "3".to_owned(),
            name: "zune".to_owned(),
            source_url: "/user_avatars/2/emoji/images/zune.png".to_owned(),
            deactivated: false,
        },
    ];
    acct.users.extend([
        user(UserId(11), "Cordelia Chase"),
        user(UserId(12), "Sam Smith"),
        user(UserId(13), "Sam Smith"),
    ]);
    // 2026-12-20 10:30 UTC.
    let t = 1_797_762_600;
    let mut reply = message(
        107,
        (ME, "Ada Lovelace"),
        t,
        &open,
        "<p>Composer next: mentions, Topic links, emoji, and attachments.</p>",
        None,
    );
    reply.add_reaction("unicode_emoji", "1f680", "rocket", IAGO);
    reply.add_reaction("unicode_emoji", "1f440", "eyes", CORDELIA);
    acct.messages.upsert(reply);
    acct.note_topic(GENERAL, TOPIC, MessageId(107));
    acct.typing.clear();
    acct.drafts.insert(
        DraftKey::Conversation(open),
        DraftText(DEMO_WRITE_DRAFT.to_owned()),
    );
    acct.draft_revision += 1;
    app
}

/// A short message with display math, starred in [`demo_daily_driver_app_state`].
const MATH_HTML: &str = concat!(
    "<p>Budget check for the offsite:</p>",
    "<p><span class=\"katex-display\"><span class=\"katex\"><span class=\"katex-mathml\">",
    "<math display=\"block\"><semantics><mrow><mi>c</mi></mrow>",
    "<annotation encoding=\"application/x-tex\">\\sum_{i=1}^{3} c_i \\le 4200</annotation>",
    "</semantics></math></span><span class=\"katex-html\" aria-hidden=\"true\">c</span></span></span></p>",
);

/// The second Organization in [`demo_daily_driver_app_state`].
const LABS_REALM: &str = "https://labs.zune.test/";

/// [`demo_live_app_state`] for the M4 daily-driver scene: a second Organization with unreads,
/// a starred message with display math, an unread mention, and the Topic opened through
/// `ActiveView::Conversation`, with auto-mark-read on.
pub fn demo_daily_driver_app_state() -> AppState {
    let mut app = demo_live_app_state();
    let acct = &mut app.accounts[0];
    let open = ConversationKey::channel_topic(GENERAL, TOPIC);
    acct.typing.clear();
    // 2026-12-20 10:40 UTC.
    let t = 1_797_763_200;
    acct.messages.upsert(message(
        107,
        (CORDELIA, "Cordelia Lear"),
        t,
        &open,
        MATH_HTML,
        None,
    ));
    acct.note_topic(GENERAL, TOPIC, MessageId(107));
    acct.starred_ids.extend([MessageId(104), MessageId(107)]);
    acct.unread
        .add_channel_message(MessageId(121), DESIGN, "mockups");
    acct.unread.add_mention(MessageId(121));
    acct.auto_mark_read = true;
    acct.set_active_view(Some(ActiveView::Conversation(open)));

    let labs_id = AccountId("labs".to_owned());
    let mut labs = AccountState::new(labs_id, LABS_REALM);
    labs.realm_name = "Zune Labs".to_owned();
    labs.user_id = Some(ME);
    labs.connection = ConnectionState::Connected;
    labs.users = [user(ME, "Ada Lovelace"), user(UserId(20), "Grace Hopper")]
        .into_iter()
        .collect();
    let research = ChannelId(4);
    labs.channels = [channel(research, "research", "#e4a5a5", false)]
        .into_iter()
        .collect();
    labs.apply_topics(research, vec![topic("compilers", 52), topic("papers", 40)]);
    for (id, name) in [
        (50, "compilers"),
        (51, "compilers"),
        (52, "compilers"),
        (40, "papers"),
    ] {
        labs.unread
            .add_channel_message(MessageId(id), research, name);
    }
    app.accounts.push(labs);
    app
}

/// [`demo_daily_driver_app_state`] with a Channel of ten Topics, two muted Channels, a private one,
/// and three that the user has not joined, for the `sidebar-channels`, `channel-browser`, and
/// `settings` scenes.
pub fn demo_channels_app_state() -> AppState {
    let mut app = demo_daily_driver_app_state();
    let acct = &mut app.accounts[0];
    let more = [
        (
            21,
            "random",
            "#e79ab5",
            "Lunch, music, and pictures of pets.",
        ),
        (22, "build-logs", "#c2c2c2", "Posted by the CI bot."),
        (23, "leads", "#f4ae55", "Planning for team leads."),
        (
            24,
            "events",
            "#95a5fd",
            "Meetups, talks, and the yearly retreat. Say hi if you want to help.",
        ),
        (
            25,
            "françois-interne",
            "#a47462",
            "Interne au bureau de Lyon",
        ),
        (26, "support", "#53a063", ""),
    ];
    for (id, name, color, description) in more {
        let (id, mut row) = channel(ChannelId(id), name, color, false);
        row.description = description.to_owned();
        row.muted = matches!(name, "random" | "build-logs");
        row.invite_only = name == "leads";
        row.subscribed = row.muted || row.invite_only;
        acct.unread.set_channel_muted(id, row.muted);
        acct.channels.insert(id, row);
    }
    if let Some(general) = acct.channels.get_mut(&GENERAL) {
        general.description = "Everything that fits nowhere else.".to_owned();
    }
    let topics = [
        "release checklist",
        "hiring",
        "office moves",
        "metrics dashboard",
        "retrospective",
        "travel",
        "onboarding notes",
    ];
    for (id, name) in (80..90).rev().zip(topics) {
        acct.note_topic(GENERAL, name, MessageId(id));
    }
    acct.apply_topics(
        ChannelId(21),
        vec![topic("lunch spots", 88), topic("pets", 70)],
    );
    acct.apply_topics(ChannelId(22), vec![topic("main", 87)]);
    acct.apply_topics(ChannelId(23), vec![topic("roadmap", 86)]);
    app
}

/// [`demo_channels_app_state`] with the view of its largest Channel open, for the `channel` scene:
/// one first message is long, one is a poll, one failed to load, and some are not there yet.
pub fn demo_channel_view_app_state() -> AppState {
    let mut app = demo_channels_app_state();
    let acct = &mut app.accounts[0];
    // 2026-12-18 09:12 UTC.
    let t = 1_797_585_120;
    let long = STRUCTURE_HTML.repeat(3);
    let hamlet = (UserId(12), "Hamlet Prince");
    let iago = (IAGO, "Iago");
    let cordelia = (CORDELIA, "Cordelia Lear");
    let starts = [
        (
            TOPIC,
            iago,
            "<p>Which build do we ship on Friday?</p>",
            None,
        ),
        ("release checklist", cordelia, long.as_str(), None),
        ("hiring", hamlet, "<p>Two candidates this week.</p>", None),
        ("office moves", iago, "<p>Which floor?</p>", Some(poll())),
        ("metrics dashboard", cordelia, INLINE_HTML, None),
    ];
    for (id, (name, sender, html, widget)) in (30_u32..).zip(starts) {
        let topic = ConversationKey::channel_topic(GENERAL, name);
        let sent = t + 60 * i64::from(id);
        let start = message(id.into(), sender, sent, &topic, html, widget);
        acct.topic_starts.set(GENERAL, name, Some(start));
    }
    acct.topic_starts.set(GENERAL, "travel", None);
    acct.set_active_view(Some(ActiveView::Channel(GENERAL)));
    app
}

/// The other people in [`demo_dm_inbox_app_state`]: name, seconds since they were active, and
/// seconds since a client of theirs was connected.
const DEMO_PEOPLE: [(u64, &str, i64, i64); 9] = [
    (11, "Zoe Quinn", 20, 20),
    (12, "Hamlet Prince", 900, 30),
    (13, "Prospero Duke", 90_000, 90_000),
    (14, "Aaron Moor", 10, 10),
    (15, "Beatrice Messina", 40, 40),
    (16, "Desdemona Brabantio", 1_200, 45),
    (17, "Othello Moor", 7_200, 7_200),
    (18, "Polonius Elsinore", 86_400, 86_400),
    (19, "Rosalind Arden", 260_000, 260_000),
];

/// [`demo_daily_driver_app_state`] for the Inbox scenes: more people, who is around, previews of
/// one-to-one, group, and self Direct Messages, and avatars for some. The Direct Message with Iago
/// is open.
pub fn demo_dm_inbox_app_state() -> AppState {
    let mut app = demo_daily_driver_app_state();
    let acct = &mut app.accounts[0];
    acct.users
        .extend(DEMO_PEOPLE.map(|(id, name, _, _)| user(UserId(id), name)));
    for id in [IAGO, CORDELIA, UserId(11), UserId(14), UserId(16)] {
        if let Some(user) = acct.users.get_mut(&id) {
            user.avatar_url = Some(format!("/user_avatars/2/demo/{}.png", id.0));
        }
    }
    acct.server_clock_offset_secs = Some(DEMO_NOW_SECS);
    let seen = |active: i64, idle: i64| UserPresence {
        active_timestamp: Some(DEMO_NOW_SECS - active),
        idle_timestamp: Some(DEMO_NOW_SECS - idle),
    };
    acct.presence = DEMO_PEOPLE
        .iter()
        .map(|(id, _, active, idle)| (UserId(*id), seen(*active, *idle)))
        .chain([
            (ME, seen(5, 5)),
            (IAGO, seen(15, 15)),
            (CORDELIA, seen(600, 25)),
        ])
        .collect();

    let iago = ConversationKey::direct_message([ME, IAGO]);
    let group = ConversationKey::direct_message([ME, CORDELIA, UserId(12)]);
    let previews = [
        (
            iago.clone(),
            133,
            (IAGO, "Iago"),
            40,
            "Great. I will bring the printed copies to the review.",
        ),
        (
            group,
            131,
            (CORDELIA, "Cordelia Lear"),
            12 * 60,
            "Can one of you check the new icons before lunch?",
        ),
        (
            ConversationKey::direct_message([ME, UserId(11)]),
            127,
            (ME, "Ada Lovelace"),
            3 * 3_600,
            "Thanks, the crash is gone in this build.",
        ),
        (
            ConversationKey::direct_message([ME, UserId(16)]),
            119,
            (UserId(16), "Desdemona Brabantio"),
            2 * 86_400,
            "See you on Thursday!",
        ),
        (
            ConversationKey::direct_message([ME, UserId(13)]),
            98,
            (UserId(13), "Prospero Duke"),
            16 * 86_400,
            "The storm took the build server down again.",
        ),
        (
            ConversationKey::direct_message([ME]),
            40,
            (ME, "Ada Lovelace"),
            75 * 86_400,
            "Reading list: Notes on the Analytical Engine",
        ),
    ];
    for (key, id, sender, ago, text) in previews {
        acct.note_dm(key.clone(), MessageId(id));
        if let Some(dm) = acct.dm_conversations.iter_mut().find(|dm| dm.key == key) {
            dm.preview = Some(DmPreview {
                message_id: MessageId(id),
                sender_id: sender.0,
                sender_name: sender.1.to_owned(),
                preview_text: text.to_owned(),
                timestamp: DEMO_NOW_SECS - ago,
            });
        }
    }
    for (id, other) in [(118, 16), (119, 16)] {
        if let ConversationKey::DirectMessage(users) =
            ConversationKey::direct_message([ME, UserId(other)])
        {
            acct.unread.add_dm_message(MessageId(id), &users);
        }
    }

    acct.set_active_view(Some(ActiveView::for_conversation(iago.clone())));
    acct.messages.reset(Some(iago.clone()));
    let from_iago = (IAGO, "Iago");
    let me = (ME, "Ada Lovelace");
    let t0 = DEMO_NOW_SECS - 1_500;
    for (id, sender, after, html) in [
        (128, from_iago, 0, "<p>Did the release notes go out?</p>"),
        (
            129,
            me,
            120,
            "<p>Not yet. I am waiting for the <strong>macOS</strong> build.</p>",
        ),
        (
            130,
            from_iago,
            300,
            "<p>Fine by me. Could you add the new <code>--help</code> flag to them?</p>",
        ),
        (132, me, 900, "<p>Done, it is in the second section.</p>"),
        (
            133,
            from_iago,
            1_460,
            "<p>Great. I will bring the printed copies to the review.</p>",
        ),
    ] {
        acct.messages
            .upsert(message(id, sender, t0 + after, &iago, html, None));
    }
    app
}

/// A square image for `seed` standing in for a downloaded avatar or logo: bright to its corners,
/// so a missing round clip shows, with a pale shape in the middle.
fn demo_image(seed: u32) -> Pixels {
    const SIDE: u32 = 96;
    const COLORS: [[u32; 3]; 5] = [
        [230, 120, 60],
        [70, 170, 200],
        [200, 80, 150],
        [90, 190, 110],
        [150, 120, 230],
    ];
    let color = COLORS[seed as usize % COLORS.len()];
    let inside = |x: u32, y: u32, cx: u32, cy: u32, r: u32| {
        x.abs_diff(cx).pow(2) + y.abs_diff(cy).pow(2) <= r * r
    };
    let mut rgba = Vec::with_capacity((SIDE * SIDE * 4) as usize);
    for y in 0..SIDE {
        for x in 0..SIDE {
            if inside(x, y, 48, 36, 17) || inside(x, y, 48, 96, 34) {
                rgba.extend([250, 240, 225, 255]);
            } else {
                // Darker towards the bottom.
                let shade = |c: u32| u8::try_from(c * (160 - y / 2) / 160).unwrap_or(u8::MAX);
                rgba.extend([shade(color[0]), shade(color[1]), shade(color[2]), 255]);
            }
        }
    }
    Pixels::from_rgba(SIDE, SIDE, rgba)
}

/// The Organization in [`demo_rtl_app_state`].
const RTL_REALM: &str = "https://shams.zune.test/";

/// An Arabic message mixing a URL, inline code, and an English product name into the text.
const RTL_MIXED_HTML: &str = concat!(
    "<p>صباح الخير يا فريق! نسخة Piluz 0.2 جاهزة للتجربة على ",
    "<a href=\"https://shams.zune.test/releases/0.2\">https://shams.zune.test/releases/0.2</a>. ",
    "شغّلوا <code>cargo test -p zui</code> قبل الدمج من فضلكم.</p>",
);

/// Arabic text around a code block that must stay left to right.
const RTL_CODE_HTML: &str = concat!(
    "<p>هذا هو التغيير في دالة <code>set_locale</code>:</p>",
    "<div class=\"codehilite\" data-code-language=\"Rust\"><pre><span></span><code>",
    "<span class=\"k\">fn</span><span class=\"w\"> </span><span class=\"nf\">main</span>",
    "<span class=\"p\">()</span><span class=\"w\"> </span><span class=\"p\">{</span>\n",
    "<span class=\"w\">    </span><span class=\"n\">view</span><span class=\"p\">.</span>",
    "<span class=\"n\">set_locale</span><span class=\"p\">(</span>",
    "<span class=\"s\">\"es\"</span><span class=\"p\">);</span>",
    "<span class=\"w\"> </span><span class=\"c1\">// RTL</span>\n",
    "<span class=\"p\">}</span>\n</code></pre></div>",
);

/// An English message in the Arabic Organization, which keeps its own direction.
const RTL_ENGLISH_HTML: &str =
    "<p>Thanks! I checked the messages in Hebrew too, and they read correctly.</p>";

/// A right-to-left demo model: an Arabic Organization with Arabic Channel and Topic names,
/// and messages that mix Arabic with English, inline code, a URL, and a code block.
pub fn demo_rtl_app_state() -> AppState {
    let id = AccountId("shams".to_owned());
    let mut acct = AccountState::new(id.clone(), RTL_REALM);
    acct.realm_name = "فريق شمس".to_owned();
    acct.user_id = Some(ME);
    acct.connection = ConnectionState::Connected;
    let layla = (IAGO, "ليلى حداد");
    let omar = (CORDELIA, "عمر الخطيب");
    let me = (ME, "Ada Lovelace");
    acct.users = [user(ME, me.1), user(IAGO, layla.1), user(CORDELIA, omar.1)]
        .into_iter()
        .collect();
    acct.channels = [
        channel(GENERAL, "عام", "#76ce90", true),
        channel(DESIGN, "التصميم", "#a6c7e5", false),
    ]
    .into_iter()
    .collect();
    let topic_name = "إطلاق النسخة 0.2";
    acct.apply_topics(GENERAL, vec![topic(topic_name, 203), topic("ترحيب", 150)]);
    acct.apply_topics(DESIGN, vec![topic("الأيقونات", 120)]);
    acct.note_dm(ConversationKey::direct_message([ME, IAGO]), MessageId(140));
    acct.unread
        .add_channel_message(MessageId(120), DESIGN, "الأيقونات");

    let open = ConversationKey::channel_topic(GENERAL, topic_name);
    acct.active_conversation = Some(open.clone());
    acct.messages.reset(Some(open.clone()));
    // 2026-12-20 09:15 UTC and onwards.
    let t0 = 1_797_758_100;
    for view in [
        message(201, layla, t0, &open, RTL_MIXED_HTML, None),
        message(202, omar, t0 + 240, &open, RTL_CODE_HTML, None),
        message(203, me, t0 + 600, &open, RTL_ENGLISH_HTML, None),
    ] {
        acct.messages.upsert(view);
    }
    AppState {
        accounts: vec![acct],
        active_account: Some(id),
        now_ms: 0,
        unix_secs: 0,
    }
}

/// What the demos take as the current time, 2026-12-20 11:00 UTC: later the same day than every
/// demo message, so their times show without a date.
const DEMO_NOW_SECS: i64 = 1_797_764_400;

impl PiluzViewState {
    /// Pins the clock and time zone, so a demo draws the same on every machine and day.
    fn with_demo_clock(mut self) -> Self {
        self.timestamp_tz = TimeZone::Utc;
        self.timestamp_now_secs = Some(DEMO_NOW_SECS);
        self
    }

    /// A populated window for screenshots and manual checks: [`demo_app_state`] projected with
    /// the login form closed.
    pub fn demo_rich() -> Self {
        Self::from_app_state(&demo_app_state()).with_demo_clock()
    }

    /// [`demo_live_app_state`] projected with the login form closed.
    pub fn demo_live() -> Self {
        Self::from_app_state(&demo_live_app_state()).with_demo_clock()
    }

    /// [`demo_write_app_state`] projected with the Draft loaded and the caret at its end, so
    /// the `@Cor` mention popup is open.
    pub fn demo_write() -> Self {
        let mut view = Self::from_app_state(&demo_write_app_state()).with_demo_clock();
        let end = view.composer.body.text.len();
        view.composer.body.set_caret(end);
        view.refresh_autocomplete();
        view
    }

    /// [`demo_daily_driver_app_state`] projected for the `m4-daily` scene.
    pub fn demo_daily_driver() -> Self {
        Self::from_app_state(&demo_daily_driver_app_state()).with_demo_clock()
    }

    /// `app` with every avatar the view asks for and both Organizations' logos decoded.
    fn demo_with_avatars(app: &AppState) -> Self {
        let mut view = Self::from_app_state(app).with_demo_clock();
        for (seed, url) in (0..).zip(view.dm_inbox_avatar_urls()) {
            view.insert_media(url, demo_image(seed), 0);
        }
        for (seed, org) in (3..).zip(&view.organizations) {
            view.shared
                .org_icons
                .insert(org.account_id.clone(), demo_image(seed));
        }
        view
    }

    /// [`demo_dm_inbox_app_state`] with its avatars and logos, for the `dm-inbox` scene.
    pub fn demo_dm_inbox() -> Self {
        Self::demo_with_avatars(&demo_dm_inbox_app_state())
    }

    /// [`demo_dm_inbox_app_state`] after a start without a saved sign-in, for the `signed-out`
    /// scene.
    pub fn demo_signed_out() -> Self {
        let mut app = demo_dm_inbox_app_state();
        let acct = &mut app.accounts[0];
        acct.connection = ConnectionState::Offline;
        let (id, realm_url) = (acct.id.clone(), acct.realm_url.clone());
        let mut view = Self::demo_with_avatars(&app);
        let reason = SignInReason::MissingCredentials;
        view.shared
            .sign_in_required
            .insert(id, SignInPrompt { realm_url, reason });
        view
    }

    /// The Inbox with no Direct Message open, for the `dm-inbox-empty` scene.
    pub fn demo_dm_inbox_empty() -> Self {
        Self::demo_dm_view(ActiveView::Inbox { selected: None })
    }

    /// [`demo_channels_app_state`] for the `sidebar-channels` scene, with only `general` expanded.
    pub fn demo_channels() -> Self {
        let mut view = Self::from_app_state(&demo_channels_app_state()).with_demo_clock();
        view.toggle_channel(DESIGN);
        view.toggle_channel(ChannelId(23));
        view
    }

    /// [`demo_channel_view_app_state`] for the `channel` scene.
    pub fn demo_channel_view() -> Self {
        Self::from_app_state(&demo_channel_view_app_state()).with_demo_clock()
    }

    /// "Browse channels" for the `channel-browser` scene: one Channel is being joined, and the
    /// question about leaving the private one is open.
    pub fn demo_channel_browser() -> Self {
        let mut view = Self::demo_channels();
        view.pending_join = [ChannelId(24)].into();
        view.open_overlay(crate::overlay::ActiveOverlay::ChannelBrowser(
            ChannelBrowserState {
                confirm_leave: Some(ChannelId(23)),
                ..ChannelBrowserState::default()
            },
        ));
        view
    }

    /// The Settings dialog for the `settings` scene.
    pub fn demo_settings() -> Self {
        let mut app = demo_channels_app_state();
        if let Some(me) = app.accounts[0].users.get_mut(&ME) {
            me.avatar_url = Some("/user_avatars/2/me.png".to_owned());
        }
        let mut view = Self::demo_channels();
        view.shared.prefs.notifications_muted = true;
        view.open_settings();
        view.sync_from_app_state(&app);
        for url in view.shown_avatar_urls() {
            view.insert_media(url, demo_image(4), 0);
        }
        view
    }

    /// Settings open on the Appearance tab in light mode with a mesh background.
    pub fn demo_appearance() -> Self {
        let mut view = Self::demo_settings();
        view.shared.prefs.theme_mode = crate::ThemeMode::Light;
        view.shared.prefs.theme_preset = crate::ThemePreset::Default;
        view.shared.prefs.background = crate::BackgroundStyle::Mesh;
        view.shared.prefs.background_strength = crate::BackgroundStrength::Balanced;
        view.select_settings_section(crate::settings::SettingsSection::Appearance);
        view
    }

    /// The Unread view, for the `unread` scene.
    pub fn demo_unread() -> Self {
        Self::demo_dm_view(ActiveView::Unread)
    }

    fn demo_dm_view(view: ActiveView) -> Self {
        let mut app = demo_dm_inbox_app_state();
        app.accounts[0].set_active_view(Some(view));
        app.accounts[0].messages.reset(None);
        Self::demo_with_avatars(&app)
    }

    /// [`demo_rtl_app_state`], with its Arabic messages right to left in the English window.
    pub fn demo_rtl() -> Self {
        let mut view = Self::default();
        view.sync_from_app_state(&demo_rtl_app_state());
        view.with_demo_clock()
    }

    /// The login form for `chat.example.org` after "Check server" found four browser sign-in
    /// methods, with `zulip://` owned by another app and not yet allowed.
    pub fn demo_login_sso() -> Self {
        let mut view = Self::from_app_state(&AppState::default());
        view.login.open = true;
        view.login.realm_url = rune::TextEdit::new("chat.example.org");
        view.login.sso_methods = [
            ("google", "Google", "google"),
            ("github", "GitHub", "github"),
            ("azuread", "Microsoft", "azuread-oauth2"),
            ("saml:okta", "SAML SSO", "saml/okta"),
        ]
        .map(|(name, display_name, path)| SsoMethodItem {
            name: name.to_owned(),
            display_name: display_name.to_owned(),
            login_url: format!("https://chat.example.org/accounts/login/social/{path}"),
        })
        .to_vec();
        view.login.sso_checked_url = Some("https://chat.example.org".to_owned());
        view.shared.zulip_scheme.owned_by_other = true;
        view
    }

    /// Demo MCP state for comparing the three indicator, hover, and click variants.
    pub fn demo_mcp_scene(
        variant: McpBarVariant,
        connected: bool,
        hover: bool,
        click: bool,
    ) -> Self {
        let mut view = Self::demo_daily_driver();
        view.shared.mcp_variant = variant;
        view.shared.mcp_binary_path = "/usr/local/bin/piluz".to_owned();
        view.shared.mcp_clients = if connected {
            vec![
                McpClientStatus {
                    session_id: "demo-claude".to_owned(),
                    name: Some("Claude Code".to_owned()),
                    version: Some("2.1.4".to_owned()),
                    protocol_version: Some("2025-11-25".to_owned()),
                    connected_at_unix_ms: (DEMO_NOW_SECS - 14 * 60) * 1000,
                    last_tool: Some("save_draft".to_owned()),
                    last_tool_at_unix_ms: Some((DEMO_NOW_SECS - 2 * 60) * 1000),
                },
                McpClientStatus {
                    session_id: "demo-codex".to_owned(),
                    name: Some("Codex".to_owned()),
                    version: Some("0.19.0".to_owned()),
                    protocol_version: Some("2026-07-28".to_owned()),
                    connected_at_unix_ms: (DEMO_NOW_SECS - 4 * 60) * 1000,
                    last_tool: Some("find_conversations".to_owned()),
                    last_tool_at_unix_ms: Some((DEMO_NOW_SECS - 60) * 1000),
                },
            ]
        } else {
            Vec::new()
        };
        view.mcp_hover_open = hover && !click;
        if click {
            view.open_overlay(crate::overlay::ActiveOverlay::McpPanel(
                McpPanelState::default(),
            ));
        }
        view
    }
}
