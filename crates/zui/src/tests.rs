//! Crate-level tests: the demo projection, re-projection, redaction, and headless rendering.

use std::collections::BTreeSet;
use std::sync::Arc;

use rune::{Env, Pixels, Runtime, TextEdit};
use zmodel::{
    AccountId, AccountState, AppState, ChannelId, ConversationKey, MessageId, MessageView,
    ModelInput, TypingEntry, UiAction, UserId, UserSummary, VisibilityPolicy, WidgetView,
};
use zrender::{Block, Inline};

use crate::{
    DEMO_REALM, LoginFormState, LoginSubmission, MediaPlaceholder, PiluzViewState, ReactionPill,
    demo_app_state,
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

    let demo = AccountId("demo".to_owned());
    let image = view.referenced_media_urls().remove(0);
    view.insert_media(image, Pixels::new(), 0);
    let v0 = view.messages_version;
    view.open_spoilers.insert((MessageId(103), 0));
    view.collapsed_channels
        .insert(demo.clone(), BTreeSet::from([ChannelId(9)]));
    view.login.open = true;
    view.login.email = TextEdit::new("typed@zune.test");
    view.push_action(UiAction::MarkConversationRead(
        ConversationKey::channel_topic(ChannelId(3), "M1 demo"),
    ));
    view.push_intent(crate::HostIntent::Login(LoginSubmission {
        realm_url: DEMO_REALM.to_owned(),
        email: EMAIL.to_owned(),
        api_key: API_KEY.to_owned(),
    }));
    view.push_intent(crate::HostIntent::OpenUrl("https://zulip.com/".to_owned()));

    // Same model: nothing changes, version included.
    view.sync_from_app_state(&app);
    assert_eq!(view.messages_version, v0);
    assert_eq!(view.media.len(), 1);
    assert!(view.open_spoilers.contains(&(MessageId(103), 0)));
    assert!(view.is_channel_collapsed(&demo, ChannelId(9)));
    assert!(
        !view.sidebar.channels[1].expanded,
        "collapsed set feeds rows"
    );
    assert!(view.login.open);
    assert_eq!(view.login.email.text, "typed@zune.test");
    assert_eq!(crate::intent::test_support::ui_actions(&view).len(), 1);
    assert!(crate::intent::test_support::last_login(&view).is_some());
    assert_eq!(crate::intent::test_support::open_urls(&view).len(), 1);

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
        m.body = Arc::new(zrender::parse_zulip_html("<p>edited</p>", DEMO_REALM));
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

    // Signing out of everything keeps the login form but drops the Account's decoded images,
    // so the next Account cannot show them.
    view.sync_from_app_state(&AppState::default());
    assert!(view.messages_version > v0 + 3);
    assert!(view.organizations.is_empty());
    assert!(view.login.open);
    assert!(view.media.is_empty());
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
    view.push_intent(crate::HostIntent::Login(sub));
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

pub(crate) fn runtime(state: PiluzViewState) -> Runtime<PiluzViewState> {
    let mut rt = Runtime::new(state, crate::view, (1100.0, 760.0), Env::new(true, 1.0));
    settle(&mut rt);
    rt
}

/// Runs frames until the virtual list has mounted its window around the viewport.
pub(crate) fn settle(rt: &mut Runtime<PiluzViewState>) {
    for _ in 0..12 {
        rt.settle_all();
        rt.frame(1.0 / 60.0);
    }
}

pub(crate) fn frames(rt: &mut Runtime<PiluzViewState>, n: usize) {
    for _ in 0..n {
        rt.frame(1.0 / 60.0);
    }
}

/// Opens the Organization switcher and clicks `key` in it.
pub(crate) fn switcher_click(rt: &mut Runtime<PiluzViewState>, key: &str) {
    rt.click("org-switcher-trigger");
    frames(rt, 2);
    rt.click(key);
    frames(rt, 1);
}

/// Opens a Channel's menu and clicks `item` in it.
pub(crate) fn channel_menu_click(rt: &mut Runtime<PiluzViewState>, channel: u64, item: &str) {
    rt.click(&format!("channel-actions-{channel}"));
    frames(rt, 2);
    rt.click(&format!("channel-menu/{item}"));
    frames(rt, 1);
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
pub(crate) fn tap(rt: &mut Runtime<PiluzViewState>, key: &str) {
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
        crate::intent::test_support::drain_ui_actions(&mut rt.state).pop(),
        Some(UiAction::LoadOlderMessages {
            conversation: ConversationKey::channel_topic(ChannelId(3), "M1 demo"),
            before_id: MessageId(101),
        })
    );

    rt.click("channel-9/topic-0");
    assert_eq!(
        crate::intent::test_support::drain_ui_actions(&mut rt.state).pop(),
        Some(UiAction::OpenConversation(ConversationKey::channel_topic(
            ChannelId(9),
            "mockups"
        )))
    );

    rt.click("person-8");
    assert_eq!(
        crate::intent::test_support::drain_ui_actions(&mut rt.state).pop(),
        Some(UiAction::OpenConversation(ConversationKey::direct_message(
            [UserId(8), UserId(10)]
        )))
    );

    assert!(rt.find("channel-9/topic-0").is_some());
    rt.click("channel-9/header/toggle");
    let demo = AccountId("demo".to_owned());
    assert!(rt.state.is_channel_collapsed(&demo, ChannelId(9)));
    assert!(
        rt.find("channel-9/topic-0").is_none(),
        "collapse hides Topics at once"
    );
    rt.click("channel-9/header/toggle");
    assert!(!rt.state.is_channel_collapsed(&demo, ChannelId(9)));
    assert!(
        rt.find("channel-9/topic-0").is_some(),
        "expand shows Topics again"
    );

    switcher_click(&mut rt, "org-switcher-org-demo");
    assert!(matches!(
        crate::intent::test_support::drain_ui_actions(&mut rt.state).pop(),
        Some(UiAction::SelectAccount(_))
    ));

    switcher_click(&mut rt, "add-org");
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
    assert!(crate::intent::test_support::last_login(&rt.state).is_none());

    rt.state.login.realm_url = TextEdit::new(" https://chat.zune.test ");
    rt.state.login.email = TextEdit::new(EMAIL);
    rt.state.login.api_key.replace_text(format!("{API_KEY}\n"));
    rt.frame(0.0);
    rt.click("sign-in");
    assert!(rt.state.login.submitting);
    assert!(rt.state.login.error.is_none());
    assert_eq!(
        crate::intent::test_support::last_login(&rt.state),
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
        state.insert_media(url, png(4, 3), 0);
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
    rt.update(move |s, _tx| s.insert_media(url, pixels, 0));
    assert_eq!(rt.state.messages_version, version + 1);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.media.contains(&image_url));
    assert!(
        rt.find(caption).is_none(),
        "decoded image replaces the placeholder"
    );
    assert!(
        rt.find("m103/body/b1").is_some(),
        "image element still mounted"
    );
}

/// Message 105 with a YouTube link's thumbnail and an upload.
fn external_and_uploaded() -> (AppState, [String; 2]) {
    let html = concat!(
        "<div class=\"youtube-video message_inline_image\"><a data-id=\"dQw4w9WgXcQ\" ",
        "href=\"https://www.youtube.com/watch?v=dQw4w9WgXcQ\">",
        "<img src=\"https://i.ytimg.com/vi/dQw4w9WgXcQ/default.jpg\"></a></div>",
        "<div class=\"message_inline_image\"><a href=\"/user_uploads/2/ab/photo.jpg\">",
        "<img src=\"/user_uploads/2/ab/photo.jpg\"></a></div>",
    );
    let urls = [
        "https://i.ytimg.com/vi/dQw4w9WgXcQ/default.jpg".to_owned(),
        format!("{DEMO_REALM}user_uploads/2/ab/photo.jpg"),
    ];
    (with_body(html), urls)
}

#[test]
fn an_image_that_will_not_load_says_why() {
    let (app, [external, upload]) = external_and_uploaded();
    let mut live = Live::new(app);
    let captions = |live: &Live| ["b0", "b1"].map(|b| live.text(&format!("m105/body/{b}/caption")));
    let texts = |a: &str, b: &str| [Some(a.to_owned()), Some(b.to_owned())];
    const LOADING: &str = "Loading image...";
    const EXTERNAL: &str = "External image (open in browser)";
    assert_eq!(captions(&live), texts(LOADING, LOADING));

    let version = live.rt.state.messages_version;
    let set = |live: &mut Live, url: &str, kind| {
        let url = url.to_owned();
        live.rt
            .update(move |s, _| s.set_media_placeholder(url, kind));
        frames(&mut live.rt, 1);
    };
    set(&mut live, &external, MediaPlaceholder::External);
    assert_eq!(live.rt.state.messages_version, version + 1);
    assert_eq!(captions(&live), texts(EXTERNAL, LOADING));
    set(&mut live, &external, MediaPlaceholder::External);
    assert_eq!(live.rt.state.messages_version, version + 1, "no change");
    set(&mut live, &upload, MediaPlaceholder::Unavailable);
    assert_eq!(captions(&live), texts(EXTERNAL, "Image unavailable"));
    crate::a11y_tests::assert_clean("image placeholders", live.rt.state.clone());

    // Both still open in the browser, and a new projection keeps them.
    live.sync();
    assert_eq!(captions(&live), texts(EXTERNAL, "Image unavailable"));
    tap(&mut live.rt, "m105/body/b0");
    tap(&mut live.rt, "m105/body/b1");
    assert_eq!(
        crate::intent::test_support::open_urls(&live.rt.state),
        [
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_owned(),
            upload.clone()
        ]
    );

    let mut es = live.rt.state.clone();
    es.set_locale("es");
    let es = Live {
        app: live.app.clone(),
        rt: runtime(es),
    };
    assert_eq!(
        captions(&es),
        texts(
            "Imagen externa (abrir en el navegador)",
            "Imagen no disponible"
        )
    );

    // Pixels replace the reason, which does not come back with the next Organization.
    let url = upload.clone();
    let pixels = Pixels::from_rgba(4, 3, vec![200; 48]);
    live.rt.update(move |s, _| s.insert_media(url, pixels, 0));
    assert_eq!(live.rt.state.media.placeholders_len(), 1);
    let mut other = live.app.accounts[0].clone();
    other.id = AccountId("other".to_owned());
    live.app.accounts.push(other);
    live.app.active_account = Some(AccountId("other".to_owned()));
    live.sync();
    assert_eq!(live.rt.state.media.placeholders_len(), 0);
    assert_eq!(captions(&live), texts(LOADING, LOADING));
}

/// The demo with `html` as message 105.
pub(crate) fn with_body(html: &str) -> AppState {
    let mut app = demo_app_state();
    let Some(m) = app.accounts[0].messages.get_mut(MessageId(105)) else {
        panic!("demo message 105");
    };
    m.body = Arc::new(zrender::parse_zulip_html(html, DEMO_REALM));
    m.widget = None;
    app
}

#[test]
fn a_pending_thumbnail_reads_as_loading() {
    const SPINNER: &str = "/static/images/loading/loader-black.svg";
    let preview = |title: &str| {
        format!(
            "<div class=\"message_inline_image\"><a href=\"/user_uploads/2/ab/photo.jpg\"{title}>\
             <img class=\"image-loading-placeholder\" src=\"{SPINNER}\"></a></div>"
        )
    };
    let html = preview("") + &preview(" title=\"photo.jpg\"");
    let mut live = Live::new(with_body(&html));
    let url = format!("{}{SPINNER}", DEMO_REALM.trim_end_matches('/'));
    let urls = live.rt.state.referenced_media_urls();
    assert!(!urls.contains(&url), "the spinner is not fetched");

    for kind in [MediaPlaceholder::External, MediaPlaceholder::Unavailable] {
        // Even if something marks the spinner itself.
        let url = url.clone();
        live.rt
            .update(move |s, _| s.set_media_placeholder(url, kind));
        frames(&mut live.rt, 1);
        assert_eq!(live.texts_under("m105/body/b0"), "Loading image...");
        assert_eq!(live.texts_under("m105/body/b1"), "photo.jpg");
        for (block, name) in [("b0", "Loading image..."), ("b1", "photo.jpg")] {
            let path = format!("m105/body/{block}");
            let elements = live.rt.elements();
            let link = elements.iter().find(|e| e.path.ends_with(&path));
            assert_eq!(link.and_then(|e| e.label.as_deref()), Some(name));
        }
    }
    crate::a11y_tests::assert_clean("pending thumbnail", live.rt.state.clone());
}

#[test]
fn a_named_image_that_will_not_load_shows_its_name_and_why() {
    // As wide as it gets, and with sizes from the server that leave little room for text.
    for size in ["", "2400x80", "16x16", "60x900"] {
        let dimensions = match size {
            "" => String::new(),
            size => format!(" data-original-dimensions=\"{size}\""),
        };
        let html = format!(
            "<div class=\"message_inline_image\">\
             <a href=\"/user_uploads/2/ab/photo.jpg\" title=\"photo.jpg\">\
             <img src=\"/user_uploads/2/ab/photo.jpg\"{dimensions}></a></div>"
        );
        let app = with_body(&html);
        let url = format!("{DEMO_REALM}user_uploads/2/ab/photo.jpg");
        let mut live = Live::new(app);
        assert_eq!(live.texts_under("m105/body/b0"), "photo.jpg", "loading");

        for (kind, reason) in [
            (MediaPlaceholder::Unavailable, "Image unavailable"),
            (
                MediaPlaceholder::External,
                "External image (open in browser)",
            ),
        ] {
            let context = format!("{size:?} {kind:?}");
            let marked = url.clone();
            live.rt
                .update(move |s, _| s.set_media_placeholder(marked, kind));
            settle(&mut live.rt);
            let element = |suffix: &str| {
                let path = format!("m105/body/b0{suffix}");
                let mut elements = live.rt.elements().into_iter();
                elements
                    .find(|e| !e.exiting && e.path.ends_with(&path))
                    .unwrap_or_else(|| panic!("{context}: no {path}"))
            };
            let (frame, name, why) = (
                element(""),
                element("/text/caption"),
                element("/text/reason"),
            );
            assert_eq!(name.text.as_deref(), Some("photo.jpg"), "{context}");
            assert_eq!(why.text.as_deref(), Some(reason), "{context}");
            assert_eq!(frame.role, "link");
            assert_eq!(
                frame.label,
                Some(format!("photo.jpg, {reason}")),
                "{context}"
            );
            // Both lines are inside the box, the reason under the name.
            let [x, y, w, h] = frame.rect;
            for [tx, ty, tw, th] in [name.rect, why.rect] {
                assert!(
                    tx >= x + 8.0 && tx + tw <= x + w - 8.0 && ty >= y && ty + th <= y + h,
                    "{context}: {:?} is outside {:?}",
                    [tx, ty, tw, th],
                    frame.rect
                );
            }
            assert!(why.rect[1] >= name.rect[1] + name.rect[3], "{context}");
            // Rune's full audit, and the drawn name must start the accessible one.
            crate::a11y_tests::assert_clean(&context, live.rt.state.clone());
        }

        tap(&mut live.rt, "m105/body/b0");
        assert_eq!(
            crate::intent::test_support::open_urls(&live.rt.state),
            std::slice::from_ref(&url)
        );
    }
}

#[test]
fn connected_organization_without_rows_shows_empty_labels() {
    let mut app = demo_app_state();
    app.accounts[0].channels.clear();
    app.accounts[0].users.clear();
    app.accounts[0].user_id = None;
    let rt = runtime(PiluzViewState::from_app_state(&app));
    assert!(rt.find("channels-empty").is_some());
    assert!(rt.find("people-empty").is_some());
    assert!(rt.find("channel-skeleton-0").is_none());
    assert!(rt.find("people-skeleton-0").is_none());

    let rt = runtime(PiluzViewState::from_app_state(&AppState::default()));
    assert!(
        rt.find("channel-skeleton-0").is_some(),
        "no Organization: skeleton bars"
    );
    assert!(rt.find("people-empty").is_none());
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
pub(crate) struct Live {
    pub(crate) app: AppState,
    pub(crate) rt: Runtime<PiluzViewState>,
}

impl Live {
    pub(crate) fn new(app: AppState) -> Self {
        let rt = runtime(PiluzViewState::from_app_state(&app));
        Self { app, rt }
    }

    fn acct(&mut self) -> &mut AccountState {
        &mut self.app.accounts[0]
    }

    /// Re-projects the model, as `app` does after each reduced input, and renders.
    pub(crate) fn sync(&mut self) {
        let app = self.app.clone();
        self.rt.update(move |s, _tx| s.sync_from_app_state(&app));
        settle(&mut self.rt);
    }

    pub(crate) fn change(&mut self, f: impl FnOnce(&mut AccountState)) {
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
    pub(crate) fn text(&self, suffix: &str) -> Option<String> {
        self.rt
            .elements()
            .into_iter()
            .find(|e| !e.exiting && e.path.ends_with(suffix))
            .and_then(|e| e.text)
    }

    /// Every text drawn under the live element `prefix`, joined.
    pub(crate) fn texts_under(&self, prefix: &str) -> String {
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
        body: Arc::new(zrender::parse_zulip_html(html, DEMO_REALM)),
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
        m.body = Arc::new(zrender::parse_zulip_html(
            "<p>first draft, re-rendered</p>",
            DEMO_REALM,
        ));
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
        m.body = Arc::new(zrender::parse_zulip_html("<p>second draft</p>", DEMO_REALM));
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
    zmodel::reduce(
        &mut live.app,
        ModelInput::Tick {
            now_ms: expiry - 1,
            unix_secs: 0,
        },
    );
    live.sync();
    assert!(
        live.rt.find("typing-indicator").is_some(),
        "still within expiry"
    );
    zmodel::reduce(
        &mut live.app,
        ModelInput::Tick {
            now_ms: expiry,
            unix_secs: 0,
        },
    );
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
                is_active: true,
                avatar_url: None,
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
    assert!(live.text("person-8/unread/count").is_none());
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
    assert_eq!(live.text("person-8/unread/count").as_deref(), Some("1"));
    assert_eq!(live.rt.state.status.total_unread, 3);
}

#[test]
fn login_debug_prints_only_the_scheme_and_host_of_realm_urls() {
    // (pasted server URL, what Debug may print for it)
    let cases = [
        (
            "https://owner%40zune.test:hunter2@chat.zune.test/",
            "\"https://chat.zune.test/…\"",
        ),
        (
            "https://chat.zune.test/?api_key=abcdEFGH1234",
            "\"https://chat.zune.test/…\"",
        ),
        (
            "https://chat.zune.test/#token=abcdEFGH1234",
            "\"https://chat.zune.test/…\"",
        ),
        // A path can carry a one-time token too.
        (
            "https://chat.zune.test/login/abcdEFGH1234",
            "\"https://chat.zune.test/…\"",
        ),
        // Userinfo without `@`: the colon is not a port, so nothing prints.
        ("https://owner:hunter2", "\"[REDACTED]\""),
        ("https://owner:hunter2/", "\"[REDACTED]\""),
        // A credential pasted into the URL field by mistake.
        ("abcdEFGH1234ijklMNOP5678", "\"[REDACTED]\""),
        ("hunter2 abcdEFGH1234", "\"[REDACTED]\""),
    ];
    for (url, shown) in cases {
        let sub = LoginSubmission {
            realm_url: url.to_owned(),
            email: EMAIL.to_owned(),
            api_key: API_KEY.to_owned(),
        };
        let form = LoginFormState {
            realm_url: TextEdit::new(url),
            ..LoginFormState::default()
        };
        let check = crate::PendingSsoCheck {
            realm_url: url.to_owned(),
        };
        let start = crate::PendingSsoStart {
            realm_url: url.to_owned(),
            method_name: "github".to_owned(),
            login_url: url.to_owned(),
        };
        for dbg in [
            format!("{sub:?}"),
            format!("{form:?}"),
            format!("{check:?}"),
            format!("{start:?}"),
        ] {
            assert!(
                !dbg.contains("hunter2") && !dbg.contains("abcdEFGH1234"),
                "{url}: {dbg}"
            );
            assert!(dbg.contains(&format!("realm_url: {shown}")), "{url}: {dbg}");
        }
    }
    for (url, shown) in [
        (DEMO_REALM, format!("{DEMO_REALM:?}")),
        (
            "https://chat.zune.test:8443",
            "\"https://chat.zune.test:8443\"".to_owned(),
        ),
        ("https://[::1]:9991", "\"https://[::1]:9991\"".to_owned()),
    ] {
        let plain = LoginFormState {
            realm_url: TextEdit::new(url),
            ..LoginFormState::default()
        };
        assert!(
            format!("{plain:?}").contains(&format!("realm_url: {shown}")),
            "a plain URL still prints: {plain:?}"
        );
    }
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

    use rune::{Key, KeyEvent, Mods, Runtime, VisibleRows};
    use zmodel::{
        AccountId, AccountRequest, AccountResponse, AppState, ChannelId, ConnectionState,
        ConversationKey, DraftKey, DraftText, EditMessageState, MessageId, ModelInput, OutboxState,
        SendFailure, SendState, UiAction, UploadState, reduce,
    };

    use super::{GENERAL, Live, channel_menu_click, frames, runtime, switcher_click};
    use crate::{
        ComposerMode, DEMO_WRITE_DRAFT, EmojiPickerTarget, OutboxStatus, PendingUpload,
        PiluzViewState, demo_app_state, demo_live_app_state, demo_write_app_state,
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

    /// Cmd+Enter on macOS, Ctrl+Enter elsewhere, as a window reports the chord.
    fn press_send(rt: &mut Runtime<PiluzViewState>) {
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods {
                cmd: true,
                ctrl: !cfg!(target_os = "macos"),
                logo: cfg!(target_os = "macos"),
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
        crate::intent::test_support::drain_ui_actions(&mut rt.state)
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
            crate::intent::test_support::ui_actions(&live.rt.state)
                .last()
                .cloned(),
            Some(UiAction::EditDraft {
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
        assert!(
            crate::intent::test_support::ui_actions(&live.rt.state).is_empty(),
            "nothing re-sent"
        );
    }

    #[test]
    fn return_inserts_a_newline_and_the_send_chord_sends() {
        let mut rt = runtime(PiluzViewState::demo_rich());
        rt.click("composer/body");
        type_text(&mut rt, "a");
        press(&mut rt, Key::Enter);
        type_text(&mut rt, "b");
        press_shift(&mut rt, Key::Enter);
        type_text(&mut rt, "c");
        assert_eq!(body(&rt), "a\nb\nc");
        assert_eq!(sends(&take_actions(&mut rt)), 0);
        press_send(&mut rt);
        let actions = take_actions(&mut rt);
        assert_eq!(actions, [UiAction::SendDraft(open_key())]);
        assert_eq!(body(&rt), "", "what is typed next is a new message");

        // The Send button does the same; a blank Draft sends nothing.
        type_text(&mut rt, "d");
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
        press_send(&mut live.rt);
        live.apply_actions();
        assert!(live.app.accounts[0].send_state.is_sending());
        assert_eq!(body(&live.rt), "", "the message list has it now");
        assert!(live.rt.find("composer/controls/send").is_some());

        finish_send(&mut live, Ok(500));
        assert_eq!(body(&live.rt), "");
        live.rt.state.collect_composer_edits();
        assert!(
            crate::intent::test_support::ui_actions(&live.rt.state).is_empty(),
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
        assert!(crate::intent::test_support::ui_actions(&live.rt.state).is_empty());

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
        let before = body(&rt).to_owned();
        press(&mut rt, Key::Enter);
        assert_eq!(body(&rt), format!("{before}\n"), "closed popup: newline");
        assert_eq!(sends(&take_actions(&mut rt)), 0);
    }

    #[test]
    fn the_send_chord_sends_while_autocomplete_is_open() {
        let mut rt = runtime(PiluzViewState::demo_rich());
        rt.click("composer/body");
        type_text(&mut rt, "hi @ia");
        assert!(rt.find("composer/autocomplete").is_some());
        take_actions(&mut rt);
        press_send(&mut rt);
        assert_eq!(
            take_actions(&mut rt),
            [UiAction::SendDraft(open_key())],
            "no suggestion and no newline"
        );
        assert_eq!(body(&rt), "");
        assert!(rt.find("composer/autocomplete").is_none());
    }

    #[test]
    fn the_send_chord_outside_the_composer_does_not_send_the_draft() {
        for field in ["search-input", "topic-name", "emoji-search"] {
            let mut rt = runtime(PiluzViewState::demo_rich());
            rt.state.composer.body.replace_text("unsent");
            match field {
                "search-input" => rt.click("search-input"),
                "topic-name" => {
                    channel_menu_click(&mut rt, 9, "new-topic");
                    rt.state.composer.body.replace_text("unsent");
                    rt.click("composer/new-topic-row/topic-name");
                }
                _ => {
                    rt.click("composer/controls/emoji");
                    rt.click("emoji-picker/emoji-search");
                }
            }
            frames(&mut rt, 1);
            take_actions(&mut rt);
            press_send(&mut rt);
            assert_eq!(sends(&take_actions(&mut rt)), 0, "{field}");
        }
    }

    #[test]
    fn the_send_chord_in_the_edit_box_does_not_send_the_draft() {
        let mut live = Live::new(demo_app_state());
        live.rt.click("composer/body");
        type_text(&mut live.rt, "unsent");
        live.rt.click("m105/meta/actions/edit");
        live.apply_actions();
        live.input(ModelInput::Response {
            account: account(),
            response: AccountResponse::RawMessageLoaded {
                message_id: MessageId(105),
                result: Ok("draft one".to_owned()),
            },
        });
        live.rt.click("m105/edit/edit-input");
        take_actions(&mut live.rt);
        press_send(&mut live.rt);
        assert_eq!(sends(&take_actions(&mut live.rt)), 0);
    }

    #[test]
    fn enter_saves_an_edit_or_adds_a_line_as_settings_say() {
        for (adds_line, by_enter, by_chord) in [(false, 1, 1), (true, 0, 1)] {
            let mut live = Live::new(demo_app_state());
            live.rt.state.shared.prefs.edit_enter_adds_line = adds_line;
            live.rt.click("m105/meta/actions/edit");
            live.apply_actions();
            live.input(ModelInput::Response {
                account: account(),
                response: AccountResponse::RawMessageLoaded {
                    message_id: MessageId(105),
                    result: Ok("draft one".to_owned()),
                },
            });
            live.rt.click("m105/edit/edit-input");
            take_actions(&mut live.rt);
            let saves = |live: &mut Live| {
                take_actions(&mut live.rt)
                    .iter()
                    .filter(|a| matches!(a, UiAction::SaveEditMessage))
                    .count()
            };
            press(&mut live.rt, Key::Enter);
            assert_eq!(saves(&mut live), by_enter, "adds_line {adds_line}");
            let typed = live.rt.state.edit_box.text.text.contains('\n');
            assert_eq!(typed, adds_line);
            press_send(&mut live.rt);
            assert_eq!(saves(&mut live), by_chord, "adds_line {adds_line}");
        }
    }

    #[test]
    fn the_send_button_and_message_field_name_the_keys() {
        let rt = runtime(PiluzViewState::demo_rich());
        let help = |key: &str| {
            rt.elements()
                .into_iter()
                .find(|e| e.path.ends_with(key))
                .and_then(|e| e.help)
        };
        let chord = if cfg!(target_os = "macos") {
            "Cmd+Enter"
        } else {
            "Ctrl+Enter"
        };
        assert_eq!(help("composer/controls/send").as_deref(), Some(chord));
        assert_eq!(
            help("composer/body"),
            Some(format!("Enter for a new line, {chord} to send"))
        );
    }

    #[test]
    fn clicking_a_suggestion_accepts_it() {
        let mut rt = runtime(PiluzViewState::demo_rich());
        rt.click("composer/body");
        type_text(&mut rt, "hi @_ia");
        rt.click("composer/autocomplete/ac-0");
        assert_eq!(body(&rt), "hi @_**Iago** ");
        type_on(&mut rt);
        assert_eq!(body(&rt), "hi @_**Iago** aM");
    }

    /// Types `aM`, the keys of two single-key shortcuts: `a` opens the Combined Feed, and `M`
    /// mutes the open Topic. Fails if either one ran.
    fn type_on(rt: &mut Runtime<PiluzViewState>) {
        frames(rt, 2);
        take_actions(rt);
        type_text(rt, "a");
        press_shift(rt, Key::Text("M".to_owned()));
        let ran = take_actions(rt).into_iter().find(|a| {
            matches!(
                a,
                UiAction::OpenView(_) | UiAction::SetTopicVisibility { .. }
            )
        });
        assert_eq!(ran, None, "typing ran a shortcut");
    }

    #[test]
    fn typing_goes_on_in_the_composer_after_a_click_on_send() {
        for in_flight in [false, true] {
            let mut live = Live::new(demo_app_state());
            live.rt.click("composer/body");
            type_text(&mut live.rt, "hello");
            live.rt.click("composer/controls/send");
            if in_flight {
                assert_eq!(sends(&live.apply_actions()), 1);
                assert!(live.app.accounts[0].send_state.is_sending());
            }
            type_on(&mut live.rt);
            assert_eq!(body(&live.rt), "aM", "not a part of what was sent");
        }
    }

    /// A new Topic named "plans" with "ship it" typed as its message.
    fn started_topic() -> Runtime<PiluzViewState> {
        let mut rt = runtime(PiluzViewState::demo_rich());
        channel_menu_click(&mut rt, 9, "new-topic");
        rt.click("topic-name");
        type_text(&mut rt, "plans");
        rt.click("composer/body");
        type_text(&mut rt, "ship it");
        rt
    }

    #[test]
    fn typing_goes_on_in_the_message_of_a_new_topic_after_the_emoji_picker() {
        type Leave = fn(&mut Runtime<PiluzViewState>);
        let ways: [(&str, Leave, &str); 5] = [
            (
                "pick",
                |rt| rt.click("emoji-picker/emoji-scroll/emoji-grid/emoji-0"),
                "ship it:tada: aM",
            ),
            ("Return", |rt| press(rt, Key::Enter), "ship it:tada: aM"),
            (
                "Emoji button",
                |rt| rt.click("composer/controls/emoji"),
                "ship itaM",
            ),
            (
                "Close",
                |rt| rt.click("emoji-picker/emoji-header/emoji-close"),
                "ship itaM",
            ),
            ("Escape", |rt| press(rt, Key::Escape), "ship itaM"),
        ];
        for (way, leave, expected) in ways {
            let mut rt = started_topic();
            rt.click("composer/controls/emoji");
            type_text(&mut rt, "tada");
            leave(&mut rt);
            assert!(rt.state.emoji_picker.is_none(), "{way}");
            type_on(&mut rt);
            assert_eq!(body(&rt), expected, "{way}");
            assert_eq!(rt.state.composer.new_topic.text, "plans", "{way}");
        }
    }

    #[test]
    fn typing_goes_on_in_the_composer_after_the_file_picker() {
        for picked in [None, Some(PathBuf::from("/tmp/zune-test/report.pdf"))] {
            let mut rt = runtime(PiluzViewState::demo_rich());
            rt.click("composer/controls/attach");
            assert!(rt.resolve_file_dialog(picked).is_ok());
            type_on(&mut rt);
            assert_eq!(body(&rt), "aM");
        }

        // A dialog that is not modal lets the user move on. Their focus stays where it is.
        let mut rt = runtime(PiluzViewState::demo_rich());
        rt.click("composer/controls/attach");
        rt.click("search-input");
        assert!(rt.resolve_file_dialog(None).is_ok());
        type_on(&mut rt);
        assert_eq!(rt.state.search.text, "aM");
        assert_eq!(body(&rt), "");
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
        rt.click("emoji-picker/emoji-scroll/emoji-grid/emoji-0");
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
        rt.click("emoji-picker/emoji-scroll/emoji-grid/emoji-0");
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
        live.input(ModelInput::Response {
            account: account(),
            response: AccountResponse::RawMessageLoaded {
                message_id: MessageId(105),
                result: Ok("/todo M1 launch checklist".to_owned()),
            },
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
            crate::intent::test_support::ui_actions(&live.rt.state)
                .last()
                .cloned(),
            Some(UiAction::UpdateEditContent(DraftText(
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
        live.input(ModelInput::Response {
            account: account(),
            response: AccountResponse::EditMessageFinished {
                message_id: MessageId(105),
                result: Err("Your organization has turned off message editing.".to_owned()),
            },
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

    fn load_edit(live: &mut Live, text: &str) {
        live.input(ModelInput::Response {
            account: account(),
            response: AccountResponse::RawMessageLoaded {
                message_id: MessageId(105),
                result: Ok(text.to_owned()),
            },
        });
    }

    /// What `app`'s poll does once the edit box has opened.
    fn focus_edit_input(live: &mut Live) {
        live.rt.update(|s, tx| {
            if s.take_frame_commands().focus_edit_input {
                tx.focus_when_shown("edit-input", false);
            }
        });
        frames(&mut live.rt, 2);
    }

    #[test]
    fn typing_right_after_edit_lands_at_the_end_of_the_message() {
        // The text is there on the next frame: the button's own focus request is enough.
        let mut live = Live::new(demo_app_state());
        live.rt.click("m105/meta/actions/edit");
        assert_eq!(
            take_actions(&mut live.rt),
            [UiAction::BeginEditMessage(MessageId(105))]
        );
        live.change(|acct| {
            acct.editing = Some(EditMessageState {
                message_id: MessageId(105),
                loading: false,
                loaded: true,
                saving: false,
                content: DraftText("lunch at noon".to_owned()),
                error: None,
            });
        });
        type_text(&mut live.rt, " (edited)");
        assert_eq!(live.rt.state.edit_box.text.text, "lunch at noon (edited)");
        assert!(
            take_actions(&mut live.rt)
                .iter()
                .all(|a| matches!(a, UiAction::UpdateEditContent(_)))
        );
    }

    #[test]
    fn typing_while_the_edit_box_loads_does_nothing_and_then_edits() {
        let mut live = Live::new(demo_app_state());
        let view = live.rt.state.active_view.clone();
        live.rt.click("m105/meta/actions/edit");
        live.apply_actions();
        assert!(live.rt.state.edit_box.loading);
        assert!(
            !live.rt.state.take_frame_commands().focus_edit_input,
            "nothing to focus"
        );
        type_text(&mut live.rt, "ia*@jk/rcM?");
        assert!(crate::intent::test_support::ui_actions(&live.rt.state).is_empty());
        assert_eq!(live.rt.state.selected_message_index, None);
        assert!(!live.rt.state.is_shortcuts_help_open());
        assert!(!live.rt.state.search.focused && !live.rt.state.composer.body.focused);
        assert!(matches!(
            live.rt.state.composer.mode,
            Some(ComposerMode::Reply(_))
        ));

        load_edit(&mut live, "/todo ñandú");
        focus_edit_input(&mut live);
        type_text(&mut live.rt, " (edited)");
        assert_eq!(live.rt.state.edit_box.text.text, "/todo ñandú (edited)");
        live.apply_actions();
        assert_eq!(live.rt.state.active_view, view);
        assert!(
            !live.rt.state.take_frame_commands().focus_edit_input,
            "asked for once"
        );
    }

    #[test]
    fn escape_cancels_an_edit_unless_another_field_has_focus() {
        let mut live = Live::new(demo_app_state());
        // While the text loads.
        live.rt.click("m105/meta/actions/edit");
        live.apply_actions();
        press(&mut live.rt, Key::Escape);
        assert_eq!(live.apply_actions(), [UiAction::CancelEditMessage]);
        assert!(live.rt.state.edit_box.message_id.is_none());

        // With the edit box focused, and only after the emoji picker has closed.
        live.rt.click("m105/meta/actions/edit");
        live.apply_actions();
        load_edit(&mut live, "draft");
        focus_edit_input(&mut live);
        live.rt.state.open_emoji_picker(EmojiPickerTarget::Composer);
        press(&mut live.rt, Key::Escape);
        assert!(live.rt.state.emoji_picker.is_none());
        assert!(crate::intent::test_support::ui_actions(&live.rt.state).is_empty());

        // From the composer it leaves the edit alone.
        live.rt.click("composer/body");
        press(&mut live.rt, Key::Escape);
        assert!(crate::intent::test_support::ui_actions(&live.rt.state).is_empty());
        live.rt.click("m105/edit/edit-input");
        press(&mut live.rt, Key::Escape);
        assert_eq!(live.apply_actions(), [UiAction::CancelEditMessage]);
    }

    #[test]
    fn a_message_that_does_not_load_cannot_be_edited_or_saved() {
        let mut live = Live::new(demo_app_state());
        live.rt.click("m105/meta/actions/edit");
        live.apply_actions();
        live.input(ModelInput::Response {
            account: account(),
            response: AccountResponse::RawMessageLoaded {
                message_id: MessageId(105),
                result: Err("Invalid message(s)".to_owned()),
            },
        });
        assert_eq!(
            live.text("m105/edit/edit-error").as_deref(),
            Some("Invalid message(s)")
        );
        assert!(live.rt.find("edit-input").is_none(), "no empty field");
        assert!(live.rt.find("edit-actions/save").is_none());
        assert!(!live.rt.state.take_frame_commands().focus_edit_input);

        type_text(&mut live.rt, "typo");
        press(&mut live.rt, Key::Enter);
        // Return presses the Edit button again, which still has focus.
        assert_eq!(
            take_actions(&mut live.rt),
            [UiAction::BeginEditMessage(MessageId(105))]
        );
        // Even a save that reaches the model does nothing.
        for action in [
            UiAction::UpdateEditContent(DraftText("typo".to_owned())),
            UiAction::SaveEditMessage,
        ] {
            live.rt.state.push_action(action);
        }
        let editing = |live: &Live| match &live.app.accounts[0].editing {
            Some(e) => (e.saving, e.content.0.clone()),
            None => panic!("the edit is open"),
        };
        for action in take_actions(&mut live.rt) {
            let fx = reduce(&mut live.app, ModelInput::Ui(action));
            assert!(
                !fx.iter().any(|e| matches!(
                    e,
                    zmodel::Effect::Request {
                        request: AccountRequest::EditMessage { .. },
                        ..
                    }
                )),
                "{fx:?}"
            );
        }
        assert_eq!(editing(&live), (false, String::new()));
        live.sync();

        live.rt.click("m105/edit/edit-actions/cancel");
        assert_eq!(live.apply_actions(), [UiAction::CancelEditMessage]);

        // Edit again, and this time the text arrives.
        live.rt.click("m105/meta/actions/edit");
        live.apply_actions();
        load_edit(&mut live, "the original");
        focus_edit_input(&mut live);
        type_text(&mut live.rt, "!");
        assert_eq!(live.rt.state.edit_box.text.text, "the original!");
    }

    #[test]
    fn an_edit_that_failed_before_it_was_shown_asks_for_no_focus() {
        // Offline the load fails in the same turn, and switching back to an Organization shows
        // an edit that failed earlier.
        let mut app = demo_app_state();
        let mut edit = EditMessageState {
            message_id: MessageId(105),
            loading: false,
            loaded: false,
            saving: false,
            content: DraftText::default(),
            error: Some("Offline.".to_owned()),
        };
        app.accounts[0].editing = Some(edit.clone());
        assert!(
            !PiluzViewState::from_app_state(&app)
                .take_frame_commands()
                .focus_edit_input
        );
        // A refused save keeps the text, and coming back to it takes no focus either.
        edit.loaded = true;
        edit.content = DraftText("draft".to_owned());
        app.accounts[0].editing = Some(edit.clone());
        assert!(
            !PiluzViewState::from_app_state(&app)
                .take_frame_commands()
                .focus_edit_input
        );
        edit.error = None;
        app.accounts[0].editing = Some(edit);
        assert!(
            PiluzViewState::from_app_state(&app)
                .take_frame_commands()
                .focus_edit_input
        );
    }

    #[test]
    fn escape_takes_back_a_delete_question_before_it_cancels_an_edit() {
        let mut live = Live::new(demo_app_state());
        live.rt.click("m105/meta/actions/edit");
        live.apply_actions();
        load_edit(&mut live, "draft");
        live.rt.click("m105/meta/actions/delete");
        assert!(live.rt.find("m105/confirm").is_some());
        press(&mut live.rt, Key::Escape);
        assert_eq!(live.rt.state.confirm_delete, None);
        frames(&mut live.rt, 30);
        assert!(live.rt.find("m105/confirm").is_none());
        assert!(
            crate::intent::test_support::ui_actions(&live.rt.state).is_empty(),
            "the edit is open"
        );
        press(&mut live.rt, Key::Escape);
        assert_eq!(live.apply_actions(), [UiAction::CancelEditMessage]);
    }

    #[test]
    fn an_edit_left_open_in_another_view_does_not_block_shortcuts() {
        let mut live = Live::new(demo_app_state());
        live.rt.click("m105/meta/actions/edit");
        live.apply_actions();
        live.rt.click("view-unread");
        live.apply_actions();
        assert!(live.rt.state.edit_box.message_id.is_some());
        type_text(&mut live.rt, "a");
        assert_eq!(
            take_actions(&mut live.rt),
            [UiAction::OpenView(zmodel::ActiveView::CombinedFeed)]
        );
    }

    #[test]
    fn edit_box_is_read_only_while_saving_then_retries() {
        let mut live = Live::new(demo_app_state());
        live.rt.click("m105/meta/actions/edit");
        live.apply_actions();
        live.input(ModelInput::Response {
            account: account(),
            response: AccountResponse::RawMessageLoaded {
                message_id: MessageId(105),
                result: Ok("draft one".to_owned()),
            },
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
        assert!(
            crate::intent::test_support::ui_actions(&live.rt.state).is_empty(),
            "nothing queued"
        );
        let mut detached = live.rt.state.clone();
        detached.edit_box.text.replace_text("changed during save");
        detached.collect_composer_edits();
        assert!(
            crate::intent::test_support::ui_actions(&detached).is_empty(),
            "no UpdateEditContent while saving"
        );

        // The save fails; the box unlocks with the model's content and can be saved again.
        live.input(ModelInput::Response {
            account: account(),
            response: AccountResponse::EditMessageFinished {
                message_id: MessageId(105),
                result: Err("The time limit for editing this message has passed.".to_owned()),
            },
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
            loaded: true,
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
        view.open_spoilers.insert((MessageId(103), 0));
        view.composer.attach_error = Some("No file dialog".to_owned());
        view.insert_media("https://x.test/a.png".to_owned(), rune::Pixels::new(), 0);
        let v0 = view.messages_version;

        // Same ChannelId, Topic, messages, and edited message ID in both Organizations.
        app.active_account = Some(AccountId("other".to_owned()));
        view.sync_from_app_state(&app);
        assert!(view.emoji_picker.is_none());
        assert_eq!(view.confirm_delete, None);
        assert!(view.composer.attach_error.is_none());
        assert!(view.media.is_empty());
        assert!(view.open_spoilers.is_empty());
        assert!(view.messages_version > v0, "rows drop the confirmation");
        assert_eq!(view.edit_box.text.text, "other edit");
        assert_eq!(view.edit_box.last_emitted_edit, "other edit");
        assert_eq!(view.composer.body.text, "other draft");
        view.collect_composer_edits();
        assert!(
            crate::intent::test_support::ui_actions(&view).is_empty(),
            "the switch is not an edit"
        );

        // No active Organization: the same state clears, and the edit box closes.
        view.open_emoji_picker(EmojiPickerTarget::Composer);
        view.confirm_delete = Some(MessageId(104));
        view.open_spoilers.insert((MessageId(103), 0));
        view.composer.attach_error = Some("No file dialog".to_owned());
        app.active_account = None;
        view.sync_from_app_state(&app);
        assert!(view.emoji_picker.is_none());
        assert_eq!(view.confirm_delete, None);
        assert!(view.composer.attach_error.is_none());
        assert!(view.open_spoilers.is_empty());
        assert!(view.edit_box.message_id.is_none());
        let v1 = view.messages_version;
        view.sync_from_app_state(&app);
        assert_eq!(view.messages_version, v1, "a repeat sync changes nothing");
    }

    #[test]
    fn open_spoilers_close_when_the_rows_of_two_organizations_are_the_same() {
        let mut app = demo_app_state();
        let mut other = app.accounts[0].clone();
        other.id = AccountId("other".to_owned());
        app.accounts.push(other);
        let mut view = PiluzViewState::from_app_state(&app);
        view.open_spoilers.insert((MessageId(103), 0));
        let v0 = view.messages_version;
        app.active_account = Some(AccountId("other".to_owned()));
        view.sync_from_app_state(&app);
        assert!(view.open_spoilers.is_empty());
        assert_ne!(view.messages_version, v0, "mounted rows redraw");
    }

    #[test]
    fn collapsing_a_channel_leaves_the_same_id_in_another_organization_open() {
        let mut app = demo_app_state();
        let other_id = AccountId("other".to_owned());
        let mut other = app.accounts[0].clone();
        other.id = other_id.clone();
        app.accounts.push(other);
        let mut live = Live::new(app);
        let topic = "channel-9/topic-0";

        live.rt.click("channel-9/header/toggle");
        assert!(live.rt.find(topic).is_none());

        live.app.active_account = Some(other_id.clone());
        live.sync();
        assert!(live.rt.find(topic).is_some(), "other shows its Topics");
        assert!(live.rt.state.sidebar.channels.iter().all(|c| c.expanded));
        live.rt.click("channel-3/header/toggle");

        live.app.active_account = Some(account());
        live.sync();
        assert!(live.rt.find(topic).is_none(), "demo stays collapsed");
        assert!(live.rt.find("channel-3/topic-0").is_some());
        let collapsed = |id: &AccountId, channel: u64| {
            live.rt.state.is_channel_collapsed(id, ChannelId(channel))
        };
        assert!(collapsed(&account(), 9) && !collapsed(&account(), 3));
        assert!(collapsed(&other_id, 3) && !collapsed(&other_id, 9));
    }

    #[test]
    fn a_message_deleted_elsewhere_takes_its_delete_question_along() {
        let mut live = Live::new(demo_app_state());
        live.rt.click("m105/meta/actions/delete");
        live.change(|acct| {
            acct.messages.remove(MessageId(101));
        });
        assert_eq!(
            live.rt.state.confirm_delete,
            Some(MessageId(105)),
            "another message going does not matter"
        );
        live.change(|acct| {
            acct.messages.remove(MessageId(105));
        });
        assert_eq!(live.rt.state.confirm_delete, None);
        // Escape does what it would have done without the question.
        live.rt.state.search.replace_text("roadmap");
        press(&mut live.rt, Key::Escape);
        assert_eq!(live.rt.state.search.text, "");
    }

    #[test]
    fn sidebar_rows_leave_new_topic_mode() {
        let mut rt = runtime(PiluzViewState::demo_rich());
        channel_menu_click(&mut rt, 9, "new-topic");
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

        channel_menu_click(&mut rt, 9, "new-topic");
        rt.click("person-8");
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
        assert!(
            crate::intent::test_support::ui_actions(&rt.state).is_empty(),
            "nothing deleted yet"
        );

        rt.click("m105/confirm/cancel-delete");
        assert_eq!(rt.state.confirm_delete, None);
        assert!(rt.find("m105/confirm").is_none());
        assert!(crate::intent::test_support::ui_actions(&rt.state).is_empty());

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
        channel_menu_click(&mut live.rt, 9, "new-topic");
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
            crate::intent::test_support::ui_actions(&live.rt.state)
                .last()
                .cloned(),
            Some(UiAction::SetNewTopicName {
                channel_id: ChannelId(9),
                topic: "launch".to_owned(),
            })
        );
        live.rt.click("composer/body");
        type_text(&mut live.rt, "kickoff");
        press_send(&mut live.rt);
        let key = DraftKey::NewTopic {
            channel_id: ChannelId(9),
        };
        let actions = live.apply_actions();
        assert!(actions.contains(&UiAction::EditDraft {
            key: key.clone(),
            text: DraftText("kickoff".to_owned()),
        }));
        assert_eq!(actions.last(), Some(&UiAction::SendDraft(key.clone())));
        assert!(live.app.accounts[0].send_state.is_sending());
        assert!(live.app.accounts[0].new_topic_names.is_empty());
        assert_eq!(body(&live.rt), "");
        assert_eq!(live.rt.state.composer.new_topic.text, "");
        let launch = ConversationKey::channel_topic(ChannelId(9), "launch");
        assert_eq!(
            live.rt.state.composer.mode,
            Some(ComposerMode::Reply(launch.clone()))
        );
        assert_eq!(live.rt.state.conversation.key, Some(launch.clone()));
        assert!(live.rt.find("composer/new-topic-row").is_none());
        assert!(live.rt.find("empty-state").is_none());
        assert_eq!(echoes(&live), [("kickoff", &OutboxStatus::Sending)]);

        // Cancel returns to replying, and a Conversation switch resets the mode too.
        channel_menu_click(&mut live.rt, 9, "new-topic");
        live.rt.click("composer/new-topic-row/leave-new-topic");
        assert_eq!(
            live.rt.state.composer.mode,
            Some(ComposerMode::Reply(launch))
        );
        channel_menu_click(&mut live.rt, 9, "new-topic");
        let dm = ConversationKey::direct_message([super::ME, super::IAGO]);
        live.change(|acct| acct.active_conversation = Some(dm.clone()));
        assert_eq!(live.rt.state.composer.mode, Some(ComposerMode::Reply(dm)));
        assert!(live.rt.find("composer/new-topic-row").is_none());
    }

    /// Sends "kickoff" as the first message of the Topic `name` in Channel 9.
    fn send_new_topic(live: &mut Live, channel: ChannelId, name: &str) {
        live.rt
            .state
            .enter_new_topic(channel, "a channel".to_owned());
        live.rt.state.composer.new_topic.replace_text(name);
        live.rt.state.composer.body.replace_text("kickoff");
        live.rt.state.submit_draft();
        live.apply_actions();
    }

    /// Answers the request that is running.
    fn finish_send(live: &mut Live, result: Result<u64, SendFailure>) {
        let outbox = &live.app.accounts[0].outbox;
        let running = outbox
            .iter()
            .find(|e| matches!(e.state, OutboxState::Sending { .. }));
        let Some(local_id) = running.map(|e| e.local_id.clone()) else {
            panic!("nothing is being sent: {outbox:?}");
        };
        live.input(ModelInput::Response {
            account: account(),
            response: AccountResponse::SendFinished {
                local_id,
                result: result.map(MessageId),
            },
        });
    }

    /// The text and the status of every message on its way that the list shows.
    fn echoes(live: &Live) -> Vec<(&str, &OutboxStatus)> {
        let rows = &live.rt.state.conversation.outbox;
        rows.iter().map(|r| (r.text.as_str(), &r.status)).collect()
    }

    /// Types `text` into the composer and sends it.
    fn submit(live: &mut Live, text: &str) {
        live.rt.click("composer/body");
        type_text(&mut live.rt, text);
        press_send(&mut live.rt);
        live.apply_actions();
        frames(&mut live.rt, 2);
    }

    /// Hands the queued actions to the model without showing the result.
    fn reduce_pending(live: &mut Live) {
        for action in crate::intent::test_support::drain_ui_actions(&mut live.rt.state) {
            reduce(&mut live.app, ModelInput::Ui(action));
        }
    }

    /// The path of the row of message `i` on its way.
    fn echo_path(live: &Live, i: usize, part: &str) -> String {
        let id = &live.rt.state.conversation.outbox[i].local_id;
        format!("echo-{id}/{part}")
    }

    #[test]
    fn a_submitted_message_is_the_last_row_until_the_server_has_it() {
        let mut live = Live::new(demo_app_state());
        submit(&mut live, "hello **you**");
        assert_eq!(echoes(&live), [("hello **you**", &OutboxStatus::Sending)]);
        let text = echo_path(&live, 0, "body");
        assert_eq!(live.text(&text).as_deref(), Some("hello **you**"));
        let status = echo_path(&live, 0, "delivery/status/text");
        assert_eq!(live.text(&status).as_deref(), Some("Sending..."));
        for button in ["delivery/retry", "delivery/cancel"] {
            assert!(live.rt.find(&echo_path(&live, 0, button)).is_none());
        }
        let last = live.rt.state.conversation.messages.last().map(|m| m.id);
        let last = last.unwrap_or(MessageId(0));
        let y = |live: &Live, path: &str| live.rt.find(path).map(|(_, y)| y);
        assert!(y(&live, &text) > y(&live, &format!("m{}", last.0)));

        // The row stays, without a status, until the message is there.
        finish_send(&mut live, Ok(900));
        assert_eq!(echoes(&live), [("hello **you**", &OutboxStatus::Sent)]);
        frames(&mut live.rt, 2);
        assert!(live.rt.find(&echo_path(&live, 0, "delivery")).is_none());
        live.change(|acct| {
            let Some(mut message) = acct.messages.iter().last().cloned() else {
                return;
            };
            message.id = MessageId(900);
            let mut messages: Vec<_> = acct.messages.iter().cloned().collect();
            messages.push(message);
            acct.messages.finish_resync(messages, true);
        });
        live.input(ModelInput::Tick {
            now_ms: 1,
            unix_secs: 1,
        });
        assert_eq!(echoes(&live), []);
        assert!(live.rt.find("m900").is_some());
    }

    #[test]
    fn messages_written_offline_are_queued_and_can_be_taken_back() {
        let mut live = Live::new(demo_app_state());
        live.change(|acct| acct.connection = ConnectionState::Offline);
        submit(&mut live, "first");
        submit(&mut live, "second");
        assert_eq!(
            echoes(&live),
            [
                ("first", &OutboxStatus::Queued),
                ("second", &OutboxStatus::Queued)
            ]
        );
        let status = echo_path(&live, 1, "delivery/status/text");
        assert_eq!(live.text(&status).as_deref(), Some("Queued (offline)"));
        assert!(
            live.rt
                .find(&echo_path(&live, 1, "delivery/retry"))
                .is_none(),
            "there is nothing to retry yet"
        );

        let cancel = echo_path(&live, 1, "delivery/cancel");
        let labels: Vec<_> = live.rt.elements().into_iter().map(|e| e.label).collect();
        assert!(labels.contains(&Some("Cancel, second".to_owned())));
        live.rt.click(&cancel);
        live.apply_actions();
        assert_eq!(echoes(&live), [("first", &OutboxStatus::Queued)]);
        assert_eq!(body(&live.rt), "second");
    }

    fn button_labels(live: &Live) -> Vec<String> {
        let elements = live.rt.elements().into_iter();
        elements
            .filter(|e| !e.exiting && e.role == "button")
            .filter_map(|e| e.label)
            .collect()
    }

    fn marked_unsent(live: &Live) -> Vec<String> {
        let mut labels = button_labels(live);
        labels.retain(|label| label.ends_with(", not sent"));
        labels
    }

    fn go_to(live: &mut Live, conversation: ConversationKey) {
        live.input(ModelInput::Ui(UiAction::OpenConversation(conversation)));
        frames(&mut live.rt, 2);
    }

    #[test]
    fn a_new_topic_started_offline_stays_in_the_sidebar_until_it_is_delivered() {
        let mut live = Live::new(demo_app_state());
        live.change(|acct| acct.connection = ConnectionState::Offline);
        send_new_topic(&mut live, ChannelId(9), "launch");
        go_to(
            &mut live,
            ConversationKey::direct_message([super::ME, super::IAGO]),
        );
        assert_eq!(marked_unsent(&live), ["launch, not sent"]);

        let header = "channel-9/header/toggle";
        live.rt.click(header);
        frames(&mut live.rt, 2);
        let marked = marked_unsent(&live);
        assert!(
            matches!(&marked[..], [channel] if channel.starts_with('#')),
            "a collapsed Channel has the mark of its Topic: {marked:?}"
        );
        live.rt.click(header);
        live.change(|acct| {
            if let Some(channel) = acct.channels.get_mut(&ChannelId(9)) {
                channel.muted = true;
            }
        });
        let marked = marked_unsent(&live);
        assert!(
            matches!(&marked[..], [fold] if fold.starts_with("Muted channels")),
            "{marked:?}"
        );
        live.change(|acct| {
            if let Some(channel) = acct.channels.get_mut(&ChannelId(9)) {
                channel.muted = false;
            }
        });

        live.change(|acct| {
            acct.connection = ConnectionState::Connected;
            for entry in &mut acct.outbox {
                entry.state = OutboxState::Sending { first: true };
            }
        });
        assert!(marked_unsent(&live).is_empty());
        assert!(button_labels(&live).contains(&"launch".to_owned()));

        let error = "HTTP 400 (BAD_REQUEST)".to_owned();
        finish_send(&mut live, Err(SendFailure::Refused { error }));
        assert_eq!(marked_unsent(&live), ["launch, not sent"]);
        let id = live.app.accounts[0].outbox[0].local_id.clone();
        live.input(ModelInput::Ui(UiAction::RetryOutboxEntry(id)));
        finish_send(&mut live, Ok(900));
        assert!(marked_unsent(&live).is_empty());
        let launch = button_labels(&live);
        assert_eq!(launch.iter().filter(|label| *label == "launch").count(), 1);
    }

    #[test]
    fn an_old_topic_with_an_unsent_message_is_listed_past_the_newest_ones() {
        let mut live = Live::new(demo_app_state());
        live.change(|acct| {
            let names = (0..60).map(|i| format!("topic {i}"));
            let topics = names.zip(0..).map(|(name, i)| zmodel::TopicSummary {
                name,
                max_message_id: MessageId(100_000 - i),
            });
            acct.apply_topics(ChannelId(9), topics.collect());
            acct.connection = ConnectionState::Offline;
        });
        go_to(
            &mut live,
            ConversationKey::channel_topic(ChannelId(9), "topic 55"),
        );
        submit(&mut live, "late answer");
        go_to(
            &mut live,
            ConversationKey::channel_topic(ChannelId(9), "topic 0"),
        );
        assert_eq!(marked_unsent(&live), ["topic 55, not sent"]);
    }

    #[test]
    fn a_first_direct_message_written_offline_is_in_the_inbox_and_marks_it() {
        let mut live = Live::new(demo_app_state());
        live.change(|acct| {
            acct.connection = ConnectionState::Offline;
            acct.dm_conversations.clear();
        });
        let dm = ConversationKey::direct_message([super::ME, super::IAGO]);
        go_to(&mut live, dm.clone());
        submit(&mut live, "are you there?");
        live.input(ModelInput::Ui(UiAction::OpenView(
            zmodel::ActiveView::Inbox { selected: None },
        )));
        frames(&mut live.rt, 2);
        let marked = marked_unsent(&live);
        assert!(
            marked.iter().any(|label| label.starts_with("Inbox")),
            "{marked:?}"
        );
        let rows: Vec<_> = live.rt.state.dm_inbox_rows().map(|dm| &dm.key).collect();
        assert_eq!(rows, [&dm]);
        assert_eq!(
            marked.len(),
            3,
            "the Inbox, its row, the person: {marked:?}"
        );
    }

    #[test]
    fn a_failed_message_says_why_and_offers_retry_and_cancel() {
        let mut live = Live::new(demo_app_state());
        submit(&mut live, "too long");
        let error = "HTTP 400 (BAD_REQUEST)".to_owned();
        finish_send(&mut live, Err(SendFailure::Refused { error }));
        frames(&mut live.rt, 2);
        let status = echo_path(&live, 0, "delivery/status/text");
        assert_eq!(
            live.text(&status).as_deref(),
            Some("Not sent: HTTP 400 (BAD_REQUEST)")
        );
        assert!(
            live.rt
                .find(&echo_path(&live, 0, "delivery/cancel"))
                .is_some()
        );
        live.rt.click(&echo_path(&live, 0, "delivery/retry"));
        let id = live.rt.state.conversation.outbox[0].local_id.clone();
        assert_eq!(live.apply_actions(), [UiAction::RetryOutboxEntry(id)]);
        assert_eq!(echoes(&live), [("too long", &OutboxStatus::Sending)]);
    }

    #[test]
    fn submitting_goes_back_to_the_end_of_the_list() {
        let mut live = Live::new(demo_app_state());
        let epoch = live.rt.state.list_epoch;
        let rows = 1 + live.rt.state.conversation.messages.len();
        for (last_visible, starts_over) in [(rows, false), (2, true)] {
            live.rt.state.composer.body.replace_text("hello");
            live.rt.state.submit_draft();
            live.rt.state.record_visible_rows(VisibleRows {
                overlapping: 1..last_visible,
                fully_visible: 1..last_visible,
            });
            reduce_pending(&mut live);
            live.sync();
            assert_eq!(live.rt.state.list_epoch != epoch, starts_over);
        }
        frames(&mut live.rt, 2);
        assert!(live.rt.find(&echo_path(&live, 1, "body")).is_some());
    }

    #[test]
    fn a_new_topic_that_was_open_already_still_leaves_new_topic_mode() {
        let mut live = Live::new(demo_app_state());
        for id in [501, 502] {
            send_new_topic(&mut live, GENERAL, "m1 DEMO");
            finish_send(&mut live, Ok(id));
            assert_eq!(
                live.rt.state.composer.mode,
                Some(ComposerMode::Reply(open()))
            );
            assert_eq!(live.rt.state.conversation.key, Some(open()));
            assert_eq!(body(&live.rt), "");
            assert!(live.rt.find("composer/new-topic-row").is_none());
        }

        // Only a send does that: the next sync leaves a new Topic alone.
        live.rt.state.enter_new_topic(GENERAL, "general".to_owned());
        live.sync();
        assert!(matches!(
            live.rt.state.composer.mode,
            Some(ComposerMode::NewTopic { .. })
        ));
    }

    #[test]
    fn a_new_topic_that_cannot_be_submitted_keeps_its_mode_and_text() {
        let mut live = Live::new(demo_app_state());
        // Older servers have no Topic without a name.
        live.change(|acct| acct.feature_level = 333);
        send_new_topic(&mut live, ChannelId(9), "");
        assert!(matches!(
            live.rt.state.composer.mode,
            Some(ComposerMode::NewTopic { .. })
        ));
        assert_eq!(live.rt.state.conversation.key, Some(open()));
        assert_eq!(body(&live.rt), "kickoff");
        assert_eq!(echoes(&live), []);
        assert_eq!(
            live.text("send-error/text").as_deref(),
            Some("Enter a topic name.")
        );

        live.rt.click("composer/new-topic-row/topic-name");
        type_text(&mut live.rt, "launch");
        live.rt.click("composer/send-error/retry");
        let key = DraftKey::NewTopic {
            channel_id: ChannelId(9),
        };
        assert_eq!(live.apply_actions().last(), Some(&UiAction::RetrySend(key)));
        assert!(live.app.accounts[0].send_state.is_sending());
        assert!(live.rt.find("send-error").is_none());
    }

    #[test]
    fn a_new_topic_expands_its_collapsed_channel_and_is_highlighted() {
        let mut live = Live::new(demo_app_state());
        live.rt.click("channel-9/header/toggle");
        live.rt.click("channel-3/header/toggle");
        let collapsed = |live: &Live, id| {
            let v = &live.rt.state;
            v.is_channel_collapsed(&account(), ChannelId(id))
        };
        assert!(collapsed(&live, 9) && collapsed(&live, 3));
        send_new_topic(&mut live, ChannelId(9), "launch");
        assert!(!collapsed(&live, 9) && collapsed(&live, 3));
        finish_send(&mut live, Ok(501));
        assert!(!collapsed(&live, 9) && collapsed(&live, 3));

        let channels = &live.rt.state.sidebar.channels;
        let Some(design) = channels.iter().find(|c| c.id == ChannelId(9)) else {
            panic!("no Channel 9");
        };
        assert!(design.expanded);
        let shown: Vec<_> = design
            .topics
            .iter()
            .map(|t| (t.name.as_str(), t.active))
            .collect();
        assert_eq!(shown.first(), Some(&("launch", true)));
        assert_eq!(shown.iter().filter(|(_, active)| *active).count(), 1);
        assert_eq!(
            live.text("channel-9/topic-0/name").as_deref(),
            Some("launch")
        );

        // The user can collapse it again.
        live.rt.click("channel-9/header/toggle");
        live.sync();
        assert!(collapsed(&live, 9));
    }

    #[test]
    fn a_topic_started_in_another_organization_expands_its_channel_there() {
        let mut app = demo_app_state();
        let mut other = app.accounts[0].clone();
        other.id = AccountId("other".to_owned());
        app.accounts.push(other);
        let mut live = Live::new(app);
        live.rt
            .state
            .collapsed_channels
            .insert(account(), [ChannelId(9)].into());
        // The user switches before the view has shown the new Topic.
        live.rt
            .state
            .enter_new_topic(ChannelId(9), "design".to_owned());
        live.rt.state.composer.new_topic.replace_text("launch");
        live.rt.state.composer.body.replace_text("kickoff");
        live.rt.state.submit_draft();
        reduce_pending(&mut live);
        live.app.active_account = Some(AccountId("other".to_owned()));
        live.sync();
        assert!(!live.rt.state.is_channel_collapsed(&account(), ChannelId(9)));
        assert_eq!(
            live.rt.state.composer.mode,
            Some(ComposerMode::Reply(open())),
            "this Organization's composer is another one"
        );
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
            crate::intent::test_support::ui_actions(&live.rt.state).is_empty(),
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
            crate::intent::test_support::drain_uploads(&mut rt.state),
            [PendingUpload {
                account: account(),
                key: open_key(),
                path: picked,
            }]
        );
        assert!(
            crate::intent::test_support::drain_uploads(&mut rt.state).is_empty(),
            "drained once"
        );

        rt.click("composer/controls/attach");
        assert!(rt.resolve_file_dialog(None).is_ok());
        frames(&mut rt, 2);
        assert!(!rt.state.has_pending_uploads(), "cancel attaches nothing");

        let Some(at) = rt.find("messages") else {
            panic!("message list mounted");
        };
        let dropped = vec![PathBuf::from("/tmp/a.png"), PathBuf::from("/tmp/b.txt")];
        rt.drop_files(dropped.clone(), Some(at));
        frames(&mut rt, 2);
        let uploads = crate::intent::test_support::drain_uploads(&mut rt.state);
        assert_eq!(
            uploads.iter().map(|u| u.path.clone()).collect::<Vec<_>>(),
            dropped
        );
        assert!(
            uploads
                .iter()
                .all(|u| u.key == open_key() && u.account == account())
        );
    }

    /// The demo Organization, active, and "labs" with a Conversation of its own open.
    fn two_organizations() -> Live {
        let mut app = crate::demo_daily_driver_app_state();
        let papers = ConversationKey::channel_topic(ChannelId(4), "papers");
        app.accounts[1].set_active_view(Some(zmodel::ActiveView::Conversation(papers)));
        Live::new(app)
    }

    fn labs() -> AccountId {
        AccountId("labs".to_owned())
    }

    fn switch_to_labs(live: &mut Live) {
        switcher_click(&mut live.rt, &format!("org-switcher-org-{}", labs()));
        assert_eq!(live.apply_actions(), [UiAction::SelectAccount(labs())]);
        assert_ne!(live.rt.state.active_draft_key(), Some(open_key()));
    }

    #[test]
    fn a_file_picked_after_switching_organization_stays_with_the_first_one() {
        let mut live = two_organizations();
        live.rt.click("composer/controls/attach");
        switch_to_labs(&mut live);
        let picked = PathBuf::from("/tmp/zune-test/report.pdf");
        assert!(live.rt.resolve_file_dialog(Some(picked.clone())).is_ok());
        frames(&mut live.rt, 2);
        assert_eq!(
            crate::intent::test_support::drain_uploads(&mut live.rt.state),
            [PendingUpload {
                account: account(),
                key: open_key(),
                path: picked.clone(),
            }]
        );

        // A dropped file belongs to the Organization on screen.
        live.rt.drop_files(vec![picked], live.rt.find("composer"));
        frames(&mut live.rt, 2);
        let uploads = crate::intent::test_support::drain_uploads(&mut live.rt.state);
        assert_eq!(uploads.len(), 1);
        assert_eq!(uploads[0].account, labs());
        assert_eq!(
            Some(&uploads[0].key),
            live.rt.state.active_draft_key().as_ref()
        );
    }

    #[test]
    fn a_file_picker_answer_leaves_another_organizations_error_alone() {
        // The failure belongs to the Organization the picker was opened in.
        let mut live = two_organizations();
        live.rt.click("composer/controls/attach");
        switch_to_labs(&mut live);
        live.rt.refuse_file_dialog("no portal");
        frames(&mut live.rt, 2);
        assert_eq!(live.rt.state.composer.attach_error, None);

        // Nor does cancelling clear what this one shows.
        let mut live = two_organizations();
        live.rt.click("composer/controls/attach");
        switch_to_labs(&mut live);
        live.rt.state.composer.attach_error = Some("labs".to_owned());
        assert!(live.rt.resolve_file_dialog(None).is_ok());
        frames(&mut live.rt, 2);
        assert_eq!(live.rt.state.composer.attach_error.as_deref(), Some("labs"));
    }

    #[test]
    fn a_second_attach_press_waits_for_the_open_file_picker() {
        let mut live = Live::new(demo_app_state());
        live.rt.click("composer/controls/attach");
        live.rt.click("composer/controls/attach");
        frames(&mut live.rt, 2);
        assert!(live.rt.file_dialog().is_some());
        assert_eq!(live.rt.state.composer.attach_error, None);

        // Not even after signing out and in again with the picker still open.
        live.app.active_account = None;
        live.sync();
        live.app.active_account = Some(account());
        live.sync();
        live.rt.click("composer/controls/attach");
        frames(&mut live.rt, 2);
        assert_eq!(live.rt.state.composer.attach_error, None);

        assert!(
            live.rt
                .resolve_file_dialog(Some(PathBuf::from("/tmp/a.png")))
                .is_ok()
        );
        frames(&mut live.rt, 2);
        assert_eq!(
            crate::intent::test_support::drain_uploads(&mut live.rt.state).len(),
            1
        );
        // The answer lets the button work again.
        live.rt.click("composer/controls/attach");
        assert!(live.rt.file_dialog().is_some());
    }

    #[test]
    fn a_file_picker_error_shows_a_localized_message() {
        for (locale, expected) in [
            (
                "en",
                "Could not open the file picker. Drag and drop a file into the window instead.",
            ),
            (
                "es",
                "No se pudo abrir el selector de archivos. Arrastra y suelta un archivo en la \
                 ventana.",
            ),
        ] {
            let mut v = PiluzViewState::demo_rich();
            v.set_locale(locale);
            let mut rt = runtime(v);
            rt.click("composer/controls/attach");
            // What Rune does on a desktop where no dialog can open.
            rt.refuse_file_dialog("no portal");
            frames(&mut rt, 2);
            assert_eq!(rt.state.composer.attach_error.as_deref(), Some(expected));
            assert!(rt.find("attach-error").is_some());

            // A dialog that does open clears the message, even when it is cancelled.
            rt.click("composer/controls/attach");
            assert!(rt.resolve_file_dialog(None).is_ok());
            frames(&mut rt, 2);
            assert_eq!(rt.state.composer.attach_error, None);
        }
    }

    #[test]
    fn status_banners_show_and_act() {
        let mut live = Live::new(demo_app_state());
        assert!(live.rt.find("status-bar/connection").is_none());
        live.change(|acct| {
            acct.send_state = SendState::Failed {
                key: open_key(),
                error: "Message too long".to_owned(),
            };
            acct.write_error = Some(zmodel::WriteError::Other(
                "Could not add the reaction.".to_owned(),
            ));
            acct.connection = ConnectionState::Offline;
        });
        assert!(live.rt.find("status-bar/connection/label").is_some());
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
        assert!(live.rt.find("status-bar/connection").is_none());
    }

    #[test]
    fn a_failed_send_shows_only_in_the_composer_of_its_own_draft() {
        let mut live = Live::new(demo_app_state());
        live.change(|acct| {
            acct.send_state = SendState::Failed {
                key: open_key(),
                error: "Message too long".to_owned(),
            };
        });
        assert!(live.rt.find("send-error/retry").is_some());

        // Starting a new Topic queues no action, so no model sync follows.
        channel_menu_click(&mut live.rt, 9, "new-topic");
        frames(&mut live.rt, 2);
        assert!(live.rt.find("send-error").is_none());
        assert!(crate::intent::test_support::ui_actions(&live.rt.state).is_empty());

        live.rt.click("leave-new-topic");
        frames(&mut live.rt, 2);
        assert!(live.rt.find("send-error").is_some());
        live.rt.click("send-error/retry");
        assert_eq!(
            take_actions(&mut live.rt),
            [UiAction::RetrySend(open_key())]
        );

        // The other way round: the send of a new Topic failed, and the user goes back to replying.
        let new_topic = DraftKey::NewTopic {
            channel_id: ChannelId(9),
        };
        channel_menu_click(&mut live.rt, 9, "new-topic");
        live.change(|acct| {
            acct.send_state = SendState::Failed {
                key: new_topic.clone(),
                error: "Message too long".to_owned(),
            };
        });
        assert!(live.rt.find("send-error").is_some());
        live.rt.click("leave-new-topic");
        frames(&mut live.rt, 2);
        assert!(live.rt.find("send-error").is_none());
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
        app.accounts[0].send_state = SendState::Sending {
            key: open_key(),
            body: "sent".to_owned(),
            to: open(),
        };
        view.sync_composer_from_app_state(&app);
        assert_eq!(view.composer.body.text, "loaded");
        assert_eq!(view.composer.last_emitted_body, "loaded");
        assert!(view.composer.send_state.is_sending());
        assert_eq!(view.conversation.messages, messages, "messages untouched");
        assert_eq!(view.sidebar, sidebar, "sidebar untouched");
        assert_eq!(view.messages_version, v0);

        // Typing that the model has not seen yet survives a full sync without a bump.
        view.composer.body.replace_text("loaded and more");
        view.sync_from_app_state(&app);
        assert_eq!(view.composer.body.text, "loaded and more");
        view.collect_composer_edits();
        assert_eq!(crate::intent::test_support::ui_actions(&view).len(), 1);

        // Signing out of everything empties the composer.
        view.sync_from_app_state(&AppState::default());
        assert!(view.composer.mode.is_none());
        assert_eq!(view.composer.body.text, "");
    }

    #[test]
    fn composer_sync_preserves_new_topic_mode_file_dialog_and_edit_box_version() {
        let mut app = demo_live_app_state();
        let mut view = PiluzViewState::from_app_state(&app);
        view.enter_new_topic(ChannelId(3), "general".to_owned());
        let key = DraftKey::NewTopic {
            channel_id: ChannelId(3),
        };
        let v0 = view.messages_version;
        app.accounts[0]
            .drafts
            .insert(key, DraftText("uploaded body".to_owned()));
        app.accounts[0]
            .new_topic_names
            .insert(ChannelId(3), "Fresh topic".to_owned());
        app.accounts[0].draft_revision += 1;
        view.sync_composer_from_app_state(&app);
        assert!(matches!(
            view.composer.mode,
            Some(ComposerMode::NewTopic {
                channel_id: ChannelId(3),
                ..
            })
        ));
        assert_eq!(view.composer.body.text, "uploaded body");
        assert_eq!(view.composer.new_topic.text, "Fresh topic");
        assert_eq!(view.messages_version, v0);

        let edit = zmodel::EditMessageState {
            message_id: MessageId(101),
            loading: false,
            loaded: true,
            saving: false,
            content: DraftText("new".to_owned()),
            error: None,
        };
        app.accounts[0].editing = Some(edit);
        view.sync_composer_from_app_state(&app);
        let v1 = view.messages_version;
        assert_eq!(v1, v0.wrapping_add(1));
        view.sync_composer_from_app_state(&app);
        assert_eq!(view.messages_version, v1);

        view.composer.file_dialog_open = true;
        view.sync_composer_from_app_state(&AppState::default());
        assert!(view.composer.file_dialog_open);
        assert!(view.composer.mode.is_none());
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
            "channel-actions-3",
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
        view.push_intent(crate::HostIntent::Upload(PendingUpload {
            account: account(),
            key: DraftKey::Conversation(ConversationKey::channel_topic(
                ChannelId(3),
                "secret topic in a key",
            )),
            path: PathBuf::from(SECRET_PATH),
        }));
        view.composer.send_state = SendState::Failed {
            key: open_key(),
            error: format!("could not send {SECRET_DRAFT}"),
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

/// M4: virtual views, search, keyboard shortcuts, stars, mark-read controls, interactive
/// widgets, visible-row tracking, and display math.
mod daily_driver {
    use rune::{Key, KeyEvent, Mods, Runtime, TextEdit, VisibleRows};
    use zmodel::{
        AccountId, ActiveView, AppState, ConversationKey, DraftText, EditMessageState, MessageId,
        ModelInput, UiAction, UserId, VisibilityPolicy, reduce,
    };
    use zrender::{Block, RenderDoc};

    use super::{
        DESIGN, GENERAL, Live, channel_menu_click, frames, open_topic, runtime, scroll_into_view,
        tap,
    };
    use crate::{
        ComposerMode, PiluzViewState, SignInPrompt, SignInReason, demo_daily_driver_app_state,
    };

    fn press(rt: &mut Runtime<PiluzViewState>, key: Key) {
        rt.key(KeyEvent::from(key));
        frames(rt, 1);
    }

    fn press_with(rt: &mut Runtime<PiluzViewState>, key: Key, mods: Mods) {
        rt.key(KeyEvent { key, mods });
        frames(rt, 1);
    }

    fn shift() -> Mods {
        Mods {
            shift: true,
            ..Mods::default()
        }
    }

    /// `Ctrl+c`, which `KeyEvent::is_command` reads as the command chord off macOS.
    fn ctrl(rt: &mut Runtime<PiluzViewState>, c: char) {
        let mods = Mods {
            ctrl: true,
            ..Mods::default()
        };
        press_with(rt, Key::Command(c), mods);
    }

    fn type_text(rt: &mut Runtime<PiluzViewState>, s: &str) {
        for c in s.chars() {
            press(rt, Key::Text(c.to_string()));
        }
    }

    fn take(rt: &mut Runtime<PiluzViewState>) -> Vec<UiAction> {
        crate::intent::test_support::drain_ui_actions(&mut rt.state)
    }

    /// Reduces the queued intents, as `app` does each turn, and re-projects.
    fn apply(live: &mut Live) -> Vec<UiAction> {
        let actions = take(&mut live.rt);
        for a in &actions {
            reduce(&mut live.app, ModelInput::Ui(a.clone()));
        }
        live.sync();
        actions
    }

    fn opens_view(actions: &[UiAction]) -> bool {
        actions
            .iter()
            .any(|a| matches!(a, UiAction::OpenView(_) | UiAction::Search(_)))
    }

    fn labs() -> AccountId {
        AccountId("labs".to_owned())
    }

    fn demo() -> AccountId {
        AccountId("demo".to_owned())
    }

    /// The daily-driver model with the open Topic's newest messages unread.
    fn with_unread_tail(ids: &[u64]) -> AppState {
        let mut app = demo_daily_driver_app_state();
        for id in ids {
            app.accounts[0]
                .unread
                .add_channel_message(MessageId(*id), GENERAL, "M1 demo");
        }
        app
    }

    #[test]
    fn demo_daily_driver_projects_two_orgs_views_and_badges() {
        let view = PiluzViewState::demo_daily_driver();
        assert_eq!(view.organizations.len(), 2);
        assert!(view.organizations.iter().all(|o| o.unread > 0));
        assert_eq!(view.sidebar.starred_count, 2);
        assert_eq!(view.sidebar.mention_count, 1);
        assert_eq!(view.sidebar.unread_count, view.organizations[0].unread);
        assert!(view.auto_mark_read);
        assert_eq!(
            view.active_view,
            Some(ActiveView::Conversation(open_topic()))
        );
        let starred: Vec<u64> = view
            .conversation
            .messages
            .iter()
            .filter(|m| m.starred)
            .map(|m| m.id.0)
            .collect();
        assert_eq!(starred, [104, 107]);
        assert!(
            view.conversation
                .messages
                .iter()
                .all(|m| m.conversation_label == "#general › M1 demo")
        );
        let unread: Vec<&str> = view.unread_rows.iter().map(|r| r.label.as_str()).collect();
        assert!(unread.contains(&"#design › mockups"), "{unread:?}");
        assert!(unread.contains(&"Iago"), "{unread:?}");
        assert!(view.unread_rows.iter().any(|r| r.has_mention));

        let mut rt = runtime(view);
        for key in [
            "org-switcher-trigger/other-unread",
            "view-inbox/unread",
            "view-unread/unread",
            "view-mentions/unread",
            "view-starred/unread",
            "search-input",
            "m107/meta/actions/star",
            "m105/widget/task-0",
            "m105/widget/add-task/input",
        ] {
            assert!(rt.find(key).is_some(), "{key} not drawn");
        }
        assert!(rt.find("view-feed/unread").is_none());
        assert!(rt.find("channels-label").is_some());
        // Starred messages are counted whether read or not.
        assert_eq!(
            rt.find_all_by_role("button", "Starred, 2 messages").len(),
            1
        );
        assert_eq!(rt.find_all_by_role("button", "Mentions, 1 unread").len(), 1);
        assert!(scroll_into_view(&mut rt, "m104/widget/add-option/input"));
    }

    #[test]
    fn views_switch_by_click_and_show_unread_and_feeds() {
        let mut live = Live::new(demo_daily_driver_app_state());
        live.rt.click("view-unread");
        assert_eq!(apply(&mut live), [UiAction::OpenView(ActiveView::Unread)]);
        assert!(live.rt.find("unread-0/open").is_some());
        assert!(live.rt.find("composer").is_none(), "no reply composer");
        assert!(live.rt.find("composer/body").is_none());
        let first = live.rt.state.unread_rows[0].conversation.clone();
        live.rt.click("unread-0/mark-read");
        assert_eq!(
            take(&mut live.rt),
            [UiAction::MarkConversationRead(first.clone())]
        );
        live.rt.click("unread-0/open");
        assert_eq!(take(&mut live.rt), [UiAction::OpenConversation(first)]);

        // Reading everything empties the list.
        live.change(|acct| acct.unread.mark_all_read());
        assert!(live.rt.find("unread-empty").is_some());
        assert_eq!(
            live.text("unread-empty/title").as_deref(),
            Some("All caught up")
        );

        for (key, view) in [
            ("view-starred", ActiveView::Starred),
            ("view-mentions", ActiveView::Mentions),
            ("view-feed", ActiveView::CombinedFeed),
        ] {
            live.rt.click(key);
            assert_eq!(apply(&mut live), [UiAction::OpenView(view.clone())]);
            assert_eq!(live.rt.state.active_view, Some(view));
            assert!(live.rt.find("feed-loading").is_some(), "{key}");
        }
        // The Combined Feed keeps the composer, with nothing to reply to.
        assert!(live.rt.find("composer/placeholder").is_some());

        let page: Vec<_> = demo_daily_driver_app_state().accounts[0]
            .messages
            .iter()
            .cloned()
            .collect();
        live.change(|acct| acct.apply_feed_page(page, false));
        assert!(live.rt.find("feed-loading").is_none());
        assert!(live.rt.find("m107").is_some());
        assert_eq!(
            live.text("m107/conversation-badge/open/text").as_deref(),
            Some("#general › M1 demo")
        );
        tap(&mut live.rt, "m107/conversation-badge/open");
        assert_eq!(
            take(&mut live.rt),
            [UiAction::OpenConversation(open_topic())]
        );
        assert!(live.rt.find("m107/older").is_none());

        live.change(|acct| {
            acct.set_active_view(Some(ActiveView::Search {
                query: "lisbon".to_owned(),
            }));
            acct.search_is_local = true;
        });
        assert!(live.rt.find("search-local").is_some());
        assert!(live.rt.find("composer").is_none());

        live.change(|acct| acct.clear_feed(false));
        assert_eq!(
            live.text("feed-empty/title").as_deref(),
            Some("No messages")
        );
    }

    #[test]
    fn single_key_shortcuts_switch_views_when_no_text_field_has_focus() {
        let mut live = Live::new(demo_daily_driver_app_state());
        for (key, view) in [
            ("i", ActiveView::Inbox { selected: None }),
            ("u", ActiveView::Unread),
            ("a", ActiveView::CombinedFeed),
            ("*", ActiveView::Starred),
            ("@", ActiveView::Mentions),
        ] {
            type_text(&mut live.rt, key);
            assert_eq!(take(&mut live.rt), [UiAction::OpenView(view)], "{key}");
        }

        // `?` toggles the help overlay; Escape closes it too.
        type_text(&mut live.rt, "?");
        assert!(live.rt.state.is_shortcuts_help_open());
        assert!(live.rt.find("shortcuts-help").is_some());
        type_text(&mut live.rt, "?");
        assert!(!live.rt.state.is_shortcuts_help_open());
        frames(&mut live.rt, 30);
        assert!(live.rt.find("shortcuts-help").is_none());
        type_text(&mut live.rt, "?");
        press(&mut live.rt, Key::Escape);
        assert!(!live.rt.state.is_shortcuts_help_open());
        live.rt.state.open_shortcuts_help();
        frames(&mut live.rt, 2);
        live.rt.click("shortcuts-help/header/close");
        assert!(!live.rt.state.is_shortcuts_help_open());
        frames(&mut live.rt, 30);

        // `/` focuses search; typing there stays text, Return searches, Escape leaves.
        type_text(&mut live.rt, "/");
        assert!(live.rt.state.search.focused, "search focused");
        type_text(&mut live.rt, "ia*@jk");
        assert_eq!(live.rt.state.search.text, "ia*@jk");
        assert!(!opens_view(&take(&mut live.rt)));
        assert_eq!(live.rt.state.selected_message_index, None);
        live.rt.state.search.replace_text("is:starred");
        press(&mut live.rt, Key::Enter);
        assert_eq!(
            apply(&mut live),
            [UiAction::Search("is:starred".to_owned())]
        );
        assert_eq!(live.rt.state.search.text, "is:starred");
        assert!(live.rt.find("search/search-clear").is_some());
        press(&mut live.rt, Key::Escape);
        assert_eq!(apply(&mut live), [UiAction::ClearSearch]);
        assert_eq!(live.rt.state.search.text, "");
        assert_eq!(live.rt.state.active_view, Some(ActiveView::Unread));
        // A second Escape unfocuses the empty search field.
        press(&mut live.rt, Key::Escape);
        assert!(!live.rt.state.search.focused);
        type_text(&mut live.rt, "a");
        assert_eq!(
            take(&mut live.rt),
            [UiAction::OpenView(ActiveView::CombinedFeed)]
        );

        // A blank query leaves search; the clear button does too.
        live.rt.click("search-input");
        press(&mut live.rt, Key::Enter);
        assert_eq!(take(&mut live.rt), [UiAction::ClearSearch]);
        type_text(&mut live.rt, "x");
        live.rt.click("search/search-clear");
        assert_eq!(take(&mut live.rt), [UiAction::ClearSearch]);
        assert_eq!(live.rt.state.search.text, "");
    }

    #[test]
    fn failed_fetches_offer_retry_while_connected() {
        let mut app = demo_daily_driver_app_state();
        app.accounts[0].history_error = Some("HTTP 502".to_owned());
        app.accounts[0]
            .topics_errors
            .insert(zmodel::ChannelId(3), "HTTP 502".to_owned());
        app.accounts[0].connection = zmodel::ConnectionState::Connected;
        let mut live = Live::new(app);
        for retry in ["load-error/retry", "topics-error/retry"] {
            live.rt.click(retry);
            assert_eq!(take(&mut live.rt), [UiAction::RetryFailedFetches]);
        }

        // Reconnecting fetches again by itself, and the offline banner says what is wrong.
        live.app.accounts[0].connection = zmodel::ConnectionState::Offline;
        live.sync();
        assert!(live.rt.find("load-error").is_none());
        assert!(live.rt.find("topics-error").is_none());

        live.app.accounts[0].connection = zmodel::ConnectionState::Connected;
        live.sync();
        assert!(live.rt.find("load-error/retry").is_some());
        live.app.accounts[0].history_error = None;
        live.app.accounts[0].topics_errors.clear();
        live.sync();
        assert!(live.rt.find("load-error").is_none());
        assert!(live.rt.find("topics-error").is_none());

        // A feed that never loaded is not called empty.
        let acct = &mut live.app.accounts[0];
        acct.connection = zmodel::ConnectionState::Connected;
        acct.set_active_view(Some(ActiveView::Starred));
        acct.feed_error = Some("HTTP 502".to_owned());
        live.sync();
        assert!(live.rt.find("feed-failed").is_some());
        live.rt.click("load-error/retry");
        assert_eq!(take(&mut live.rt), [UiAction::RetryFailedFetches]);
    }

    #[test]
    fn a_detached_list_offers_a_jump_to_the_latest() {
        let mut live = Live::new(demo_daily_driver_app_state());
        assert!(live.rt.find("jump-to-latest").is_none());
        live.app.accounts[0].detached_from_live = true;
        live.sync();
        live.rt.click("jump-to-latest");
        assert_eq!(take(&mut live.rt), [UiAction::JumpToLatest]);
    }

    #[test]
    fn a_refused_sign_in_opens_the_login_form_with_the_server_filled_in() {
        let mut live = Live::new(demo_daily_driver_app_state());
        let acct = &live.app.accounts[0];
        let (id, realm) = (acct.id.clone(), acct.realm_url.clone());
        let refused = |realm_url: &str| SignInPrompt {
            realm_url: realm_url.to_owned(),
            reason: SignInReason::AuthRejected,
        };
        assert!(live.rt.find("signed-out").is_none());
        // Another Organization's refusal does not show here.
        live.rt.state.shared.sign_in_required.insert(
            AccountId("elsewhere".to_owned()),
            refused("https://b.test/"),
        );
        live.sync();
        assert!(live.rt.find("signed-out").is_none());
        live.rt
            .state
            .shared
            .sign_in_required
            .insert(id, refused(&realm));
        live.sync();
        live.rt.click("signed-out/sign-in-again");
        assert!(live.rt.state.login.open);
        // The field draws the `https://` itself.
        assert_eq!(realm, "https://chat.zune.test/");
        assert_eq!(live.rt.state.login.realm_url.text, "chat.zune.test");
    }

    #[test]
    fn closing_the_emoji_picker_leaves_focus_in_another_field() {
        let mut live = Live::new(demo_daily_driver_app_state());
        live.rt.state.search.replace_text("");
        live.rt.click("composer/controls/emoji");
        live.rt.click("search-input");
        press(&mut live.rt, Key::Escape);
        assert!(live.rt.state.emoji_picker.is_none());
        type_text(&mut live.rt, "kept");
        assert_eq!(live.rt.state.search.text, "kept");
        assert_eq!(live.rt.state.composer.body.text, "");

        // From the picker's own search, the composer gets the focus back.
        live.rt.click("composer/controls/emoji");
        live.rt.click("emoji-picker/emoji-search");
        press(&mut live.rt, Key::Escape);
        assert!(live.rt.state.emoji_picker.is_none());
        type_text(&mut live.rt, "hello");
        assert_eq!(live.rt.state.composer.body.text, "hello");
        assert_eq!(live.rt.state.search.text, "kept");
    }

    #[test]
    fn escape_closes_help_then_emoji_picker_then_autocomplete() {
        let mut live = Live::new(demo_daily_driver_app_state());
        live.rt.click("composer/controls/emoji");
        frames(&mut live.rt, 2);
        assert!(live.rt.state.emoji_picker.is_some());
        type_text(&mut live.rt, "?");
        assert!(
            !live.rt.state.is_shortcuts_help_open(),
            "typed into the emoji search"
        );
        live.rt.state.open_shortcuts_help();
        frames(&mut live.rt, 2);
        press(&mut live.rt, Key::Escape);
        assert!(!live.rt.state.is_shortcuts_help_open());
        assert!(live.rt.state.emoji_picker.is_some(), "one layer per Escape");
        frames(&mut live.rt, 30);
        live.rt.click("emoji-search");
        press(&mut live.rt, Key::Escape);
        assert!(live.rt.state.emoji_picker.is_none());

        live.rt.click("composer/body");
        type_text(&mut live.rt, "@Co");
        assert!(live.rt.state.composer.autocomplete.is_some());
        live.rt.state.search.replace_text("kept");
        press(&mut live.rt, Key::Escape);
        assert!(live.rt.state.composer.autocomplete.is_none());
        assert_eq!(
            live.rt.state.search.text, "kept",
            "search is the last layer"
        );
        press(&mut live.rt, Key::Escape);
        assert_eq!(
            live.rt.state.search.text, "kept",
            "Escape in the composer leaves search alone"
        );
    }

    #[test]
    fn search_text_follows_only_external_query_changes() {
        let mut live = Live::new(demo_daily_driver_app_state());
        live.change(|acct| {
            acct.set_active_view(Some(ActiveView::Search {
                query: "sender:iago".to_owned(),
            }));
        });
        assert_eq!(live.rt.state.search.text, "sender:iago");
        // The user edits the field; re-projecting the same query keeps the edit.
        live.rt.state.search.replace_text("sender:iago topic:x");
        live.sync();
        assert_eq!(live.rt.state.search.text, "sender:iago topic:x");
        live.change(|acct| {
            acct.set_active_view(Some(ActiveView::Search {
                query: "lisbon".to_owned(),
            }));
        });
        assert_eq!(live.rt.state.search.text, "lisbon");
    }

    #[test]
    fn leaving_the_search_results_empties_the_search_field() {
        for view in [
            ActiveView::Unread,
            ActiveView::Mentions,
            ActiveView::Starred,
            ActiveView::Conversation(ConversationKey::channel_topic(DESIGN, "mockups")),
        ] {
            let mut live = Live::new(demo_daily_driver_app_state());
            live.rt.click("search/search-input");
            type_text(&mut live.rt, "dm:me");
            press(&mut live.rt, Key::Enter);
            apply(&mut live);
            assert!(matches!(
                live.rt.state.active_view,
                Some(ActiveView::Search { .. })
            ));
            assert_eq!(live.rt.state.search.text, "dm:me");
            live.change(|acct| acct.set_active_view(Some(view.clone())));
            assert_eq!(live.rt.state.search.text, "", "{view:?}");
            assert!(live.rt.find("search-clear").is_none(), "{view:?}");
        }
    }

    #[test]
    fn a_search_never_submitted_survives_navigation() {
        let mut live = Live::new(demo_daily_driver_app_state());
        live.rt.click("search/search-input");
        type_text(&mut live.rt, "road");
        for view in [ActiveView::Unread, ActiveView::Mentions] {
            live.change(|acct| acct.set_active_view(Some(view)));
            assert_eq!(live.rt.state.search.text, "road");
        }
    }

    #[test]
    fn typing_in_text_fields_never_fires_single_key_shortcuts() {
        let mut live = Live::new(demo_daily_driver_app_state());
        live.rt.click("composer/body");
        type_text(&mut live.rt, "iajk*@?/rcM");
        assert_eq!(live.rt.state.composer.body.text, "iajk*@?/rcM");
        let actions = take(&mut live.rt);
        assert!(
            actions
                .iter()
                .all(|a| matches!(a, UiAction::EditDraft { .. })),
            "{actions:?}"
        );
        assert_eq!(live.rt.state.selected_message_index, None);
        assert!(!live.rt.state.is_shortcuts_help_open());
        assert!(!live.rt.state.search.focused);
        assert!(matches!(
            live.rt.state.composer.mode,
            Some(ComposerMode::Reply(_))
        ));

        // Ctrl+1 to Ctrl+9 still switch Organizations from the composer.
        ctrl(&mut live.rt, '2');
        assert_eq!(take(&mut live.rt), [UiAction::SelectAccount(labs())]);
        ctrl(&mut live.rt, '1');
        assert_eq!(take(&mut live.rt), [UiAction::SelectAccount(demo())]);
        ctrl(&mut live.rt, '3');
        assert!(take(&mut live.rt).is_empty(), "no third Organization");
        assert_eq!(live.rt.state.composer.body.text, "iajk*@?/rcM");

        // Also while the autocomplete popup owns the key layer.
        live.rt.state.composer.body.replace_text("");
        type_text(&mut live.rt, " @Co");
        assert!(live.rt.state.composer.autocomplete.is_some());
        take(&mut live.rt);
        ctrl(&mut live.rt, '2');
        assert_eq!(take(&mut live.rt), [UiAction::SelectAccount(labs())]);
        // Escape dismisses the popup first and keeps the text.
        press(&mut live.rt, Key::Escape);
        assert!(live.rt.state.composer.autocomplete.is_none());
        assert_eq!(live.rt.state.composer.body.text, " @Co");

        // The search field.
        live.rt.click("search-input");
        type_text(&mut live.rt, "j*");
        assert_eq!(live.rt.state.search.text, "j*");
        assert!(!opens_view(&take(&mut live.rt)));
        ctrl(&mut live.rt, '2');
        assert_eq!(take(&mut live.rt), [UiAction::SelectAccount(labs())]);

        // A poll's "Add option" field.
        assert!(scroll_into_view(
            &mut live.rt,
            "m104/widget/add-option/input"
        ));
        tap(&mut live.rt, "m104/widget/add-option/input");
        type_text(&mut live.rt, "ka");
        assert_eq!(
            live.rt
                .state
                .widget_drafts
                .get(&MessageId(104))
                .map(|d| d.text.as_str()),
            Some("ka")
        );
        assert!(take(&mut live.rt).is_empty());
        assert_eq!(live.rt.state.selected_message_index, None);
    }

    #[test]
    fn j_k_select_messages_and_shift_m_toggles_topic_mute() {
        let mut live = Live::new(demo_daily_driver_app_state());
        let n = live.rt.state.conversation.messages.len();
        let v0 = live.rt.state.messages_version;
        type_text(&mut live.rt, "j");
        let on_screen = live.rt.state.selected_message_index;
        assert!(
            on_screen.is_some_and(|i| i > 0 && i + 1 < n),
            "starts at the first message in view, not at the oldest: {on_screen:?}"
        );
        assert_ne!(live.rt.state.messages_version, v0, "rows redraw the accent");
        press(&mut live.rt, Key::Down);
        assert_eq!(
            live.rt.state.selected_message_index,
            on_screen.map(|i| i + 1)
        );
        type_text(&mut live.rt, &"k".repeat(n));
        press(&mut live.rt, Key::Up);
        assert_eq!(live.rt.state.selected_message_index, Some(0), "clamped");
        for _ in 0..n + 2 {
            type_text(&mut live.rt, "j");
        }
        assert_eq!(live.rt.state.selected_message_index, Some(n - 1));
        live.rt.settle_all();
        frames(&mut live.rt, 2);
        let selected = live
            .rt
            .elements()
            .into_iter()
            .find(|e| !e.exiting && e.path.ends_with("m107"))
            .map(|e| (e.fill, e.border_color));
        assert_eq!(
            selected,
            Some((crate::theme::dark().raised, None)),
            "a tonal fill on the selected row"
        );

        press_with(&mut live.rt, Key::Text("M".to_owned()), shift());
        let mute = UiAction::SetTopicVisibility {
            channel_id: GENERAL,
            topic: "M1 demo".to_owned(),
            policy: VisibilityPolicy::Muted,
        };
        assert_eq!(apply(&mut live), [mute]);
        assert!(live.rt.state.sidebar.channels[0].topics[0].muted);
        press_with(&mut live.rt, Key::Text("M".to_owned()), shift());
        assert_eq!(
            take(&mut live.rt),
            [UiAction::SetTopicVisibility {
                channel_id: GENERAL,
                topic: "M1 demo".to_owned(),
                policy: VisibilityPolicy::None,
            }]
        );

        // Caps Lock turns `m` into `M` with no Shift held.
        type_text(&mut live.rt, "M");
        assert!(take(&mut live.rt).is_empty());

        // `c` starts a new Topic in the open Channel; `r` focuses the composer.
        type_text(&mut live.rt, "c");
        assert!(matches!(
            live.rt.state.composer.mode,
            Some(ComposerMode::NewTopic { channel_id, .. }) if channel_id == GENERAL
        ));
        frames(&mut live.rt, 2);
        assert!(live.rt.state.composer.new_topic.focused);
        live.rt.state.leave_new_topic();
        live.rt.click("conversation-header/heading");
        type_text(&mut live.rt, "r");
        frames(&mut live.rt, 2);
        assert!(live.rt.state.composer.body.focused);

        // In a feed, `r` opens the selected message's Conversation.
        live.rt.click("view-feed");
        apply(&mut live);
        let page: Vec<_> = live.app.accounts[0].messages.iter().cloned().collect();
        let page = if page.is_empty() {
            demo_daily_driver_app_state().accounts[0]
                .messages
                .iter()
                .cloned()
                .collect()
        } else {
            page
        };
        live.change(|acct| acct.apply_feed_page(page, false));
        live.rt.click("conversation-header/heading");
        type_text(&mut live.rt, "jr");
        assert_eq!(
            take(&mut live.rt),
            [UiAction::OpenConversation(open_topic())]
        );
    }

    #[test]
    fn star_and_mark_read_controls_queue_actions() {
        let mut live = Live::new(with_unread_tail(&[107]));
        assert_eq!(live.rt.state.conversation.unread, 1);
        live.rt.click("m107/meta/actions/star");
        assert_eq!(take(&mut live.rt), [UiAction::ToggleStar(MessageId(107))]);
        live.rt.click("m106/meta/actions/star");
        assert_eq!(take(&mut live.rt), [UiAction::ToggleStar(MessageId(106))]);

        channel_menu_click(&mut live.rt, 9, "mark-read");
        assert_eq!(take(&mut live.rt), [UiAction::MarkChannelRead(DESIGN)]);
        assert!(
            !live.rt.state.is_channel_collapsed(&demo(), DESIGN),
            "the header itself was not pressed"
        );

        live.rt.click("conversation-header/mark-read");
        assert_eq!(
            take(&mut live.rt),
            [UiAction::MarkConversationRead(open_topic())]
        );

        // Marking read hides the header button and the Channel's menu item.
        live.change(|acct| acct.unread.mark_all_read());
        assert!(live.rt.find("conversation-header/mark-read").is_none());
        live.rt.click("channel-actions-9");
        frames(&mut live.rt, 2);
        assert!(live.rt.find("channel-menu/new-topic").is_some());
        assert!(live.rt.find("channel-menu/mark-read").is_none());
    }

    #[test]
    fn poll_and_todo_cards_vote_toggle_and_add() {
        let mut live = Live::new(demo_daily_driver_app_state());
        assert!(scroll_into_view(&mut live.rt, "m104/widget/option-1"));
        tap(&mut live.rt, "m104/widget/option-1");
        assert_eq!(
            take(&mut live.rt),
            [UiAction::PollVote {
                message_id: MessageId(104),
                option_key: "canned,1".to_owned(),
            }]
        );
        let voted = live
            .rt
            .elements()
            .into_iter()
            .find(|e| !e.exiting && e.path.ends_with("m104/widget/option-0"))
            .and_then(|e| e.label);
        assert!(
            voted.is_some_and(|l| l.ends_with("your vote")),
            "the current user's vote is marked"
        );
        assert!(live.texts_under("m104/widget").contains("4 votes"));
        assert!(!live.texts_under("m104/widget").contains("read-only"));

        tap(&mut live.rt, "m104/widget/add-option/input");
        type_text(&mut live.rt, " Porto ");
        press(&mut live.rt, Key::Enter);
        assert_eq!(
            take(&mut live.rt),
            [UiAction::PollAddOption {
                message_id: MessageId(104),
                option_text: "Porto".to_owned(),
            }]
        );
        assert_eq!(live.rt.state.widget_drafts[&MessageId(104)].text, "");
        press(&mut live.rt, Key::Enter);
        assert!(take(&mut live.rt).is_empty(), "blank options are not sent");
        type_text(&mut live.rt, "Kyoto");
        tap(&mut live.rt, "m104/widget/add-option/submit");
        assert_eq!(
            take(&mut live.rt),
            [UiAction::PollAddOption {
                message_id: MessageId(104),
                option_text: "Kyoto".to_owned(),
            }]
        );

        assert!(scroll_into_view(&mut live.rt, "m105/widget/task-1"));
        tap(&mut live.rt, "m105/widget/task-1");
        assert_eq!(
            take(&mut live.rt),
            [UiAction::TodoToggleTask {
                message_id: MessageId(105),
                task_key: "1,canned".to_owned(),
            }]
        );
        tap(&mut live.rt, "m105/widget/add-task/input");
        type_text(&mut live.rt, "Book the venue");
        press(&mut live.rt, Key::Enter);
        assert_eq!(
            take(&mut live.rt),
            [UiAction::TodoAddTask {
                message_id: MessageId(105),
                task: "Book the venue".to_owned(),
                desc: String::new(),
            }]
        );
        assert_eq!(live.rt.state.widget_drafts[&MessageId(105)].text, "");

        // Drafts belong to one Organization.
        live.rt
            .state
            .widget_drafts
            .insert(MessageId(105), TextEdit::new("left over"));
        live.app.active_account = Some(labs());
        live.sync();
        assert!(live.rt.state.widget_drafts.is_empty());
    }

    #[test]
    fn visible_unread_rows_queue_seen_messages_without_redrawing() {
        let app = with_unread_tail(&[101, 105, 106, 107]);
        let state = PiluzViewState::from_app_state(&app);
        let v0 = state.messages_version;
        let mut rt = runtime(state);
        assert_eq!(rt.state.messages_version, v0, "no rebuild for bookkeeping");
        let mut seen = rt.state.drain_seen_messages();
        seen.sort();
        assert!(seen.contains(&MessageId(107)), "{seen:?}");
        assert!(!seen.contains(&MessageId(104)), "read messages are skipped");
        assert!(!seen.contains(&MessageId(101)), "off screen");
        assert!(rt.state.drain_seen_messages().is_empty(), "drained once");

        // Scrolling up reaches the oldest unread message, each id once.
        assert!(scroll_into_view(&mut rt, "older/button"));
        frames(&mut rt, 4);
        let seen = rt.state.drain_seen_messages();
        assert!(seen.contains(&MessageId(101)), "{seen:?}");
        let mut dedup = seen.clone();
        dedup.dedup();
        assert_eq!(seen.len(), dedup.len());
        assert_eq!(rt.state.messages_version, v0);

        // With auto-mark-read off, nothing is queued.
        let mut off = with_unread_tail(&[105, 106, 107]);
        off.accounts[0].auto_mark_read = false;
        let mut rt = runtime(PiluzViewState::from_app_state(&off));
        assert!(rt.state.drain_seen_messages().is_empty());
    }

    #[test]
    fn display_math_renders_in_a_fence_tex_cannot_close() {
        let tex = "x^2\n```\n# Injected heading\n````\n\\frac12";
        let mut live = Live::new(demo_daily_driver_app_state());
        live.message(107, |m| {
            m.body = std::sync::Arc::new(RenderDoc {
                blocks: vec![Block::MathDisplay {
                    tex: tex.to_owned(),
                }],
            });
        });
        let elements = live.rt.elements();
        let math = elements
            .iter()
            .find(|e| !e.exiting && e.role == "math" && e.path.contains("m107"));
        assert_eq!(
            math.and_then(|e| e.label.as_deref()),
            Some(tex),
            "the container keeps the TeX as its label"
        );
        let under: Vec<_> = elements
            .iter()
            .filter(|e| !e.exiting && e.path.contains("m107/body/b0/tex/"))
            .collect();
        assert!(
            under.iter().all(|e| e.role != "heading"),
            "the TeX's own fence line did not end the block"
        );
        // One Markdown block: the math, drawn as a picture once the sandbox finishes or as its
        // source until then. A fence the TeX could close would leave more blocks after it.
        let blocks: std::collections::BTreeSet<&str> = under
            .iter()
            .filter_map(|e| e.path.split("m107/body/b0/tex/").nth(1))
            .filter_map(|rest| rest.split('/').next())
            .collect();
        assert_eq!(blocks.len(), 1, "{blocks:?}");
        let shown: String = under
            .iter()
            .filter_map(|e| e.text.clone().or_else(|| e.label.clone()))
            .collect();
        assert!(shown.contains("# Injected heading"), "{shown:?}");
        assert!(crate::render_doc::math_fence(tex).starts_with("`````math\n"));
    }

    #[test]
    fn debug_redacts_search_widget_drafts_and_inbox_labels() {
        let mut view = PiluzViewState::demo_daily_driver();
        view.search.replace_text("secretsearch");
        view.widget_drafts
            .insert(MessageId(104), TextEdit::new("secret option"));
        view.widget_drafts
            .insert(MessageId(105), TextEdit::new("secret task"));
        view.active_view = Some(ActiveView::Search {
            query: "secretquery".to_owned(),
        });
        let dbg = format!("{view:?}");
        for leaked in ["secret", "mockups", "welcome", "Iago", "M1 demo", "general"] {
            assert!(!dbg.contains(leaked), "{leaked:?} leaked: {dbg}");
        }
        assert!(dbg.contains("widget_drafts: 2"), "{dbg}");
        assert!(dbg.contains("search_len: 12"), "{dbg}");
        assert!(
            view.unread_rows
                .iter()
                .all(|r| !format!("{r:?}").contains("design"))
        );

        // Conversation views print the Channel ID and lengths, never the Topic or the people.
        for (active, shown) in [
            (
                ActiveView::Conversation(ConversationKey::channel_topic(
                    GENERAL,
                    "secret offsite plans",
                )),
                "ChannelTopic { channel_id: ChannelId(3), topic_len: 20 }",
            ),
            (
                ActiveView::Conversation(ConversationKey::direct_message([UserId(8), UserId(10)])),
                "DirectMessage { users: 2 }",
            ),
            (
                ActiveView::for_conversation(ConversationKey::direct_message([
                    UserId(8),
                    UserId(10),
                ])),
                "Inbox { selected: true }",
            ),
            (
                ActiveView::Search {
                    query: "secretquery".to_owned(),
                },
                "Search { query_len: 11 }",
            ),
            (ActiveView::Starred, "Starred"),
        ] {
            view.active_view = Some(active);
            let dbg = format!("{view:?}");
            assert!(dbg.contains(shown), "{shown:?} missing: {dbg}");
            for leaked in ["secret", "offsite", "UserId"] {
                assert!(!dbg.contains(leaked), "{leaked:?} leaked: {dbg}");
            }
        }
    }

    #[test]
    fn read_only_feeds_show_the_emoji_picker_and_write_errors() {
        let mut live = Live::new(demo_daily_driver_app_state());
        live.rt.click("view-starred");
        apply(&mut live);
        let page: Vec<_> = demo_daily_driver_app_state().accounts[0]
            .messages
            .iter()
            .filter(|m| m.id == MessageId(107))
            .cloned()
            .collect();
        live.change(|acct| acct.apply_feed_page(page, false));
        assert!(live.rt.find("composer").is_none());
        assert!(
            live.rt.find("emoji-overlay").is_none()
                && live.rt.find("write-error-overlay").is_none(),
            "no empty wrapper"
        );

        tap(&mut live.rt, "m107/meta/actions/react");
        frames(&mut live.rt, 2);
        assert!(live.rt.find("emoji-picker").is_some());
        live.rt
            .click("emoji-picker/emoji-scroll/emoji-grid/emoji-0");
        let actions = take(&mut live.rt);
        assert!(
            matches!(
                actions.as_slice(),
                [UiAction::ToggleReaction { message_id, .. }] if *message_id == MessageId(107)
            ),
            "{actions:?}"
        );
        assert!(live.rt.state.emoji_picker.is_none());

        live.change(|acct| {
            acct.write_error = Some(zmodel::WriteError::Other(
                "Could not add the reaction".to_owned(),
            ))
        });
        assert_eq!(
            live.text("write-error/text").as_deref(),
            Some("Could not add the reaction")
        );
        live.rt.click("write-error/dismiss");
        assert_eq!(apply(&mut live), [UiAction::DismissWriteError]);
        frames(&mut live.rt, 30);
        assert!(live.rt.find("write-error").is_none());
    }

    #[test]
    fn shortcuts_work_while_autocomplete_is_open_outside_the_composer() {
        let mut live = Live::new(demo_daily_driver_app_state());
        live.rt.click("composer/body");
        type_text(&mut live.rt, "@Co");
        assert!(live.rt.state.composer.autocomplete.is_some());
        take(&mut live.rt);
        // Focus moves to a non-text element; the popup stays open.
        live.rt.click("conversation-header/heading");
        assert!(!live.rt.state.composer.body.focused);
        assert!(live.rt.state.composer.autocomplete.is_some());
        assert!(live.rt.find("autocomplete").is_some());
        type_text(&mut live.rt, "j");
        assert!(live.rt.state.selected_message_index.is_some());
        ctrl(&mut live.rt, '2');
        assert_eq!(take(&mut live.rt), [UiAction::SelectAccount(labs())]);
        type_text(&mut live.rt, "u");
        assert_eq!(take(&mut live.rt), [UiAction::OpenView(ActiveView::Unread)]);
        assert_eq!(live.rt.state.composer.body.text, "@Co");
    }

    #[test]
    fn escape_closes_the_emoji_picker_before_autocomplete_in_the_composer() {
        let mut live = Live::new(demo_daily_driver_app_state());
        live.rt.click("composer/body");
        type_text(&mut live.rt, "@Co");
        live.rt.update(|s, _tx| {
            s.open_emoji_picker(crate::EmojiPickerTarget::Composer);
        });
        frames(&mut live.rt, 2);
        assert!(live.rt.state.composer.body.focused);
        assert!(live.rt.state.composer.autocomplete.is_some());
        // Down is the composer's own while the picker is open.
        let selected = live
            .rt
            .state
            .composer
            .autocomplete
            .as_ref()
            .map(|a| a.selected);
        press(&mut live.rt, Key::Down);
        assert_eq!(
            live.rt
                .state
                .composer
                .autocomplete
                .as_ref()
                .map(|a| a.selected),
            selected
        );
        press(&mut live.rt, Key::Escape);
        assert!(live.rt.state.emoji_picker.is_none());
        assert!(live.rt.state.composer.autocomplete.is_some());
        press(&mut live.rt, Key::Escape);
        assert!(live.rt.state.composer.autocomplete.is_none());
        assert_eq!(live.rt.state.composer.body.text, "@Co");
    }

    #[test]
    fn a_tall_first_message_below_the_older_row_counts_as_seen() {
        let mut view = PiluzViewState::from_app_state(&with_unread_tail(&[101]));
        assert_eq!(view.conversation.messages[0].id, MessageId(101));
        view.record_visible_rows(VisibleRows {
            overlapping: 0..2,
            fully_visible: 0..1,
        });
        assert_eq!(view.drain_seen_messages(), [MessageId(101)]);
        // Only the "Load older" row fully visible, with two messages partly shown: neither
        // counts.
        view.record_visible_rows(VisibleRows {
            overlapping: 0..3,
            fully_visible: 0..1,
        });
        assert!(view.drain_seen_messages().is_empty());
    }

    #[test]
    fn single_keys_stay_off_while_a_saving_edit_box_has_focus() {
        let mut live = Live::new(demo_daily_driver_app_state());
        live.change(|acct| {
            acct.editing = Some(EditMessageState {
                message_id: MessageId(105),
                loading: false,
                loaded: true,
                saving: false,
                content: DraftText("/todo M1 launch checklist".to_owned()),
                error: None,
            });
        });
        assert!(scroll_into_view(&mut live.rt, "m105/edit/edit-input"));
        tap(&mut live.rt, "m105/edit/edit-input");
        assert!(live.rt.state.edit_box.text.focused);
        live.change(|acct| {
            if let Some(e) = acct.editing.as_mut() {
                e.saving = true;
            }
        });
        assert!(live.rt.state.edit_box.saving);
        take(&mut live.rt);
        type_text(&mut live.rt, "ij?");
        assert_eq!(
            live.rt.state.edit_box.text.text, "/todo M1 launch checklist",
            "read-only while saving"
        );
        assert!(take(&mut live.rt).is_empty());
        assert_eq!(live.rt.state.selected_message_index, None);
        assert!(!live.rt.state.is_shortcuts_help_open());
    }

    #[test]
    fn new_topic_composer_opens_from_a_virtual_view() {
        let mut live = Live::new(demo_daily_driver_app_state());
        live.rt.click("view-unread");
        apply(&mut live);
        assert!(live.rt.find("composer").is_none());
        channel_menu_click(&mut live.rt, 3, "new-topic");
        assert!(live.rt.find("composer/new-topic-row/topic-name").is_some());
        live.rt.click("composer/new-topic-row/leave-new-topic");
        assert!(live.rt.find("composer").is_none());
        assert!(live.rt.find("composer/new-topic-row").is_none());
    }

    #[test]
    fn shift_m_reads_mute_state_for_topics_missing_from_the_sidebar() {
        let mut live = Live::new(demo_daily_driver_app_state());
        let unlisted = ConversationKey::channel_topic(GENERAL, "Unlisted Plans");
        live.change(|acct| {
            acct.unread
                .set_topic_policy(GENERAL, "unlisted plans", VisibilityPolicy::Muted);
            acct.messages.reset(Some(unlisted.clone()));
            acct.set_active_view(Some(ActiveView::Conversation(unlisted)));
        });
        assert!(live.rt.state.conversation.topic_muted);
        assert!(!live.rt.state.conversation.channel_muted);
        press_with(&mut live.rt, Key::Text("M".to_owned()), shift());
        assert_eq!(
            take(&mut live.rt),
            [UiAction::SetTopicVisibility {
                channel_id: GENERAL,
                topic: "Unlisted Plans".to_owned(),
                policy: VisibilityPolicy::None,
            }]
        );

        // In a muted Channel, unmuting a Topic needs the explicit policy.
        let hidden = ConversationKey::channel_topic(DESIGN, "Hidden");
        live.change(|acct| {
            if let Some(c) = acct.channels.get_mut(&DESIGN) {
                c.muted = true;
            }
            acct.unread.set_channel_muted(DESIGN, true);
            acct.messages.reset(Some(hidden.clone()));
            acct.set_active_view(Some(ActiveView::Conversation(hidden)));
        });
        assert!(live.rt.state.conversation.topic_muted);
        assert!(live.rt.state.conversation.channel_muted);
        press_with(&mut live.rt, Key::Text("M".to_owned()), shift());
        assert_eq!(
            take(&mut live.rt),
            [UiAction::SetTopicVisibility {
                channel_id: DESIGN,
                topic: "Hidden".to_owned(),
                policy: VisibilityPolicy::Unmuted,
            }]
        );
    }

    #[test]
    fn turning_auto_mark_read_on_queues_rows_already_on_screen() {
        let mut app = with_unread_tail(&[106, 107]);
        app.accounts[0].auto_mark_read = false;
        let mut live = Live::new(app);
        assert!(live.rt.state.drain_seen_messages().is_empty());
        let v0 = live.rt.state.messages_version;
        live.change(|acct| acct.auto_mark_read = true);
        assert_eq!(live.rt.state.messages_version, v0);
        let mut seen = live.rt.state.drain_seen_messages();
        seen.sort();
        assert!(seen.contains(&MessageId(107)), "{seen:?}");
        // Re-projecting with it still on queues nothing new.
        live.sync();
        assert!(live.rt.state.drain_seen_messages().is_empty());
    }
}

#[test]
fn a_reaction_tooltip_names_who_reacted_with_the_current_user_first() {
    let mut live = Live::new(demo_app_state());
    let react = |m: &mut MessageView, user| {
        m.add_reaction("unicode_emoji", "1f44d", "thumbs_up", user);
    };
    let tooltip = |live: &Live| {
        live.rt
            .elements()
            .into_iter()
            .find(|e| !e.exiting && e.path.ends_with("m105/reactions/rx-0"))
            .and_then(|e| e.help)
    };
    live.message(105, |m| {
        react(m, IAGO);
        react(m, ME);
    });
    assert_eq!(tooltip(&live).as_deref(), Some(":thumbs_up: You, Iago"),);

    live.change(|acct| {
        if let Some(iago) = acct.users.get_mut(&IAGO) {
            iago.full_name = "Iago Renamed".to_owned();
        }
    });
    assert_eq!(
        tooltip(&live).as_deref(),
        Some(":thumbs_up: You, Iago Renamed"),
    );

    let names_in = |live: &Live| tooltip(live).unwrap_or_default().split(", ").count();
    live.message(105, |m| (1000..1018).for_each(|id| react(m, UserId(id))));
    assert_eq!(names_in(&live), 20);
    assert!(!tooltip(&live).unwrap_or_default().contains('+'));
    live.message(105, |m| react(m, UserId(1018)));
    assert!(tooltip(&live).unwrap_or_default().ends_with(", +1"));
}
