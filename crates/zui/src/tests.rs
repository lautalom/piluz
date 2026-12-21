//! Crate-level tests: the demo projection, re-projection, redaction, and headless rendering.

use std::collections::BTreeSet;

use rune::{Env, Pixels, Runtime, TextEdit};
use zmodel::{
    AccountState, AppState, ChannelId, ConversationKey, MessageId, MessageView, ModelInput,
    TypingEntry, UiAction, UserId, UserSummary, VisibilityPolicy, WidgetView,
};
use zrender::{Block, Inline};

use crate::{
    DEMO_REALM, LoginFormState, LoginSubmission, PiluzViewState, ReactionPill, demo_app_state,
};

const EMAIL: &str = "owner@zune.test";
const API_KEY: &str = "abcdEFGH1234ijklMNOP5678qrstUVWX";

fn block_name(b: &Block) -> &'static str {
    match b {
        Block::Paragraph(_) => "Paragraph",
        Block::Heading { .. } => "Heading",
        Block::CodeBlock { .. } => "CodeBlock",
        Block::Quote(_) => "Quote",
        Block::List { .. } => "List",
        Block::Table { .. } => "Table",
        Block::Spoiler { .. } => "Spoiler",
        Block::Image { .. } => "Image",
        Block::Video { .. } => "Video",
        Block::Audio { .. } => "Audio",
        Block::LinkEmbed { .. } => "LinkEmbed",
        Block::MathDisplay { .. } => "MathDisplay",
        Block::Rule => "Rule",
    }
}

fn inline_name(i: &Inline) -> &'static str {
    match i {
        Inline::Text(_) => "Text",
        Inline::Bold(_) => "Bold",
        Inline::Italic(_) => "Italic",
        Inline::Strike(_) => "Strike",
        Inline::Code(_) => "Code",
        Inline::Link { .. } => "Link",
        Inline::Mention { .. } => "Mention",
        Inline::ChannelLink { .. } => "ChannelLink",
        Inline::TopicLink { .. } => "TopicLink",
        Inline::MessageLink { .. } => "MessageLink",
        Inline::UnicodeEmoji { .. } => "UnicodeEmoji",
        Inline::CustomEmoji { .. } => "CustomEmoji",
        Inline::InlineImage { .. } => "InlineImage",
        Inline::Timestamp { .. } => "Timestamp",
        Inline::MathInline { .. } => "MathInline",
        Inline::LineBreak => "LineBreak",
    }
}

fn walk_inlines(inlines: &[Inline], out: &mut BTreeSet<&'static str>) {
    for i in inlines {
        out.insert(inline_name(i));
        match i {
            Inline::Bold(c) | Inline::Italic(c) | Inline::Strike(c) => walk_inlines(c, out),
            Inline::Link { content, .. } => walk_inlines(content, out),
            _ => {}
        }
    }
}

fn walk_blocks(blocks: &[Block], out: &mut BTreeSet<&'static str>) {
    for b in blocks {
        out.insert(block_name(b));
        match b {
            Block::Paragraph(i) | Block::Heading { inlines: i, .. } => walk_inlines(i, out),
            Block::Quote(inner) => walk_blocks(inner, out),
            Block::List { items, .. } => items.iter().for_each(|i| walk_blocks(i, out)),
            Block::Table { headers, rows } => headers
                .iter()
                .chain(rows.iter().flatten())
                .for_each(|c| walk_inlines(c, out)),
            Block::Spoiler { header, content } => {
                walk_inlines(header, out);
                walk_blocks(content, out);
            }
            _ => {}
        }
    }
}

#[test]
fn demo_rich_exercises_every_block_inline_and_widget() {
    let view = PiluzViewState::demo_rich();
    assert!(!view.login.open);
    assert_eq!(view.organizations.len(), 1);
    assert_eq!(view.sidebar.organization_name, "Piluz Demo");

    let names: Vec<&str> = view
        .sidebar
        .channels
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    assert_eq!(names, ["general", "design"], "pinned Channel first");
    let general = &view.sidebar.channels[0];
    assert_eq!(general.color.as_deref(), Some("#76ce90"));
    assert!(general.expanded);
    let topics: Vec<&str> = general.topics.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(topics, ["M1 demo", "welcome", "lunch"]);
    assert!(general.topics[0].active);
    assert!(!general.topics[1].active);
    let design = &view.sidebar.channels[1];
    assert_eq!(design.topics[0].name, "mockups");
    assert_eq!(design.topics[0].unread, 1);

    let dms: Vec<(&str, usize)> = view
        .sidebar
        .direct_messages
        .iter()
        .map(|d| (d.label.as_str(), d.unread))
        .collect();
    assert_eq!(dms, [("Iago", 1), ("Ada Lovelace (you)", 0)]);

    assert_eq!(view.conversation.title, "#general › M1 demo");
    assert_eq!(view.conversation.messages.len(), 5);
    // Block and inline variant names share one set; they do not overlap.
    let mut seen = BTreeSet::new();
    for m in &view.conversation.messages {
        walk_blocks(&m.body.blocks, &mut seen);
    }
    let all_blocks = [
        "Paragraph",
        "Heading",
        "CodeBlock",
        "Quote",
        "List",
        "Table",
        "Spoiler",
        "Image",
        "Video",
        "Audio",
        "LinkEmbed",
        "MathDisplay",
        "Rule",
    ];
    for name in all_blocks {
        assert!(seen.contains(name), "demo lacks Block::{name}");
    }
    let all_inlines = [
        "Text",
        "Bold",
        "Italic",
        "Strike",
        "Code",
        "Link",
        "Mention",
        "ChannelLink",
        "TopicLink",
        "MessageLink",
        "UnicodeEmoji",
        "CustomEmoji",
        "InlineImage",
        "Timestamp",
        "MathInline",
        "LineBreak",
    ];
    for name in all_inlines {
        assert!(seen.contains(name), "demo lacks Inline::{name}");
    }

    let widgets: Vec<&WidgetView> = view
        .conversation
        .messages
        .iter()
        .filter_map(|m| m.widget.as_ref())
        .collect();
    assert!(matches!(
        widgets[..],
        [WidgetView::Poll(_), WidgetView::Todo(_)]
    ));
}

#[test]
fn referenced_media_urls_are_distinct_and_cover_every_image_kind() {
    let view = PiluzViewState::demo_rich();
    let urls = view.referenced_media_urls();
    let expected = [
        format!("{DEMO_REALM}user_avatars/2/emoji/images/zune.png"),
        format!("{DEMO_REALM}user_uploads/thumbnail/2/ab/screenshot.png/840x560.webp"),
        "https://zulip.com/static/images/logo/zulip-icon-128x128.png".to_owned(),
        format!("{DEMO_REALM}user_uploads/thumbnail/2/gh/diagram.png/840x560.webp"),
    ];
    assert_eq!(urls, expected);
}

#[test]
fn sync_preserves_ui_state_and_bumps_version_only_on_message_changes() {
    let mut app = demo_app_state();
    let mut view = PiluzViewState::from_app_state(&app);
    let v0 = view.messages_version;

    view.media
        .insert("https://x.test/a.png".to_owned(), Pixels::new());
    view.open_spoilers.insert((MessageId(103), 0));
    view.collapsed_channels.insert(ChannelId(9));
    view.login.open = true;
    view.login.email = TextEdit::new("typed@zune.test");
    view.pending_actions.push(UiAction::MarkConversationRead(
        ConversationKey::channel_topic(ChannelId(3), "M1 demo"),
    ));
    view.pending_login = Some(LoginSubmission {
        realm_url: DEMO_REALM.to_owned(),
        email: EMAIL.to_owned(),
        api_key: API_KEY.to_owned(),
    });
    view.pending_open_urls.push("https://zulip.com/".to_owned());

    // Same model: nothing changes, version included.
    view.sync_from_app_state(&app);
    assert_eq!(view.messages_version, v0);
    assert_eq!(view.media.len(), 1);
    assert!(view.open_spoilers.contains(&(MessageId(103), 0)));
    assert!(view.collapsed_channels.contains(&ChannelId(9)));
    assert!(
        !view.sidebar.channels[1].expanded,
        "collapsed set feeds rows"
    );
    assert!(view.login.open);
    assert_eq!(view.login.email.text, "typed@zune.test");
    assert_eq!(view.pending_actions.len(), 1);
    assert!(view.pending_login.is_some());
    assert_eq!(view.pending_open_urls.len(), 1);

    // An unread change touches the sidebar but not the messages.
    app.accounts[0]
        .unread
        .add_channel_message(MessageId(200), ChannelId(3), "welcome");
    view.sync_from_app_state(&app);
    assert_eq!(view.messages_version, v0);
    assert_eq!(view.sidebar.channels[0].topics[1].unread, 1);

    // A removed message bumps the version.
    app.accounts[0].messages.remove(MessageId(101));
    view.sync_from_app_state(&app);
    assert_eq!(view.messages_version, v0 + 1);
    assert_eq!(view.conversation.messages.len(), 4);

    // An edited message body bumps it too.
    if let Some(m) = app.accounts[0].messages.get_mut(MessageId(102)) {
        m.body = zrender::parse_zulip_html("<p>edited</p>", DEMO_REALM);
    }
    view.sync_from_app_state(&app);
    assert_eq!(view.messages_version, v0 + 2);

    // Switching Conversation bumps it even with no messages on either side.
    let dm = ConversationKey::direct_message([UserId(10), UserId(8)]);
    app.accounts[0].active_conversation = Some(dm.clone());
    app.accounts[0].messages.reset(Some(dm));
    view.sync_from_app_state(&app);
    assert_eq!(view.messages_version, v0 + 3);
    assert_eq!(view.conversation.title, "Iago");
    assert!(view.sidebar.direct_messages[0].active);

    // Signing out of everything keeps UI-local state.
    view.sync_from_app_state(&AppState::default());
    assert_eq!(view.messages_version, v0 + 4);
    assert!(view.organizations.is_empty());
    assert!(view.login.open);
    assert_eq!(view.media.len(), 1);
}

#[test]
fn debug_output_omits_secrets_and_message_bodies() {
    let sub = LoginSubmission {
        realm_url: DEMO_REALM.to_owned(),
        email: EMAIL.to_owned(),
        api_key: API_KEY.to_owned(),
    };
    let sub_dbg = format!("{sub:?}");
    assert!(sub_dbg.contains(DEMO_REALM));
    assert!(
        !sub_dbg.contains(EMAIL) && !sub_dbg.contains(API_KEY),
        "{sub_dbg}"
    );

    let mut form = LoginFormState {
        open: true,
        realm_url: TextEdit::new(DEMO_REALM),
        email: TextEdit::new(EMAIL),
        error: Some(format!("server rejected {EMAIL}")),
        ..LoginFormState::default()
    };
    form.api_key.replace_text(API_KEY);
    let form_dbg = format!("{form:?}");
    assert!(
        !form_dbg.contains(EMAIL) && !form_dbg.contains(API_KEY),
        "{form_dbg}"
    );

    let mut view = PiluzViewState::demo_rich();
    view.login = form;
    view.pending_login = Some(sub);
    let view_dbg = format!("{view:?}");
    for secret in [
        EMAIL,
        API_KEY,
        "butler",
        "Quoted text",
        "Release notes",
        "Lisbon",
    ] {
        assert!(!view_dbg.contains(secret), "{secret:?} leaked: {view_dbg}");
    }
    assert!(
        !view_dbg.contains("Iago"),
        "sender names stay out: {view_dbg}"
    );
}

#[test]
fn login_form_api_key_is_secure_by_default() {
    assert!(LoginFormState::default().api_key.is_secure());
}

fn runtime(state: PiluzViewState) -> Runtime<PiluzViewState> {
    let mut rt = Runtime::new(state, crate::view, (1100.0, 760.0), Env::new(true, 1.0));
    settle(&mut rt);
    rt
}

/// Runs frames until the virtual list has mounted its window around the viewport.
fn settle(rt: &mut Runtime<PiluzViewState>) {
    for _ in 0..12 {
        rt.settle_all();
        rt.frame(1.0 / 60.0);
    }
}

fn frames(rt: &mut Runtime<PiluzViewState>, n: usize) {
    for _ in 0..n {
        rt.frame(1.0 / 60.0);
    }
}

/// Wheels the message list until the element `key` sits inside the viewport. `Runtime::click`
/// settles animations first, which re-sticks the list to its bottom, so clicks after a scroll
/// go through [`tap`].
fn scroll_into_view(rt: &mut Runtime<PiluzViewState>, key: &str) -> bool {
    let Some((x, y)) = rt.find("messages") else {
        return false;
    };
    rt.pointer_move(x, y);
    frames(rt, 1);
    for _ in 0..60 {
        match rt.find(key) {
            Some((_, ky)) if (60.0..=600.0).contains(&ky) => return true,
            Some((_, ky)) if ky > 600.0 => rt.wheel(x, y, -60.0),
            _ => rt.wheel(x, y, 120.0),
        }
        frames(rt, 2);
    }
    false
}

/// A primary click at the centre of `key`, without settling animations first.
fn tap(rt: &mut Runtime<PiluzViewState>, key: &str) {
    let Some((x, y)) = rt.find(key) else {
        panic!("no live element {key:?}");
    };
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    frames(rt, 1);
}

#[test]
fn view_renders_demo_headlessly_and_routes_clicks() {
    let mut rt = runtime(PiluzViewState::demo_rich());
    assert!(
        rt.find("message-rows").is_some(),
        "virtual message list mounted"
    );
    assert!(rt.find("m105").is_some(), "opens at the newest message");
    assert!(scroll_into_view(&mut rt, "older/button"));
    tap(&mut rt, "older/button");
    assert_eq!(
        rt.state.pending_actions.pop(),
        Some(UiAction::LoadOlderMessages {
            conversation: ConversationKey::channel_topic(ChannelId(3), "M1 demo"),
            before_id: MessageId(101),
        })
    );

    rt.click("channel-9/topic-0");
    assert_eq!(
        rt.state.pending_actions.pop(),
        Some(UiAction::OpenConversation(ConversationKey::channel_topic(
            ChannelId(9),
            "mockups"
        )))
    );

    rt.click("dm-0");
    assert_eq!(
        rt.state.pending_actions.pop(),
        Some(UiAction::OpenConversation(ConversationKey::direct_message(
            [UserId(8), UserId(10)]
        )))
    );

    assert!(rt.find("channel-9/topic-0").is_some());
    rt.click("channel-9/header");
    assert!(rt.state.collapsed_channels.contains(&ChannelId(9)));
    assert!(
        rt.find("channel-9/topic-0").is_none(),
        "collapse hides Topics at once"
    );
    rt.click("channel-9/header");
    assert!(!rt.state.collapsed_channels.contains(&ChannelId(9)));
    assert!(
        rt.find("channel-9/topic-0").is_some(),
        "expand shows Topics again"
    );

    rt.click("org-demo");
    assert!(matches!(
        rt.state.pending_actions.pop(),
        Some(UiAction::SelectAccount(_))
    ));

    rt.click("add-org");
    assert!(rt.state.login.open);
    assert!(rt.find("login-card").is_some());
    rt.click("cancel");
    assert!(!rt.state.login.open);
}

#[test]
fn login_form_queues_a_trimmed_submission() {
    let mut state = PiluzViewState::from_app_state(&AppState::default());
    state.open_login_if_empty();
    let mut rt = runtime(state);
    assert!(rt.find("login-card").is_some());
    assert!(
        rt.find("cancel").is_none(),
        "no Cancel without an Organization"
    );

    rt.click("sign-in");
    assert!(rt.state.login.error.is_some());
    assert!(rt.state.pending_login.is_none());

    rt.state.login.realm_url = TextEdit::new(" https://chat.zune.test ");
    rt.state.login.email = TextEdit::new(EMAIL);
    rt.state.login.api_key.replace_text(format!("{API_KEY}\n"));
    rt.frame(0.0);
    rt.click("sign-in");
    assert!(rt.state.login.submitting);
    assert!(rt.state.login.error.is_none());
    assert_eq!(
        rt.state.pending_login,
        Some(LoginSubmission {
            realm_url: "https://chat.zune.test".to_owned(),
            email: EMAIL.to_owned(),
            api_key: API_KEY.to_owned(),
        })
    );
}

#[test]
fn spoiler_toggles_and_media_renders_when_decoded() {
    let mut state = PiluzViewState::demo_rich();
    let png = |w: u32, h: u32| Pixels::from_rgba(w, h, vec![200; (w * h * 4) as usize]);
    for url in state.referenced_media_urls() {
        state.media.insert(url, png(4, 3));
    }
    let mut rt = runtime(state);
    // The list opens at the bottom; the spoiler lives in message 103, above the fold.
    let header = "m103/body/b0/header";
    assert!(scroll_into_view(&mut rt, header));
    tap(&mut rt, header);
    assert!(rt.state.open_spoilers.contains(&(MessageId(103), 0)));
    assert!(
        rt.find("m103/body/b0/content").is_some(),
        "open spoiler shows content"
    );
    assert!(scroll_into_view(&mut rt, header));
    tap(&mut rt, header);
    assert!(rt.state.open_spoilers.is_empty());
    assert!(rt.find("m103/body/b0/content").is_none());
}

#[test]
fn insert_media_replaces_a_mounted_image_placeholder() {
    let state = PiluzViewState::demo_rich();
    assert!(state.media.is_empty());
    let image_url = format!("{DEMO_REALM}user_uploads/thumbnail/2/ab/screenshot.png/840x560.webp");
    let mut rt = runtime(state);
    let caption = "m103/body/b1/caption";
    assert!(
        rt.find(caption).is_some(),
        "placeholder caption shown before decode"
    );

    let version = rt.state.messages_version;
    // `app` delivers decoded images from outside a handler, as `Runtime::update` does.
    let pixels = Pixels::from_rgba(4, 3, vec![200; 48]);
    let url = image_url.clone();
    rt.update(move |s, _tx| s.insert_media(url, pixels));
    assert_eq!(rt.state.messages_version, version + 1);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.media.contains_key(&image_url));
    assert!(
        rt.find(caption).is_none(),
        "decoded image replaces the placeholder"
    );
    assert!(
        rt.find("m103/body/b1").is_some(),
        "image element still mounted"
    );
}

#[test]
fn connected_organization_without_rows_shows_empty_labels() {
    let mut app = demo_app_state();
    app.accounts[0].channels.clear();
    app.accounts[0].dm_conversations.clear();
    let rt = runtime(PiluzViewState::from_app_state(&app));
    assert!(rt.find("channels-empty").is_some());
    assert!(rt.find("dms-empty").is_some());
    assert!(rt.find("channel-skeleton-0").is_none());
    assert!(rt.find("dm-skeleton-0").is_none());

    let rt = runtime(PiluzViewState::from_app_state(&AppState::default()));
    assert!(
        rt.find("channel-skeleton-0").is_some(),
        "no Organization: skeleton bars"
    );
    assert!(rt.find("dms-empty").is_none());
}

// Live updates. `zui` has no `zapi` dependency, so these tests cannot build `ZulipEvent`s for
// `zmodel::reduce`. Each helper below makes the change the reducer makes for that event, through
// public `zmodel` APIs, and re-projects. Typing expiry goes through `reduce(ModelInput::Tick)`.

const ME: UserId = UserId(10);
const IAGO: UserId = UserId(8);
const CORDELIA: UserId = UserId(9);
const GENERAL: ChannelId = ChannelId(3);
const DESIGN: ChannelId = ChannelId(9);

/// A runtime on a model the test changes, re-projected after every change.
struct Live {
    app: AppState,
    rt: Runtime<PiluzViewState>,
}

impl Live {
    fn new(app: AppState) -> Self {
        let rt = runtime(PiluzViewState::from_app_state(&app));
        Self { app, rt }
    }

    fn acct(&mut self) -> &mut AccountState {
        &mut self.app.accounts[0]
    }

    /// Re-projects the model, as `app` does after each reduced input, and renders.
    fn sync(&mut self) {
        let app = self.app.clone();
        self.rt.update(move |s, _tx| s.sync_from_app_state(&app));
        settle(&mut self.rt);
    }

    fn change(&mut self, f: impl FnOnce(&mut AccountState)) {
        f(self.acct());
        self.sync();
    }

    fn message(&mut self, id: u64, f: impl FnOnce(&mut MessageView)) {
        self.change(|acct| {
            let Some(m) = acct.messages.get_mut(MessageId(id)) else {
                panic!("message {id} not in the window");
            };
            f(m);
        });
    }

    /// The text of the live element whose path ends with `suffix`.
    fn text(&self, suffix: &str) -> Option<String> {
        self.rt
            .elements()
            .into_iter()
            .find(|e| !e.exiting && e.path.ends_with(suffix))
            .and_then(|e| e.text)
    }

    /// Every text drawn under the live element `prefix`, joined.
    fn texts_under(&self, prefix: &str) -> String {
        let needle = format!("{prefix}/");
        self.rt
            .elements()
            .into_iter()
            .filter(|e| !e.exiting && e.path.contains(&needle))
            .filter_map(|e| e.text)
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Name, count, and highlight of the projected pill `i` under `message`.
    fn reaction(&self, message: u64, i: usize) -> Option<(&str, usize, bool)> {
        self.rt
            .state
            .conversation
            .messages
            .iter()
            .find(|m| m.id == MessageId(message))
            .and_then(|m| m.reactions.get(i))
            .map(|r: &ReactionPill| (r.emoji_name.as_str(), r.count, r.reacted_by_me))
    }
}

fn open_topic() -> ConversationKey {
    ConversationKey::channel_topic(GENERAL, "M1 demo")
}

fn live_message(id: u64, sender: (UserId, &str), html: &str) -> MessageView {
    MessageView {
        id: MessageId(id),
        sender_id: sender.0,
        sender_name: sender.1.to_owned(),
        timestamp: 1_797_765_000,
        conversation: open_topic(),
        body: zrender::parse_zulip_html(html, DEMO_REALM),
        flags: Vec::new(),
        widget: None,
        last_edit_timestamp: None,
        reactions: Vec::new(),
        submessages: Vec::new(),
    }
}

/// What the reducer does for a `message` event: the sender stops typing, the message is
/// unread unless flagged read, and it joins the open window.
fn arrive(acct: &mut AccountState, view: MessageView) {
    let conv = view.conversation.clone();
    if let Some(entries) = acct.typing.get_mut(&conv) {
        entries.retain(|e| e.user_id != view.sender_id);
        if entries.is_empty() {
            acct.typing.remove(&conv);
        }
    }
    if !view.has_flag("read") {
        acct.unread.add_message(view.id, &conv);
    }
    acct.note_conversation(&conv, view.id);
    acct.messages.upsert(view);
}

/// What the reducer does for a `typing` event with `op: "start"`.
fn start_typing(acct: &mut AccountState, now_ms: u64, user: UserId) {
    let entry = TypingEntry {
        user_id: user,
        expires_at_ms: now_ms + acct.typing_expiry_ms,
    };
    let entries = acct.typing.entry(open_topic()).or_default();
    match entries.binary_search_by_key(&user, |e| e.user_id) {
        Ok(i) => entries[i] = entry,
        Err(i) => entries.insert(i, entry),
    }
}

/// What the reducer does for a `typing` event with `op: "stop"`.
fn stop_typing(acct: &mut AccountState, user: UserId) {
    let conv = open_topic();
    if let Some(entries) = acct.typing.get_mut(&conv) {
        entries.retain(|e| e.user_id != user);
        if entries.is_empty() {
            acct.typing.remove(&conv);
        }
    }
}

#[test]
fn live_message_arrival_extends_the_message_list() {
    let mut live = Live::new(demo_app_state());
    assert!(live.rt.find("m106").is_none());
    let version = live.rt.state.messages_version;

    live.change(|acct| {
        arrive(
            acct,
            live_message(
                106,
                (CORDELIA, "Cordelia Lear"),
                "<p>Fresh off the queue</p>",
            ),
        );
    });

    assert_eq!(live.rt.state.messages_version, version + 1);
    assert_eq!(live.rt.state.conversation.messages.len(), 6);
    assert_eq!(live.rt.state.conversation.messages[5].id, MessageId(106));
    assert!(
        live.rt.find("m106").is_some(),
        "the list sticks to the new bottom row"
    );
    assert!(
        live.texts_under("m106/body")
            .contains("Fresh off the queue")
    );
    assert!(live.rt.find("m105").is_some(), "older rows keep their keys");
}

#[test]
fn content_edits_rerender_and_mark_only_user_edits() {
    let mut app = demo_app_state();
    arrive(
        &mut app.accounts[0],
        live_message(106, (IAGO, "Iago"), "<p>first draft</p>"),
    );
    let mut live = Live::new(app);
    assert!(live.texts_under("m106/body").contains("first draft"));
    assert!(live.rt.find("m106/meta/edited").is_none());

    // `rendering_only: true`: the server re-rendered the body; the edit timestamp stays unset.
    live.message(106, |m| {
        m.body = zrender::parse_zulip_html("<p>first draft, re-rendered</p>", DEMO_REALM);
    });
    assert!(
        live.texts_under("m106/body")
            .contains("first draft, re-rendered")
    );
    assert!(
        live.rt.find("m106/meta/edited").is_none(),
        "a re-render is not an edit"
    );

    // A user edit sets `last_edit_timestamp`.
    live.message(106, |m| {
        m.body = zrender::parse_zulip_html("<p>second draft</p>", DEMO_REALM);
        m.last_edit_timestamp = Some(1_797_765_060);
    });
    let body = live.texts_under("m106/body");
    assert!(
        body.contains("second draft") && !body.contains("first draft"),
        "{body}"
    );
    assert!(live.rt.find("m106/meta/edited").is_some());
    assert_eq!(live.text("m106/meta/edited").as_deref(), Some("(edited)"));
    assert!(
        !format!("{:?}", live.rt.state.conversation.messages[5]).contains("second draft"),
        "MessageRow Debug stays redacted"
    );
}

#[test]
fn deleted_message_leaves_the_view() {
    let mut live = Live::new(demo_app_state());
    assert!(live.rt.find("m105").is_some());

    live.change(|acct| {
        acct.unread.mark_read(&[MessageId(105)]);
        acct.messages.remove(MessageId(105));
    });

    assert!(live.rt.find("m105").is_none(), "deleted row unmounted");
    assert!(live.rt.find("m104").is_some(), "neighbour still shown");
    assert_eq!(live.rt.state.conversation.messages.len(), 4);
    assert_eq!(
        live.rt.state.conversation.messages.last().map(|m| m.id),
        Some(MessageId(104))
    );
}

#[test]
fn reactions_count_highlight_and_disappear() {
    let mut live = Live::new(demo_app_state());
    assert!(
        live.rt.find("m105/reactions").is_none(),
        "no reactions row by default"
    );

    live.message(105, |m| {
        m.add_reaction("unicode_emoji", "1f44d", "thumbs_up", IAGO)
    });
    assert!(live.rt.find("m105/reactions/rx-0").is_some());
    assert_eq!(live.reaction(105, 0), Some(("thumbs_up", 1, false)));
    assert_eq!(
        live.text("m105/reactions/rx-0/emoji").as_deref(),
        Some("👍")
    );
    assert_eq!(live.text("m105/reactions/rx-0/count").as_deref(), Some("1"));
    assert_eq!(
        live.rt
            .find_all_by_role("button", "thumbs_up reaction, 1")
            .len(),
        1
    );

    // The current user's reaction raises the count and highlights the pill.
    live.message(105, |m| {
        m.add_reaction("unicode_emoji", "1f44d", "thumbs_up", ME)
    });
    assert_eq!(live.reaction(105, 0), Some(("thumbs_up", 2, true)));
    assert_eq!(live.text("m105/reactions/rx-0/count").as_deref(), Some("2"));
    assert_eq!(
        live.rt
            .find_all_by_role("button", "thumbs_up reaction, 2, you reacted")
            .len(),
        1
    );

    // A custom emoji falls back to its name. `realm_emoji` sorts before `unicode_emoji`.
    live.message(105, |m| {
        m.add_reaction("realm_emoji", "2", "shipit", CORDELIA)
    });
    assert_eq!(
        live.text("m105/reactions/rx-0/emoji").as_deref(),
        Some(":shipit:")
    );
    assert_eq!(
        live.text("m105/reactions/rx-1/emoji").as_deref(),
        Some("👍")
    );

    // Removing reactions lowers the count, then drops the pill at zero.
    live.message(105, |m| m.remove_reaction("unicode_emoji", "1f44d", ME));
    assert_eq!(live.reaction(105, 1), Some(("thumbs_up", 1, false)));
    live.message(105, |m| m.remove_reaction("unicode_emoji", "1f44d", IAGO));
    assert_eq!(live.reaction(105, 0).map(|(name, ..)| name), Some("shipit"));
    assert!(live.reaction(105, 1).is_none(), "thumbs_up gone at zero");
    assert!(live.rt.find("m105/reactions/rx-1").is_none());
    live.message(105, |m| m.remove_reaction("realm_emoji", "2", CORDELIA));
    assert!(live.reaction(105, 0).is_none());
    assert!(live.rt.find("m105/reactions/rx-0").is_none());
    assert!(live.rt.find("m105/reactions").is_none());
}

#[test]
fn typing_indicator_follows_start_stop_expiry_and_messages() {
    let mut live = Live::new(demo_app_state());
    assert!(live.rt.find("typing-indicator").is_none());
    assert_eq!(live.rt.state.conversation.typing_label, None);
    let version = live.rt.state.messages_version;

    live.change(|acct| start_typing(acct, 0, IAGO));
    assert_eq!(
        live.text("typing-indicator/label").as_deref(),
        Some("Iago is typing…")
    );
    assert_eq!(
        live.rt.state.messages_version, version,
        "typing leaves the list alone"
    );

    live.change(|acct| stop_typing(acct, IAGO));
    assert!(live.rt.find("typing-indicator").is_none(), "stop clears it");

    // Expiry: a Tick past `expires_at_ms` prunes the entry.
    live.change(|acct| start_typing(acct, 1_000, IAGO));
    assert!(live.rt.find("typing-indicator").is_some());
    let expiry = 1_000 + live.app.accounts[0].typing_expiry_ms;
    zmodel::reduce(&mut live.app, ModelInput::Tick { now_ms: expiry - 1 });
    live.sync();
    assert!(
        live.rt.find("typing-indicator").is_some(),
        "still within expiry"
    );
    zmodel::reduce(&mut live.app, ModelInput::Tick { now_ms: expiry });
    live.sync();
    assert!(live.rt.find("typing-indicator").is_none(), "expired");

    // A message from the typer clears them; others keep typing.
    let now = live.app.now_ms;
    live.change(|acct| {
        start_typing(acct, now, IAGO);
        start_typing(acct, now, CORDELIA);
    });
    assert_eq!(
        live.text("typing-indicator/label").as_deref(),
        Some("Iago and Cordelia Lear are typing…")
    );
    live.change(|acct| arrive(acct, live_message(106, (IAGO, "Iago"), "<p>done</p>")));
    assert_eq!(
        live.text("typing-indicator/label").as_deref(),
        Some("Cordelia Lear is typing…")
    );
}

#[test]
fn typing_label_names_two_and_counts_the_rest() {
    let mut app = demo_app_state();
    let acct = &mut app.accounts[0];
    for (id, name) in [(11, "Hamlet"), (12, "Othello"), (13, "Prospero")] {
        acct.users.insert(
            UserId(id),
            UserSummary {
                id: UserId(id),
                full_name: name.to_owned(),
                is_bot: false,
            },
        );
    }
    let label = |app: &AppState| {
        PiluzViewState::from_app_state(app)
            .conversation
            .typing_label
    };
    start_typing(&mut app.accounts[0], 0, IAGO);
    start_typing(&mut app.accounts[0], 0, CORDELIA);
    start_typing(&mut app.accounts[0], 0, UserId(11));
    assert_eq!(
        label(&app).as_deref(),
        Some("Iago, Cordelia Lear, and 1 other are typing…")
    );
    start_typing(&mut app.accounts[0], 0, UserId(12));
    start_typing(&mut app.accounts[0], 0, UserId(13));
    assert_eq!(
        label(&app).as_deref(),
        Some("Iago, Cordelia Lear, and 3 others are typing…")
    );
}

fn topic_badge(live: &Live, channel: usize, topic: usize) -> Option<String> {
    let key = format!("channel-{channel}/topic-{topic}/unread/count");
    live.text(&key)
}

fn channel_badge(live: &Live, channel: usize) -> Option<String> {
    live.text(&format!("channel-{channel}/header/unread/count"))
}

#[test]
fn live_topic_mutes_and_read_flags_update_sidebar_counts() {
    let mut app = demo_app_state();
    app.accounts[0]
        .unread
        .add_channel_message(MessageId(91), DESIGN, "mockups");
    let mut live = Live::new(app);
    // design › mockups holds messages 120 and 91.
    assert_eq!(channel_badge(&live, 9).as_deref(), Some("2"));
    assert_eq!(topic_badge(&live, 9, 0).as_deref(), Some("2"));
    assert_eq!(live.rt.state.status.total_unread, 3);

    // `user_topic` with visibility_policy 1 (muted).
    live.change(|acct| {
        acct.unread
            .set_topic_policy(DESIGN, "mockups", VisibilityPolicy::Muted);
    });
    let mockups = &live.rt.state.sidebar.channels[1].topics[0];
    assert!(mockups.muted);
    assert_eq!(live.rt.state.sidebar.channels[1].unread, 0);
    assert!(
        channel_badge(&live, 9).is_none(),
        "muted Topic leaves the Channel count"
    );
    assert!(
        topic_badge(&live, 9, 0).is_none(),
        "muted Topic hides its badge"
    );

    // visibility_policy 0 (none) unmutes it.
    live.change(|acct| {
        acct.unread
            .set_topic_policy(DESIGN, "mockups", VisibilityPolicy::None);
    });
    assert!(!live.rt.state.sidebar.channels[1].topics[0].muted);
    assert_eq!(channel_badge(&live, 9).as_deref(), Some("2"));

    // `update_message_flags` add `read`.
    live.change(|acct| acct.unread.mark_read(&[MessageId(120)]));
    assert_eq!(topic_badge(&live, 9, 0).as_deref(), Some("1"));
    assert_eq!(channel_badge(&live, 9).as_deref(), Some("1"));
    let dm = ConversationKey::direct_message([ME, IAGO]);
    live.change(|acct| acct.unread.mark_read(&[MessageId(130)]));
    assert!(live.text("dm-0/unread/count").is_none());
    assert_eq!(live.rt.state.status.total_unread, 1);

    // `update_message_flags` remove `read` restores both.
    live.change(|acct| {
        acct.unread.add_message(
            MessageId(120),
            &ConversationKey::channel_topic(DESIGN, "mockups"),
        );
        acct.unread.add_message(MessageId(130), &dm);
    });
    assert_eq!(topic_badge(&live, 9, 0).as_deref(), Some("2"));
    assert_eq!(live.text("dm-0/unread/count").as_deref(), Some("1"));
    assert_eq!(live.rt.state.status.total_unread, 3);
}

#[test]
fn login_debug_redacts_realm_urls_that_can_hold_credentials() {
    let leaky = [
        "https://owner%40zune.test:hunter2@chat.zune.test/",
        "https://chat.zune.test/?api_key=abcdEFGH1234",
        "https://chat.zune.test/#token=abcdEFGH1234",
    ];
    for url in leaky {
        let sub = LoginSubmission {
            realm_url: url.to_owned(),
            email: EMAIL.to_owned(),
            api_key: API_KEY.to_owned(),
        };
        let form = LoginFormState {
            realm_url: TextEdit::new(url),
            ..LoginFormState::default()
        };
        for dbg in [format!("{sub:?}"), format!("{form:?}")] {
            assert!(
                !dbg.contains("hunter2") && !dbg.contains("abcdEFGH1234"),
                "{dbg}"
            );
            assert!(!dbg.contains("chat.zune.test"), "{dbg}");
            assert!(dbg.contains("[REDACTED]"), "{dbg}");
        }
    }
    let plain = LoginFormState {
        realm_url: TextEdit::new(DEMO_REALM),
        ..LoginFormState::default()
    };
    assert!(
        format!("{plain:?}").contains(DEMO_REALM),
        "a plain URL still prints"
    );
}

#[test]
fn login_submission_hands_over_credentials() {
    let sub = LoginSubmission {
        realm_url: DEMO_REALM.to_owned(),
        email: EMAIL.to_owned(),
        api_key: API_KEY.to_owned(),
    };
    assert_eq!(
        sub.into_credentials(),
        (EMAIL.to_owned(), API_KEY.to_owned())
    );
}

#[test]
fn demo_live_shows_edits_reactions_typing_and_unreads() {
    let view = PiluzViewState::demo_live();
    let Some(newest) = view.conversation.messages.last() else {
        panic!("demo_live has no messages");
    };
    assert_eq!(newest.id, MessageId(106));
    assert!(newest.last_edit_timestamp.is_some());
    let pills: Vec<(&str, usize, bool)> = newest
        .reactions
        .iter()
        .map(|r| (r.emoji_name.as_str(), r.count, r.reacted_by_me))
        .collect();
    assert_eq!(
        pills,
        [
            ("shipit", 1, true),
            ("tada", 1, false),
            ("thumbs_up", 3, true)
        ],
        "model order: reaction type, then emoji code"
    );
    assert_eq!(
        view.conversation.typing_label.as_deref(),
        Some("Iago is typing…")
    );
    assert_eq!(view.sidebar.channels[0].topics[1].name, "welcome");
    assert_eq!(view.sidebar.channels[0].topics[1].unread, 2);
    assert_eq!(view.sidebar.direct_messages[0].unread, 2);

    let rt = runtime(view);
    assert!(rt.find("m106/meta/edited").is_some());
    assert!(rt.find("m106/reactions/rx-2").is_some());
    assert!(rt.find("m105/reactions/rx-0").is_some());
    assert!(rt.find("typing-indicator").is_some());
    // The audit also flags M1 rows (sidebar badges, spoilers, todo tasks); check only the
    // elements this milestone adds.
    let new_issues: Vec<_> = rt
        .a11y_audit()
        .into_iter()
        .filter(|i| {
            i.key.as_deref().is_some_and(|k| {
                k.starts_with("rx-") || ["reactions", "edited", "typing-indicator"].contains(&k)
            })
        })
        .collect();
    assert!(new_issues.is_empty(), "{new_issues:?}");
}

/// M3: the composer, autocomplete, the emoji picker, attachments, and message actions.
mod write {
    use std::path::PathBuf;

    use rune::{Key, KeyEvent, Mods, Runtime};
    use zmodel::{
        AccountId, AppState, ChannelId, ConnectionState, ConversationKey, DraftKey, DraftText,
        MessageId, ModelInput, SendFinished, SendState, UiAction, UploadState, reduce,
    };

    use super::{GENERAL, Live, frames, runtime};
    use crate::{
        ComposerMode, DEMO_WRITE_DRAFT, EmojiPickerTarget, PendingUpload, PiluzViewState,
        demo_app_state, demo_live_app_state, demo_write_app_state,
    };

    const SECRET_DRAFT: &str = "secret draft about the merger";
    const SECRET_TOPIC: &str = "secret topic name";
    const SECRET_EDIT: &str = "secret edit text";
    const SECRET_SEARCH: &str = "secretsearch";
    const SECRET_PATH: &str = "/home/someone/private/plans.pdf";

    fn open() -> ConversationKey {
        ConversationKey::channel_topic(GENERAL, "M1 demo")
    }

    fn open_key() -> DraftKey {
        DraftKey::Conversation(open())
    }

    fn account() -> AccountId {
        AccountId("demo".to_owned())
    }

    fn press(rt: &mut Runtime<PiluzViewState>, key: Key) {
        rt.key(KeyEvent::from(key));
        frames(rt, 1);
    }

    fn press_shift(rt: &mut Runtime<PiluzViewState>, key: Key) {
        rt.key(KeyEvent {
            key,
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
        });
        frames(rt, 1);
    }

    fn type_text(rt: &mut Runtime<PiluzViewState>, s: &str) {
        for c in s.chars() {
            rt.key(KeyEvent::from(Key::Text(c.to_string())));
            frames(rt, 1);
        }
    }

    fn body(rt: &Runtime<PiluzViewState>) -> &str {
        &rt.state.composer.body.text
    }

    fn take_actions(rt: &mut Runtime<PiluzViewState>) -> Vec<UiAction> {
        std::mem::take(&mut rt.state.pending_actions)
    }

    fn sends(actions: &[UiAction]) -> usize {
        actions
            .iter()
            .filter(|a| matches!(a, UiAction::SendDraft(_)))
            .count()
    }

    impl Live {
        /// Reduces the queued intents, as `app` does each turn, and re-projects.
        fn apply_actions(&mut self) -> Vec<UiAction> {
            let actions = take_actions(&mut self.rt);
            for a in &actions {
                reduce(&mut self.app, ModelInput::Ui(a.clone()));
            }
            self.sync();
            actions
        }

        fn input(&mut self, input: ModelInput) {
            reduce(&mut self.app, input);
            self.sync();
        }
    }

    #[test]
    fn typing_emits_edit_draft_and_leaves_messages_version_alone() {
        let mut live = Live::new(demo_app_state());
        let v0 = live.rt.state.messages_version;
        live.rt.click("composer/body");
        type_text(&mut live.rt, "hi");
        assert_eq!(
            live.rt.state.pending_actions.last(),
            Some(&UiAction::EditDraft {
                key: open_key(),
                text: DraftText("hi".to_owned()),
            })
        );
        assert_eq!(live.rt.state.messages_version, v0);

        // The model takes the Draft; re-projection keeps the text and the version.
        let actions = live.apply_actions();
        assert_eq!(actions.len(), 2, "one EditDraft per keystroke");
        assert_eq!(
            live.app.accounts[0].drafts.get(&open_key()),
            Some(&DraftText("hi".to_owned()))
        );
        assert_eq!(body(&live.rt), "hi");
        assert_eq!(live.rt.state.messages_version, v0);
        live.rt.state.collect_composer_edits();
        assert!(live.rt.state.pending_actions.is_empty(), "nothing re-sent");
    }

    #[test]
    fn shift_return_inserts_a_newline_and_return_sends() {
        let mut rt = runtime(PiluzViewState::demo_rich());
        rt.click("composer/body");
        type_text(&mut rt, "a");
        press_shift(&mut rt, Key::Enter);
        type_text(&mut rt, "b");
        assert_eq!(body(&rt), "a\nb");
        assert_eq!(sends(&take_actions(&mut rt)), 0);
        press(&mut rt, Key::Enter);
        let actions = take_actions(&mut rt);
        assert_eq!(actions.last(), Some(&UiAction::SendDraft(open_key())));
        assert_eq!(body(&rt), "a\nb", "the model clears it, not the view");

        // The Send button does the same; a blank Draft sends nothing.
        rt.click("composer/controls/send");
        assert_eq!(sends(&take_actions(&mut rt)), 1);
        rt.state.composer.body.replace_text("   ");
        rt.click("composer/controls/send");
        assert_eq!(sends(&take_actions(&mut rt)), 0);
    }

    #[test]
    fn draft_revision_clears_after_send_and_appends_uploads() {
        let mut live = Live::new(demo_app_state());
        live.rt.click("composer/body");
        type_text(&mut live.rt, "hello");
        press(&mut live.rt, Key::Enter);
        live.apply_actions();
        assert_eq!(live.app.accounts[0].send_state, SendState::Sending);
        assert_eq!(live.text("send-status/text").as_deref(), Some("Sending..."));
        assert!(live.rt.find("composer/controls/send").is_some());

        let v0 = live.rt.state.messages_version;
        live.input(ModelInput::SendFinished(SendFinished {
            account: account(),
            key: open_key(),
            result: Ok(MessageId(500)),
        }));
        assert_eq!(body(&live.rt), "", "a finished send clears the composer");
        assert!(live.rt.find("send-status").is_none());
        assert_eq!(live.rt.state.messages_version, v0);
        live.rt.state.collect_composer_edits();
        assert!(
            live.rt.state.pending_actions.is_empty(),
            "the cleared text is not sent back as an edit"
        );

        type_text(&mut live.rt, "see");
        live.apply_actions();
        live.input(ModelInput::UploadStarted {
            account: account(),
            key: open_key(),
        });
        assert_eq!(
            live.text("upload-status/text").as_deref(),
            Some("Uploading...")
        );
        live.input(ModelInput::FileUploaded {
            account: account(),
            key: open_key(),
            filename: "plan.png".to_owned(),
            result: Ok("/user_uploads/2/ab/plan.png".to_owned()),
        });
        assert_eq!(
            body(&live.rt),
            "see [plan.png](/user_uploads/2/ab/plan.png)"
        );
        assert!(live.rt.find("upload-status").is_none());
        live.rt.state.collect_composer_edits();
        assert!(live.rt.state.pending_actions.is_empty());

        live.input(ModelInput::FileUploaded {
            account: account(),
            key: open_key(),
            filename: "big.bin".to_owned(),
            result: Err("File is larger than 25 MiB.".to_owned()),
        });
        assert_eq!(
            live.text("upload-error/text").as_deref(),
            Some("File is larger than 25 MiB.")
        );
    }

    #[test]
    fn autocomplete_opens_moves_accepts_and_dismisses() {
        let mut rt = runtime(PiluzViewState::demo_rich());
        rt.click("composer/body");
        type_text(&mut rt, "@");
        assert!(rt.find("composer/autocomplete").is_some(), "popup opens");
        let labels: Vec<String> = rt
            .state
            .composer
            .autocomplete
            .iter()
            .flat_map(|a| a.items.iter().map(|i| i.label.clone()))
            .collect();
        assert_eq!(labels[..3], ["Ada Lovelace", "Cordelia Lear", "Iago"]);

        press(&mut rt, Key::Down);
        assert_eq!(
            rt.state.composer.autocomplete.as_ref().map(|a| a.selected),
            Some(1)
        );
        press(&mut rt, Key::Up);
        press(&mut rt, Key::Up);
        let last = labels.len() - 1;
        assert_eq!(
            rt.state.composer.autocomplete.as_ref().map(|a| a.selected),
            Some(last),
            "Up wraps to the end"
        );
        press(&mut rt, Key::Down);
        press(&mut rt, Key::Down);
        press(&mut rt, Key::Tab);
        assert_eq!(body(&rt), "@**Cordelia Lear** ");
        assert!(rt.find("composer/autocomplete").is_none());

        type_text(&mut rt, "#des");
        assert!(rt.find("composer/autocomplete/ac-0").is_some());
        press(&mut rt, Key::Enter);
        assert_eq!(body(&rt), "@**Cordelia Lear** #**design** ");
        type_text(&mut rt, ":tad");
        press(&mut rt, Key::Enter);
        assert_eq!(body(&rt), "@**Cordelia Lear** #**design** :tada: ");
        assert_eq!(rt.state.composer.body.focus, body(&rt).len());
        let actions = take_actions(&mut rt);
        assert_eq!(sends(&actions), 0, "Enter in the popup never sends");
        assert_eq!(
            actions.last(),
            Some(&UiAction::EditDraft {
                key: open_key(),
                text: DraftText("@**Cordelia Lear** #**design** :tada: ".to_owned()),
            })
        );

        type_text(&mut rt, "@ia");
        assert!(rt.find("composer/autocomplete").is_some());
        press(&mut rt, Key::Escape);
        assert!(rt.find("composer/autocomplete").is_none(), "Escape closes");
        assert!(rt.state.composer.body.text.ends_with("@ia"));
        type_text(&mut rt, "g");
        assert!(
            rt.find("composer/autocomplete").is_none(),
            "stays closed for the dismissed trigger"
        );
        assert_eq!(sends(&take_actions(&mut rt)), 0);
        press(&mut rt, Key::Enter);
        assert_eq!(
            sends(&take_actions(&mut rt)),
            1,
            "closed popup: Return sends"
        );
    }

    #[test]
    fn clicking_a_suggestion_accepts_it() {
        let mut rt = runtime(PiluzViewState::demo_rich());
        rt.click("composer/body");
        type_text(&mut rt, "hi @_ia");
        rt.click("composer/autocomplete/ac-0");
        assert_eq!(body(&rt), "hi @_**Iago** ");
    }

    #[test]
    fn emoji_picker_inserts_into_the_composer() {
        let mut rt = runtime(PiluzViewState::demo_rich());
        rt.click("composer/body");
        type_text(&mut rt, "ship it");
        rt.click("composer/controls/emoji");
        assert!(rt.find("emoji-picker").is_some());
        rt.click("emoji-picker/emoji-search");
        type_text(&mut rt, "tada");
        assert_eq!(rt.find_all_by_role("button", "tada").len(), 1);
        rt.click("emoji-picker/emoji-grid/emoji-0");
        assert!(rt.state.emoji_picker.is_none());
        assert_eq!(body(&rt), "ship it:tada: ");

        // Escape closes the picker without inserting.
        rt.click("composer/controls/emoji");
        rt.click("emoji-picker/emoji-search");
        type_text(&mut rt, "fire");
        press(&mut rt, Key::Escape);
        assert!(rt.state.emoji_picker.is_none());
        assert!(rt.find("emoji-picker").is_none());
        assert_eq!(body(&rt), "ship it:tada: ");
    }

    #[test]
    fn emoji_picker_reacts_with_unicode_and_custom_emoji() {
        let mut rt = runtime(PiluzViewState::demo_write());
        rt.click("m107/meta/actions/react");
        assert_eq!(
            rt.state.emoji_picker.as_ref().map(|p| p.target),
            Some(EmojiPickerTarget::Reaction(MessageId(107)))
        );
        rt.click("emoji-picker/emoji-search");
        type_text(&mut rt, "rocket");
        rt.click("emoji-picker/emoji-grid/emoji-0");
        assert_eq!(
            take_actions(&mut rt).last(),
            Some(&UiAction::ToggleReaction {
                message_id: MessageId(107),
                emoji_name: "rocket".to_owned(),
                emoji_code: "1f680".to_owned(),
                reaction_type: "unicode_emoji".to_owned(),
            })
        );
        assert!(rt.state.emoji_picker.is_none());

        rt.click("m107/meta/actions/react");
        rt.click("emoji-picker/emoji-search");
        type_text(&mut rt, "ship");
        press(&mut rt, Key::Enter);
        assert_eq!(
            take_actions(&mut rt).last(),
            Some(&UiAction::ToggleReaction {
                message_id: MessageId(107),
                emoji_name: "shipit".to_owned(),
                emoji_code: "2".to_owned(),
                reaction_type: "realm_emoji".to_owned(),
            })
        );
        assert_eq!(
            body(&rt),
            DEMO_WRITE_DRAFT,
            "reactions leave the Draft alone"
        );
    }

    #[test]
    fn clicking_a_reaction_pill_toggles_it() {
        let mut rt = runtime(PiluzViewState::demo_live());
        let pill = rt
            .state
            .conversation
            .messages
            .iter()
            .find(|m| m.id == MessageId(106))
            .and_then(|m| m.reactions.first().cloned());
        let Some(pill) = pill else {
            panic!("message 106 has reactions");
        };
        rt.click("m106/reactions/rx-0");
        assert_eq!(
            take_actions(&mut rt).last(),
            Some(&UiAction::ToggleReaction {
                message_id: MessageId(106),
                emoji_name: pill.emoji_name,
                emoji_code: pill.emoji_code,
                reaction_type: pill.reaction_type,
            })
        );
    }

    #[test]
    fn inline_edit_flow() {
        let mut live = Live::new(demo_app_state());
        assert!(
            live.rt.find("m104/meta/actions/edit").is_none(),
            "no Edit on other users' messages"
        );
        assert!(live.rt.find("m104/meta/actions/delete").is_none());
        let v0 = live.rt.state.messages_version;
        live.rt.click("m105/meta/actions/edit");
        assert_eq!(
            live.apply_actions(),
            [UiAction::BeginEditMessage(MessageId(105))]
        );
        assert!(
            live.rt.state.messages_version > v0,
            "edit box opening bumps it"
        );
        assert!(live.rt.find("m105/edit-loading").is_some());
        assert_eq!(
            live.text("m105/edit-loading").as_deref(),
            Some("Loading...")
        );

        let v1 = live.rt.state.messages_version;
        live.input(ModelInput::RawMessageLoaded {
            account: account(),
            message_id: MessageId(105),
            result: Ok("/todo M1 launch checklist".to_owned()),
        });
        assert!(live.rt.state.messages_version > v1);
        assert!(live.rt.find("m105/edit/edit-input").is_some());
        assert_eq!(
            live.rt.state.edit_box.text.text,
            "/todo M1 launch checklist"
        );

        live.rt.click("m105/edit/edit-input");
        type_text(&mut live.rt, "!");
        let v2 = live.rt.state.messages_version;
        assert_eq!(
            live.rt.state.pending_actions.last(),
            Some(&UiAction::UpdateEditContent(DraftText(
                "/todo M1 launch checklist!".to_owned()
            )))
        );
        live.apply_actions();
        assert_eq!(live.rt.state.messages_version, v2, "typing in the edit box");
        assert_eq!(
            live.app.accounts[0]
                .editing
                .as_ref()
                .map(|e| e.content.0.clone()),
            Some("/todo M1 launch checklist!".to_owned())
        );

        live.rt.click("m105/edit/edit-actions/save");
        assert_eq!(live.apply_actions(), [UiAction::SaveEditMessage]);
        assert_eq!(
            live.text("m105/edit/edit-actions/save/text").as_deref(),
            Some("Saving...")
        );
        live.input(ModelInput::EditMessageFinished {
            account: account(),
            message_id: MessageId(105),
            result: Err("Your organization has turned off message editing.".to_owned()),
        });
        assert_eq!(
            live.text("m105/edit/edit-error").as_deref(),
            Some("Your organization has turned off message editing.")
        );

        live.rt.click("m105/edit/edit-actions/cancel");
        assert_eq!(live.apply_actions(), [UiAction::CancelEditMessage]);
        assert!(live.rt.find("m105/edit").is_none());
        assert!(live.rt.state.edit_box.message_id.is_none());
        assert!(
            live.rt.find("m105/body").is_some(),
            "the message shows again"
        );
    }

    #[test]
    fn edit_box_is_read_only_while_saving_then_retries() {
        let mut live = Live::new(demo_app_state());
        live.rt.click("m105/meta/actions/edit");
        live.apply_actions();
        live.input(ModelInput::RawMessageLoaded {
            account: account(),
            message_id: MessageId(105),
            result: Ok("draft one".to_owned()),
        });
        live.rt.click("m105/edit/edit-input");
        type_text(&mut live.rt, "!");
        live.rt.click("m105/edit/edit-actions/save");
        let actions = live.apply_actions();
        assert_eq!(actions.last(), Some(&UiAction::SaveEditMessage));
        assert!(live.rt.state.edit_box.saving);

        // Typing and Return do nothing while the save is in flight.
        live.rt.click("m105/edit/edit-input");
        type_text(&mut live.rt, "x");
        press(&mut live.rt, Key::Enter);
        assert_eq!(live.rt.state.edit_box.text.text, "draft one!");
        assert!(live.rt.state.pending_actions.is_empty(), "nothing queued");
        let mut detached = live.rt.state.clone();
        detached.edit_box.text.replace_text("changed during save");
        detached.collect_composer_edits();
        assert!(
            detached.pending_actions.is_empty(),
            "no UpdateEditContent while saving"
        );

        // The save fails; the box unlocks with the model's content and can be saved again.
        live.input(ModelInput::EditMessageFinished {
            account: account(),
            message_id: MessageId(105),
            result: Err("The time limit for editing this message has passed.".to_owned()),
        });
        assert!(!live.rt.state.edit_box.saving);
        assert!(live.rt.find("m105/edit/edit-error").is_some());
        assert_eq!(live.rt.state.edit_box.text.text, "draft one!");
        live.rt.click("m105/edit/edit-input");
        type_text(&mut live.rt, "?");
        press(&mut live.rt, Key::Enter);
        let actions = live.apply_actions();
        assert_eq!(
            actions,
            [
                UiAction::UpdateEditContent(DraftText("draft one!?".to_owned())),
                UiAction::SaveEditMessage,
            ]
        );
        let editing = live.app.accounts[0].editing.clone();
        assert_eq!(
            editing.as_ref().map(|e| (e.content.0.as_str(), e.saving)),
            Some(("draft one!?", true)),
            "the retried save carries every keystroke"
        );
    }

    #[test]
    fn switching_organizations_clears_their_ui_state() {
        let mut app = demo_app_state();
        let mut other = app.accounts[0].clone();
        other.id = AccountId("other".to_owned());
        other.realm_name = "Other Org".to_owned();
        other
            .drafts
            .insert(open_key(), DraftText("other draft".to_owned()));
        app.accounts[0]
            .drafts
            .insert(open_key(), DraftText("demo draft".to_owned()));
        let editing = |content: &str| zmodel::EditMessageState {
            message_id: MessageId(105),
            loading: false,
            saving: false,
            content: DraftText(content.to_owned()),
            error: None,
        };
        app.accounts[0].editing = Some(editing("demo edit"));
        other.editing = Some(editing("other edit"));
        app.accounts.push(other);

        let mut view = PiluzViewState::from_app_state(&app);
        assert_eq!(view.composer.body.text, "demo draft");
        assert_eq!(view.edit_box.text.text, "demo edit");
        view.open_emoji_picker(EmojiPickerTarget::Reaction(MessageId(104)));
        view.confirm_delete = Some(MessageId(104));
        view.composer.attach_error = Some("No file dialog".to_owned());
        let v0 = view.messages_version;

        // Same ChannelId, Topic, messages, and edited message ID in both Organizations.
        app.active_account = Some(AccountId("other".to_owned()));
        view.sync_from_app_state(&app);
        assert!(view.emoji_picker.is_none());
        assert_eq!(view.confirm_delete, None);
        assert!(view.composer.attach_error.is_none());
        assert!(view.messages_version > v0, "rows drop the confirmation");
        assert_eq!(view.edit_box.text.text, "other edit");
        assert_eq!(view.edit_box.last_emitted_edit, "other edit");
        assert_eq!(view.composer.body.text, "other draft");
        view.collect_composer_edits();
        assert!(view.pending_actions.is_empty(), "the switch is not an edit");

        // No active Organization: the same state clears, and the edit box closes.
        view.open_emoji_picker(EmojiPickerTarget::Composer);
        view.confirm_delete = Some(MessageId(104));
        view.composer.attach_error = Some("No file dialog".to_owned());
        app.active_account = None;
        view.sync_from_app_state(&app);
        assert!(view.emoji_picker.is_none());
        assert_eq!(view.confirm_delete, None);
        assert!(view.composer.attach_error.is_none());
        assert!(view.edit_box.message_id.is_none());
        let v1 = view.messages_version;
        view.sync_from_app_state(&app);
        assert_eq!(view.messages_version, v1, "a repeat sync changes nothing");
    }

    #[test]
    fn sidebar_rows_leave_new_topic_mode() {
        let mut rt = runtime(PiluzViewState::demo_rich());
        rt.click("channel-9/new-topic");
        assert!(matches!(
            rt.state.composer.mode,
            Some(ComposerMode::NewTopic { .. })
        ));
        rt.click("channel-3/topic-0");
        assert_eq!(rt.state.composer.mode, Some(ComposerMode::Reply(open())));
        assert_eq!(
            take_actions(&mut rt),
            [UiAction::OpenConversation(open())],
            "even the open Topic returns to a reply"
        );
        assert!(rt.find("composer/new-topic-row").is_none());

        rt.click("channel-9/new-topic");
        rt.click("dm-0");
        assert_eq!(rt.state.composer.mode, Some(ComposerMode::Reply(open())));
        assert_eq!(
            take_actions(&mut rt),
            [UiAction::OpenConversation(ConversationKey::direct_message(
                [super::ME, super::IAGO]
            ))]
        );
    }

    #[test]
    fn delete_asks_for_inline_confirmation() {
        let mut rt = runtime(PiluzViewState::demo_rich());
        let v0 = rt.state.messages_version;
        rt.click("m105/meta/actions/delete");
        assert_eq!(rt.state.confirm_delete, Some(MessageId(105)));
        assert_eq!(rt.state.messages_version, v0 + 1);
        assert!(rt.find("m105/confirm").is_some());
        assert!(rt.state.pending_actions.is_empty(), "nothing deleted yet");

        rt.click("m105/confirm/cancel-delete");
        assert_eq!(rt.state.confirm_delete, None);
        assert!(rt.find("m105/confirm").is_none());
        assert!(rt.state.pending_actions.is_empty());

        rt.click("m105/meta/actions/delete");
        rt.click("m105/confirm/confirm-delete");
        assert_eq!(
            take_actions(&mut rt),
            [UiAction::DeleteMessage(MessageId(105))]
        );
        assert_eq!(rt.state.confirm_delete, None);
        assert!(rt.find("m105/confirm").is_none());
    }

    #[test]
    fn new_topic_composer_names_the_topic_and_sends() {
        let mut live = Live::new(demo_app_state());
        live.rt.click("channel-9/new-topic");
        assert_eq!(
            live.rt.state.composer.mode,
            Some(ComposerMode::NewTopic {
                channel_id: ChannelId(9),
                channel_name: "design".to_owned(),
            })
        );
        assert!(live.rt.find("composer/new-topic-row/topic-name").is_some());
        live.rt.click("composer/new-topic-row/topic-name");
        type_text(&mut live.rt, "launch");
        assert_eq!(
            live.rt.state.pending_actions.last(),
            Some(&UiAction::SetNewTopicName {
                channel_id: ChannelId(9),
                topic: "launch".to_owned(),
            })
        );
        live.rt.click("composer/body");
        type_text(&mut live.rt, "kickoff");
        press(&mut live.rt, Key::Enter);
        let key = DraftKey::NewTopic {
            channel_id: ChannelId(9),
        };
        let actions = live.apply_actions();
        assert!(actions.contains(&UiAction::EditDraft {
            key: key.clone(),
            text: DraftText("kickoff".to_owned()),
        }));
        assert_eq!(actions.last(), Some(&UiAction::SendDraft(key.clone())));
        assert_eq!(live.app.accounts[0].send_state, SendState::Sending);
        assert_eq!(
            live.app.accounts[0]
                .new_topic_names
                .get(&ChannelId(9))
                .map(String::as_str),
            Some("launch")
        );
        assert!(
            matches!(
                live.rt.state.composer.mode,
                Some(ComposerMode::NewTopic { .. })
            ),
            "re-projection keeps new-Topic mode"
        );

        live.input(ModelInput::SendFinished(SendFinished {
            account: account(),
            key,
            result: Ok(MessageId(501)),
        }));
        assert_eq!(body(&live.rt), "");
        assert_eq!(live.rt.state.composer.new_topic.text, "");

        // Cancel returns to replying, and a Conversation switch resets the mode too.
        live.rt.click("composer/new-topic-row/leave-new-topic");
        assert_eq!(
            live.rt.state.composer.mode,
            Some(ComposerMode::Reply(open()))
        );
        live.rt.click("channel-9/new-topic");
        let dm = ConversationKey::direct_message([super::ME, super::IAGO]);
        live.change(|acct| acct.active_conversation = Some(dm.clone()));
        assert_eq!(live.rt.state.composer.mode, Some(ComposerMode::Reply(dm)));
        assert!(live.rt.find("composer/new-topic-row").is_none());
    }

    #[test]
    fn switching_conversations_loads_each_draft() {
        let mut app = demo_app_state();
        let dm = ConversationKey::direct_message([super::ME, super::IAGO]);
        app.accounts[0].drafts.insert(
            DraftKey::Conversation(dm.clone()),
            DraftText("dm draft".to_owned()),
        );
        let mut live = Live::new(app);
        assert_eq!(body(&live.rt), "");
        live.change(|acct| acct.active_conversation = Some(dm.clone()));
        assert_eq!(body(&live.rt), "dm draft");
        live.rt.state.collect_composer_edits();
        assert!(
            live.rt.state.pending_actions.is_empty(),
            "loading is not an edit"
        );
        live.change(|acct| acct.active_conversation = Some(open()));
        assert_eq!(body(&live.rt), "");
    }

    #[test]
    fn attach_and_drop_queue_uploads() {
        let mut rt = runtime(PiluzViewState::demo_rich());
        rt.click("composer/controls/attach");
        assert!(rt.file_dialog().is_some(), "the file picker opens");
        let picked = PathBuf::from("/tmp/zune-test/report.pdf");
        assert!(rt.resolve_file_dialog(Some(picked.clone())).is_ok());
        frames(&mut rt, 2);
        assert_eq!(
            rt.state.drain_uploads(),
            [PendingUpload {
                key: open_key(),
                path: picked,
            }]
        );
        assert!(rt.state.drain_uploads().is_empty(), "drained once");

        rt.click("composer/controls/attach");
        assert!(rt.resolve_file_dialog(None).is_ok());
        frames(&mut rt, 2);
        assert!(
            rt.state.pending_uploads.is_empty(),
            "cancel attaches nothing"
        );

        let Some(at) = rt.find("messages") else {
            panic!("message list mounted");
        };
        let dropped = vec![PathBuf::from("/tmp/a.png"), PathBuf::from("/tmp/b.txt")];
        rt.drop_files(dropped.clone(), Some(at));
        frames(&mut rt, 2);
        let uploads = rt.state.drain_uploads();
        assert_eq!(
            uploads.iter().map(|u| u.path.clone()).collect::<Vec<_>>(),
            dropped
        );
        assert!(uploads.iter().all(|u| u.key == open_key()));
    }

    #[test]
    fn status_banners_show_and_act() {
        let mut live = Live::new(demo_app_state());
        assert!(live.rt.find("offline").is_none());
        live.change(|acct| {
            acct.send_state = SendState::Failed {
                reason: "Message too long".to_owned(),
            };
            acct.write_error = Some("Could not add the reaction.".to_owned());
            acct.connection = ConnectionState::Offline;
        });
        assert!(live.rt.find("offline").is_some());
        assert_eq!(
            live.text("send-error/text").as_deref(),
            Some("Message too long")
        );
        assert_eq!(
            live.text("write-error/text").as_deref(),
            Some("Could not add the reaction.")
        );
        live.rt.click("send-error/retry");
        assert_eq!(
            take_actions(&mut live.rt),
            [UiAction::RetrySend(open_key())]
        );
        live.rt.click("write-error/dismiss");
        assert_eq!(live.apply_actions(), [UiAction::DismissWriteError]);
        assert!(live.rt.find("write-error").is_none());

        live.change(|acct| acct.upload_state = UploadState::Uploading);
        assert!(live.rt.find("upload-status").is_some());
        live.change(|acct| acct.connection = ConnectionState::Connected);
        assert!(live.rt.find("offline").is_none());
    }

    #[test]
    fn composer_sync_skips_sidebar_and_messages() {
        let mut app = demo_live_app_state();
        let mut view = PiluzViewState::from_app_state(&app);
        let v0 = view.messages_version;
        let messages = view.conversation.messages.clone();
        let sidebar = view.sidebar.clone();

        app.accounts[0].messages.remove(MessageId(101));
        app.accounts[0]
            .unread
            .add_channel_message(MessageId(300), ChannelId(3), "welcome");
        app.accounts[0]
            .drafts
            .insert(open_key(), DraftText("loaded".to_owned()));
        view.sync_composer_from_app_state(&app);
        assert_eq!(
            view.composer.body.text, "",
            "no revision bump, no overwrite"
        );
        app.accounts[0].draft_revision += 1;
        app.accounts[0].send_state = SendState::Sending;
        view.sync_composer_from_app_state(&app);
        assert_eq!(view.composer.body.text, "loaded");
        assert_eq!(view.composer.last_emitted_body, "loaded");
        assert_eq!(view.composer.send_state, SendState::Sending);
        assert_eq!(view.conversation.messages, messages, "messages untouched");
        assert_eq!(view.sidebar, sidebar, "sidebar untouched");
        assert_eq!(view.messages_version, v0);

        // Typing that the model has not seen yet survives a full sync without a bump.
        view.composer.body.replace_text("loaded and more");
        view.sync_from_app_state(&app);
        assert_eq!(view.composer.body.text, "loaded and more");
        view.collect_composer_edits();
        assert_eq!(view.pending_actions.len(), 1);

        // Signing out of everything empties the composer.
        view.sync_from_app_state(&AppState::default());
        assert!(view.composer.mode.is_none());
        assert_eq!(view.composer.body.text, "");
    }

    #[test]
    fn demo_write_shows_controls_and_the_open_mention_popup() {
        let view = PiluzViewState::demo_write();
        assert_eq!(view.composer.body.text, DEMO_WRITE_DRAFT);
        assert!(view.composer.body.text.contains('\n'));
        let labels: Vec<&str> = view
            .composer
            .autocomplete
            .iter()
            .flat_map(|a| a.items.iter().map(|i| i.label.as_str()))
            .collect();
        assert_eq!(labels, ["Cordelia Chase", "Cordelia Lear"]);
        let app = demo_write_app_state();
        assert_eq!(app.accounts[0].custom_emoji.len(), 2);

        let rt = runtime(view);
        for key in [
            "composer/body",
            "composer/autocomplete/ac-1",
            "composer/controls/send",
            "composer/controls/attach",
            "composer/controls/emoji",
            "m107/meta/actions/edit",
            "m107/meta/actions/delete",
            "m107/meta/actions/react",
            "m107/reactions/rx-0",
            "channel-3/new-topic",
        ] {
            assert!(rt.find(key).is_some(), "{key} not shown");
        }
        let issues: Vec<_> = rt
            .a11y_audit()
            .into_iter()
            .filter(|i| {
                i.key.as_deref().is_some_and(|k| {
                    k.starts_with("ac-")
                        || [
                            "body",
                            "send",
                            "attach",
                            "emoji",
                            "react",
                            "edit",
                            "delete",
                            "autocomplete",
                        ]
                        .contains(&k)
                })
            })
            .collect();
        assert!(issues.is_empty(), "{issues:?}");
    }

    #[test]
    fn debug_redacts_drafts_topics_edits_searches_and_paths() {
        let mut view = PiluzViewState::demo_write();
        view.composer.body.replace_text(SECRET_DRAFT);
        view.enter_new_topic(ChannelId(9), "design".to_owned());
        view.composer.body.replace_text(SECRET_DRAFT);
        view.composer.new_topic.replace_text(SECRET_TOPIC);
        view.collect_composer_edits();
        view.edit_box.message_id = Some(MessageId(107));
        view.edit_box.text.replace_text(SECRET_EDIT);
        view.edit_box.error = Some(format!("rejected {SECRET_EDIT}"));
        view.open_emoji_picker(EmojiPickerTarget::Composer);
        if let Some(p) = view.emoji_picker.as_mut() {
            p.search.replace_text(SECRET_SEARCH);
        }
        view.pending_uploads.push(PendingUpload {
            key: DraftKey::Conversation(ConversationKey::channel_topic(
                ChannelId(3),
                "secret topic in a key",
            )),
            path: PathBuf::from(SECRET_PATH),
        });
        view.composer.send_state = SendState::Failed {
            reason: format!("could not send {SECRET_DRAFT}"),
        };
        let dbg = format!("{view:?}");
        for leaked in [
            "secret",
            "merger",
            "plans.pdf",
            "private",
            "Thanks",
            "Cordelia",
            "design",
        ] {
            assert!(!dbg.contains(leaked), "{leaked:?} leaked: {dbg}");
        }
        assert!(dbg.contains("path_len"), "{dbg}");
    }
}
