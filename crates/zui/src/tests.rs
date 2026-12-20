//! Crate-level tests: the demo projection, re-projection, redaction, and headless rendering.

use std::collections::BTreeSet;

use rune::{Env, Pixels, Runtime, TextEdit};
use zmodel::{AppState, ChannelId, ConversationKey, MessageId, UiAction, UserId, WidgetView};
use zrender::{Block, Inline};

use crate::{DEMO_REALM, LoginFormState, LoginSubmission, ZuneViewState, demo_app_state};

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
    let view = ZuneViewState::demo_rich();
    assert!(!view.login.open);
    assert_eq!(view.organizations.len(), 1);
    assert_eq!(view.sidebar.organization_name, "Zune Demo");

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
    let view = ZuneViewState::demo_rich();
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
    let mut view = ZuneViewState::from_app_state(&app);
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

    let mut view = ZuneViewState::demo_rich();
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

fn runtime(state: ZuneViewState) -> Runtime<ZuneViewState> {
    let mut rt = Runtime::new(state, crate::view, (1100.0, 760.0), Env::new(true, 1.0));
    settle(&mut rt);
    rt
}

/// Runs frames until the virtual list has mounted its window around the viewport.
fn settle(rt: &mut Runtime<ZuneViewState>) {
    for _ in 0..12 {
        rt.settle_all();
        rt.frame(1.0 / 60.0);
    }
}

fn frames(rt: &mut Runtime<ZuneViewState>, n: usize) {
    for _ in 0..n {
        rt.frame(1.0 / 60.0);
    }
}

/// Wheels the message list until the element `key` sits inside the viewport. `Runtime::click`
/// settles animations first, which re-sticks the list to its bottom, so clicks after a scroll
/// go through [`tap`].
fn scroll_into_view(rt: &mut Runtime<ZuneViewState>, key: &str) -> bool {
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
fn tap(rt: &mut Runtime<ZuneViewState>, key: &str) {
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
    let mut rt = runtime(ZuneViewState::demo_rich());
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
    let mut state = ZuneViewState::from_app_state(&AppState::default());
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
    let mut state = ZuneViewState::demo_rich();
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
    let state = ZuneViewState::demo_rich();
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
    let rt = runtime(ZuneViewState::from_app_state(&app));
    assert!(rt.find("channels-empty").is_some());
    assert!(rt.find("dms-empty").is_some());
    assert!(rt.find("channel-skeleton-0").is_none());
    assert!(rt.find("dm-skeleton-0").is_none());

    let rt = runtime(ZuneViewState::from_app_state(&AppState::default()));
    assert!(
        rt.find("channel-skeleton-0").is_some(),
        "no Organization: skeleton bars"
    );
    assert!(rt.find("dms-empty").is_none());
}
