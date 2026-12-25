//! Custom emoji in reactions, and names of people and Channels that are no longer active:
//! shown wherever a message or Conversation names them, never offered as a choice.

use rune::Pixels;
use zmodel::{
    ActiveView, AppState, ChannelId, ChannelSummary, ConversationKey, CustomEmoji, MessageId,
    UserId, UserSummary,
};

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
            acct.set_active_view(Some(ActiveView::Inbox));
        });
        assert!(live.rt.find(&format!("channel-{}", channel.0)).is_none());
        let inbox: Vec<&str> = live
            .rt
            .state
            .inbox
            .iter()
            .map(|r| r.label.as_str())
            .collect();
        assert!(inbox.iter().any(|t| t.contains(name)), "{inbox:?}");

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
        live.change(|acct| acct.set_active_view(Some(ActiveView::Conversation(dm))));
        assert_eq!(live.text("heading/title").as_deref(), Some(name));
    }
    assert!(live.rt.state.active_users.iter().any(|u| u.id == ME));
}
