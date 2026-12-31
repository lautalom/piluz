//! Custom emoji in reactions, and names of people and Channels that are no longer active:
//! shown wherever a message or Conversation names them, never offered as a choice. Also Zulip's
//! unnamed Topic, which reads "general chat".

use rune::Pixels;
use zmodel::{
    ActiveView, AppState, ChannelId, ChannelSummary, ConversationKey, CustomEmoji, MessageId,
    UiAction, UserId, UserSummary,
};

use crate::i18n::t;
use crate::tests::Live;
use crate::{DEMO_REALM, EmojiPickerTarget, demo_daily_driver_app_state};

const ME: UserId = UserId(10);
const IAGO: UserId = UserId(8);
const DEACTIVATED: UserId = UserId(40);
const SYSTEM_BOT: UserId = UserId(41);
const LEFT: ChannelId = ChannelId(50);
const NEVER_JOINED: ChannelId = ChannelId(51);
const CDN: &str = "https://cdn.zune.test/emoji/retired.png";

fn emoji(id: &str, name: &str, source_url: &str, deactivated: bool) -> CustomEmoji {
    CustomEmoji {
        id: id.to_owned(),
        name: name.to_owned(),
        source_url: source_url.to_owned(),
        deactivated,
    }
}

/// The demo with an active same-origin emoji and a deactivated one on another host, both used
/// as reactions on message 105.
fn with_emoji() -> Live {
    let mut app = demo_daily_driver_app_state();
    let acct = &mut app.accounts[0];
    acct.set_custom_emoji(vec![
        emoji("2", "shipit", "/user_avatars/2/emoji/images/2.png", false),
        emoji("7", "retired", CDN, true),
    ]);
    for id in [105, 104] {
        let Some(m) = acct.messages.get_mut(MessageId(id)) else {
            panic!("no message {id}");
        };
        m.reactions.clear();
        m.add_reaction("realm_emoji", "2", "shipit", IAGO);
        m.add_reaction("realm_emoji", "7", "retired", IAGO);
        m.add_reaction("unicode_emoji", "1f44d", "thumbs_up", IAGO);
    }
    Live::new(app)
}

fn shipit_url() -> String {
    format!("{DEMO_REALM}user_avatars/2/emoji/images/2.png")
}

#[test]
fn reaction_images_are_referenced_once_and_drawn_once_decoded() {
    let mut live = with_emoji();
    let urls = live.rt.state.referenced_media_urls();
    for url in [shipit_url(), CDN.to_owned()] {
        assert_eq!(urls.iter().filter(|u| **u == url).count(), 1, "{url}");
    }

    let pills = live
        .rt
        .state
        .conversation
        .messages
        .iter()
        .find(|m| m.id == MessageId(105))
        .map(|m| m.reactions.clone())
        .unwrap_or_default();
    let index = |name: &str| {
        pills
            .iter()
            .position(|p| p.emoji_name == name)
            .unwrap_or_else(|| panic!("no {name}"))
    };
    let (shipit, retired, thumb) = (index("shipit"), index("retired"), index("thumbs_up"));
    assert_eq!(pills[shipit].image_url, Some(shipit_url()));
    assert_eq!(pills[retired].image_url.as_deref(), Some(CDN));
    assert_eq!(pills[thumb].image_url, None);

    let pill = |i: usize, part: &str| format!("m105/reactions/rx-{i}/{part}");
    assert_eq!(
        live.text(&pill(shipit, "emoji")).as_deref(),
        Some(":shipit:")
    );
    assert_eq!(
        live.text(&pill(retired, "emoji")).as_deref(),
        Some(":retired:")
    );

    let pixels = Pixels::from_rgba(1, 1, vec![255; 4]);
    for (url, i) in [(shipit_url(), shipit), (CDN.to_owned(), retired)] {
        assert!(live.rt.find(&pill(i, "emoji-img")).is_none());
        live.rt.state.insert_media(url, pixels.clone(), 0);
        live.sync();
        assert!(live.rt.find(&pill(i, "emoji-img")).is_some());
        assert!(live.rt.find(&pill(i, "emoji")).is_none());
    }
    assert_eq!(live.text(&pill(thumb, "emoji")).as_deref(), Some("👍"));
    assert_eq!(live.text(&pill(shipit, "count")).as_deref(), Some("1"));
}

#[test]
fn the_open_picker_references_and_draws_custom_emoji_images() {
    let mut app = demo_daily_driver_app_state();
    app.accounts[0].set_custom_emoji(vec![
        emoji("9", "parrot", "/user_avatars/2/emoji/images/9.png", false),
        emoji("3", "unsafe", "javascript:alert(1)", false),
        emoji("7", "retired", CDN, true),
    ]);
    let mut live = Live::new(app);
    let parrot = format!("{DEMO_REALM}user_avatars/2/emoji/images/9.png");
    let closed = live.rt.state.referenced_media_urls();
    assert!(!closed.contains(&parrot));

    live.rt.click("composer/controls/emoji");
    let mut opened = closed.clone();
    opened.push(parrot.clone());
    assert_eq!(live.rt.state.referenced_media_urls(), opened);
    let cell = |part: &str| format!("emoji-grid/emoji-0/{part}");
    assert_eq!(live.text(&cell("glyph")).as_deref(), Some(":parrot:"));
    assert!(live.rt.find(&cell("emoji-img")).is_none());

    let pixels = Pixels::from_rgba(1, 1, vec![255; 4]);
    live.rt
        .update(move |s, _tx| s.insert_media(parrot, pixels, 0));
    live.rt.frame(1.0 / 60.0);
    assert!(live.rt.find(&cell("emoji-img")).is_some());
    assert!(live.rt.find(&cell("glyph")).is_none());
    assert_eq!(live.rt.find_all_by_role("button", "parrot").len(), 1);
    assert_eq!(
        live.text("emoji-grid/emoji-1/glyph").as_deref(),
        Some(":unsafe:")
    );
    let shown = format!("{:?}", live.rt.state.picker_emoji());
    assert!(!shown.contains("http"), "{shown}");

    // A search narrows what is requested, and a closed picker requests nothing.
    if let Some(picker) = &mut live.rt.state.emoji_picker {
        assert_eq!(picker.target, EmojiPickerTarget::Composer);
        picker.search.replace_text("rocket");
    }
    assert_eq!(live.rt.state.referenced_media_urls(), closed);
    live.rt.state.open_emoji_picker(EmojiPickerTarget::Composer);
    assert_eq!(live.rt.state.referenced_media_urls(), opened);
    live.rt.state.emoji_picker = None;
    assert_eq!(live.rt.state.referenced_media_urls(), closed);
}

#[test]
fn deactivated_emoji_are_not_offered() {
    let live = with_emoji();
    let offered: Vec<&str> = live
        .rt
        .state
        .composer
        .sources
        .custom_emoji
        .iter()
        .map(|e| e.name.as_str())
        .collect();
    assert_eq!(offered, ["shipit"]);
}

#[test]
fn reaction_debug_hides_the_image_url() {
    let live = with_emoji();
    let shown = format!("{:?}", live.rt.state.conversation.messages);
    assert!(
        shown.contains("has_image: true") || !shown.contains("image"),
        "{shown}"
    );
    assert!(!shown.contains("cdn.zune.test"));
    let pill = live
        .rt
        .state
        .conversation
        .messages
        .iter()
        .flat_map(|m| &m.reactions)
        .find(|r| r.image_url.is_some())
        .map(|r| format!("{r:?}"));
    assert!(pill.is_some_and(|p| p.contains("has_image: true") && !p.contains("http")));
}

/// The demo plus a deactivated user, a system bot, a Channel the user left, and one they never
/// joined.
fn with_inactive_names() -> AppState {
    let mut app = demo_daily_driver_app_state();
    let acct = &mut app.accounts[0];
    for (id, name, is_bot) in [
        (DEACTIVATED, "Desdemona Gone", false),
        (SYSTEM_BOT, "Notification Bot", true),
    ] {
        acct.users.insert(
            id,
            UserSummary {
                id,
                full_name: name.to_owned(),
                is_bot,
                is_active: false,
                avatar_url: None,
            },
        );
        acct.note_dm(
            ConversationKey::direct_message([id, ME]),
            MessageId(300 + id.0),
        );
    }
    for (id, name) in [(LEFT, "old-project"), (NEVER_JOINED, "announcements")] {
        acct.channels.insert(
            id,
            ChannelSummary {
                id,
                name: name.to_owned(),
                subscribed: false,
                muted: false,
                pinned: false,
                color: None,
                description: String::new(),
                invite_only: false,
            },
        );
    }
    app
}

#[test]
fn unsubscribed_channels_are_named_but_not_listed() {
    let mut live = Live::new(with_inactive_names());
    let listed: Vec<ChannelId> = live
        .rt
        .state
        .sidebar
        .channels
        .iter()
        .map(|c| c.id)
        .collect();
    assert!(!listed.is_empty());
    for (channel, name) in [(LEFT, "old-project"), (NEVER_JOINED, "announcements")] {
        assert!(!listed.contains(&channel));
        let topic = ConversationKey::channel_topic(channel, "status");
        live.change(|acct| {
            acct.unread
                .add_channel_message(MessageId(400 + channel.0), channel, "status");
            acct.unread.add_mention(MessageId(400 + channel.0));
            acct.set_active_view(Some(ActiveView::Unread));
        });
        assert!(live.rt.find(&format!("channel-{}", channel.0)).is_none());
        let unread: Vec<&str> = live
            .rt
            .state
            .unread_rows
            .iter()
            .map(|r| r.label.as_str())
            .collect();
        assert!(unread.iter().any(|t| t.contains(name)), "{unread:?}");

        let Some(mut mention) = live.app.accounts[0].messages.iter().next().cloned() else {
            panic!("no message");
        };
        mention.id = MessageId(400 + channel.0);
        mention.conversation = topic.clone();
        live.change(|acct| {
            acct.set_active_view(Some(ActiveView::Mentions));
            acct.apply_feed_page(vec![mention], true);
        });
        assert_eq!(
            live.text(&format!(
                "m{}/conversation-badge/open/text",
                400 + channel.0
            )),
            Some(format!("#{name} › status"))
        );

        live.change(|acct| acct.set_active_view(Some(ActiveView::Conversation(topic))));
        let title = live.text("heading/title").unwrap_or_default();
        assert!(title.contains(name), "{title}");
    }
}

#[test]
fn inactive_people_are_named_but_not_offered() {
    let mut live = Live::new(with_inactive_names());
    let dms: Vec<String> = live
        .rt
        .state
        .sidebar
        .direct_messages
        .iter()
        .map(|d| d.label.clone())
        .collect();
    for (id, name) in [
        (DEACTIVATED, "Desdemona Gone"),
        (SYSTEM_BOT, "Notification Bot"),
    ] {
        assert!(dms.iter().any(|d| d == name), "{dms:?}");
        assert!(
            !live
                .rt
                .state
                .composer
                .sources
                .users
                .iter()
                .any(|(u, _)| *u == id)
        );
        assert!(!live.rt.state.active_users.iter().any(|u| u.id == id));
        let dm = ConversationKey::direct_message([id, ME]);
        live.change(|acct| acct.set_active_view(Some(ActiveView::for_conversation(dm))));
        assert_eq!(live.text("heading/title").as_deref(), Some(name));
    }
    assert!(live.rt.state.active_users.iter().any(|u| u.id == ME));
}

const GENERAL: ChannelId = ChannelId(3);

/// The demo with the unnamed Topic of #general open and unread, listed first in the sidebar.
fn unnamed_topic(locale: &str) -> (AppState, ConversationKey) {
    let mut app = demo_daily_driver_app_state();
    let conv = ConversationKey::channel_topic(GENERAL, "");
    let acct = &mut app.accounts[0];
    let mut views: Vec<_> = acct.messages.iter().cloned().collect();
    for view in &mut views {
        view.conversation = conv.clone();
        acct.unread.add_channel_message(view.id, GENERAL, "");
    }
    acct.note_topic(GENERAL, "", MessageId(500));
    acct.set_active_view(Some(ActiveView::for_conversation(conv.clone())));
    acct.messages.reset(Some(conv.clone()));
    acct.messages.finish_resync(views, true);
    assert!(crate::supported_locales().contains(&locale));
    (app, conv)
}

fn live_in(app: &AppState, locale: &str) -> Live {
    let mut view = crate::PiluzViewState::default();
    view.set_locale(locale);
    view.sync_from_app_state(app);
    Live {
        app: app.clone(),
        rt: crate::tests::runtime(view),
    }
}

/// The accessible name of the live element whose path ends with `suffix`.
fn label(live: &Live, suffix: &str) -> String {
    live.rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.path.ends_with(suffix))
        .and_then(|e| e.label)
        .unwrap_or_else(|| panic!("no name on {suffix:?}"))
}

#[test]
fn the_unnamed_topic_reads_general_chat_everywhere() {
    for (locale, name) in [("en", "general chat"), ("es", "chat general")] {
        let (mut app, conv) = unnamed_topic(locale);
        let full = format!("#general › {name}");

        let mut live = live_in(&app, locale);
        assert_eq!(
            live.text("channel-3/topic-0/name").as_deref(),
            Some(name),
            "{locale}: sidebar"
        );
        assert!(label(&live, "channel-3/topic-0").starts_with(name));
        assert_eq!(
            live.text("heading/crumbs/title"),
            Some(format!("› {name}")),
            "{locale}: header"
        );
        assert_eq!(label(&live, "conversation-header/heading"), full);
        assert!(label(&live, "conversation-header/mark-read").ends_with(&full));
        let hint = t!(live.rt.state.tr(), "composer.message_to", title = full);
        let paint = live.rt.frame_snapshot(1.0 / 60.0).snapshot.commands;
        assert!(
            format!("{paint:?}").contains(&hint),
            "{locale}: composer hint"
        );
        live.rt.click("channel-3/topic-0");
        assert_eq!(
            crate::intent::test_support::drain_ui_actions(&mut live.rt.state).pop(),
            Some(UiAction::OpenConversation(conv.clone())),
            "the empty name goes to the server"
        );
        crate::a11y_tests::assert_clean("unnamed topic", live.rt.state.clone());

        // The Unread view.
        let acct = &mut app.accounts[0];
        let feed: Vec<_> = acct.messages.iter().cloned().collect();
        acct.messages.reset(None);
        acct.set_active_view(Some(ActiveView::Unread));
        let live = live_in(&app, locale);
        let row = live
            .rt
            .state
            .unread_rows
            .iter()
            .find(|r| r.conversation == conv);
        assert_eq!(row.map(|r| r.label.as_str()), Some(full.as_str()));
        assert!(live.texts_under("unread").contains(&full), "{locale}");
        crate::a11y_tests::assert_clean("unnamed topic, Unread", live.rt.state.clone());

        // The Combined Feed.
        let acct = &mut app.accounts[0];
        acct.set_active_view(Some(ActiveView::CombinedFeed));
        acct.feed_messages = feed;
        let live = live_in(&app, locale);
        assert_eq!(
            live.text("conversation-badge/open/text").as_deref(),
            Some(full.as_str()),
            "{locale}: feed badge"
        );
        assert_eq!(label(&live, "conversation-badge/open"), full);
        crate::a11y_tests::assert_clean("unnamed topic, feed", live.rt.state.clone());
    }
}

#[test]
fn autocomplete_lists_the_unnamed_topic_and_links_to_it() {
    for (locale, name, typed) in [
        ("en", "general chat", "#general>general ch"),
        ("es", "chat general", "#general>chat"),
        ("es", "chat general", "#general>"),
    ] {
        let (app, _) = unnamed_topic(locale);
        let mut live = live_in(&app, locale);
        live.rt.click("composer/body");
        for c in typed.chars() {
            live.rt
                .key(rune::KeyEvent::from(rune::Key::Text(c.to_string())));
            crate::tests::frames(&mut live.rt, 1);
        }
        assert_eq!(live.text("ac-0/label").as_deref(), Some(name), "{typed}");
        assert!(label(&live, "ac-0").starts_with(name));
        live.rt.state.accept_autocomplete();
        assert_eq!(live.rt.state.composer.body.text, "#**general>** ");
    }
}
