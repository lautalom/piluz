//! Where the message list scrolls to when its rows or its view change under it.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use rune::Runtime;
use zmodel::{ActiveView, AppState, ConversationKey, MessageId, MessageView};

use rune::Pixels;
use zrender::{Block, Inline, RenderDoc};

use crate::tests::{frames, runtime};
use crate::{PiluzViewState, demo_app_state};

/// Messages `ids` in `conversation`, one to three lines each.
pub(crate) fn messages(
    conversation: &ConversationKey,
    ids: impl IntoIterator<Item = u64>,
) -> Vec<MessageView> {
    let demo = demo_app_state();
    let Some(template) = demo.accounts[0].messages.iter().next() else {
        panic!("the demo has messages");
    };
    ids.into_iter()
        .map(|id| MessageView {
            id: MessageId(id),
            conversation: conversation.clone(),
            body: Arc::new(zrender::parse_zulip_html(
                &format!(
                    "<p>message {id}</p>{}",
                    "<p>more</p>".repeat(id as usize % 3)
                ),
                crate::DEMO_REALM,
            )),
            widget: None,
            reactions: Vec::new(),
            ..template.clone()
        })
        .collect()
}

fn sync(rt: &mut Runtime<PiluzViewState>, app: &AppState) {
    let app = app.clone();
    rt.update(move |s, _tx| s.sync_from_app_state(&app));
}

/// The top of the live element `key`, from the top of the message list.
fn top_of(rt: &Runtime<PiluzViewState>, key: &str) -> Option<f32> {
    let y = |key: &str| {
        let suffix = format!("/{key}");
        let mut elements = rt.elements().into_iter();
        elements
            .find(|e| !e.exiting && e.path.ends_with(&suffix))
            .map(|e| e.rect[1])
    };
    Some(y(key)? - y("messages")?)
}

fn wheel(rt: &mut Runtime<PiluzViewState>, dy: f32, times: usize) {
    let Some((x, y)) = rt.find("messages") else {
        panic!("no message list");
    };
    rt.pointer_move(x, y);
    for _ in 0..times {
        rt.wheel(x, y, dy);
        frames(rt, 2);
    }
    frames(rt, 60);
}

fn open_conversation(app: &AppState) -> ConversationKey {
    match &app.accounts[0].messages.conversation {
        Some(conv) => conv.clone(),
        None => panic!("the demo opens a Conversation"),
    }
}

/// A window on messages 101 to 130 of the open Topic, scrolled to the top.
fn at_the_top() -> (AppState, Runtime<PiluzViewState>) {
    let mut app = demo_app_state();
    let conv = open_conversation(&app);
    let views = messages(&conv, 101..=130);
    let window = &mut app.accounts[0].messages;
    window.reset(Some(conv));
    window.finish_resync(views, false);
    let mut rt = runtime(PiluzViewState::from_app_state(&app));
    wheel(&mut rt, 200.0, 40);
    assert_eq!(top_of(&rt, "older"), Some(0.0));
    (app, rt)
}

#[test]
fn older_messages_go_above_the_one_being_read() {
    for has_older in [true, false] {
        let (mut app, mut rt) = at_the_top();
        let Some(before) = top_of(&rt, "m101") else {
            panic!("m101 is not on screen");
        };
        let conv = open_conversation(&app);
        let older = messages(&conv, 51..=100);
        app.accounts[0].messages.insert_older(older);
        app.accounts[0].messages.set_found_oldest(!has_older);
        sync(&mut rt, &app);
        for frame in 0..60 {
            frames(&mut rt, 1);
            let now = top_of(&rt, "m101");
            assert!(
                now.is_some_and(|now| (now - before).abs() <= 1.0),
                "has_older {has_older}, frame {frame}: m101 went from {before} to {now:?}"
            );
        }
        // The loaded messages are above it.
        wheel(&mut rt, 400.0, 40);
        let first = if has_older { "older/button" } else { "m51" };
        assert!(
            top_of(&rt, first).is_some_and(|y| (0.0..=20.0).contains(&y)),
            "has_older {has_older}: {:?}",
            top_of(&rt, first)
        );
    }
}

#[test]
fn load_older_goes_away_at_the_first_message() {
    let (mut app, mut rt) = at_the_top();
    assert!(rt.find("older/button").is_some());
    let version = rt.state.messages_version;
    app.accounts[0].messages.set_found_oldest(true);
    sync(&mut rt, &app);
    assert_ne!(rt.state.messages_version, version);
    frames(&mut rt, 1);
    assert!(rt.find("older/button").is_none());
    let label = crate::i18n::t!(rt.state.tr(), "message.load_older");
    assert!(
        rt.elements()
            .iter()
            .all(|e| e.exiting || e.label.as_deref() != Some(label)),
        "still exposed to assistive technology"
    );
    assert_eq!(top_of(&rt, "m101"), Some(0.0));

    // Trimming the window for a new message brings it back.
    app.accounts[0].messages.set_found_oldest(false);
    sync(&mut rt, &app);
    frames(&mut rt, 1);
    assert!(rt.find("older/button").is_some());
}

/// The Combined Feed with messages 1 to 40, scrolled to the bottom.
fn tall_feed() -> (AppState, ConversationKey, Runtime<PiluzViewState>) {
    let mut app = demo_app_state();
    let conv = open_conversation(&app);
    let mut feed = messages(&conv, 1..=40);
    if let ConversationKey::ChannelTopic { channel_id, .. } = &conv {
        for m in &mut feed {
            m.conversation =
                ConversationKey::channel_topic(*channel_id, format!("topic {}", m.id.0));
        }
    }
    let acct = &mut app.accounts[0];
    acct.messages.reset(None);
    acct.set_active_view(Some(ActiveView::CombinedFeed));
    acct.feed_messages = feed;
    let rt = runtime(PiluzViewState::from_app_state(&app));
    assert!(top_of(&rt, "m40").is_some_and(|y| y > 300.0));
    assert_eq!(
        top_of(&rt, "m1"),
        None,
        "the feed is taller than the window"
    );
    (app, conv, rt)
}

/// Goes to `conv` with messages 1 to `last` loaded.
fn open(app: &mut AppState, conv: &ConversationKey, last: u64, found_oldest: bool) {
    let views = messages(conv, 1..=last);
    let acct = &mut app.accounts[0];
    acct.feed_messages.clear();
    acct.set_active_view(Some(ActiveView::for_conversation(conv.clone())));
    acct.messages.reset(Some(conv.clone()));
    acct.messages.finish_resync(views, found_oldest);
}

#[test]
fn a_short_conversation_opens_at_the_top() {
    for found_oldest in [true, false] {
        let (mut app, conv, mut rt) = tall_feed();
        open(&mut app, &conv, 3, found_oldest);
        sync(&mut rt, &app);
        // Below the "Load older" row, if there is one.
        let top = if found_oldest { 0.0 } else { 44.0 };
        for frame in 0..60 {
            rt.frame(1.0 / 60.0);
            assert_eq!(top_of(&rt, "m1"), Some(top), "frame {frame}");
        }
    }

    // From a taller Conversation, and from the same one in another Organization.
    let (mut app, conv, mut rt) = tall_feed();
    open(&mut app, &conv, 40, true);
    let mut other = app.accounts[0].clone();
    other.id = zmodel::AccountId("other".to_owned());
    app.accounts.push(other);
    sync(&mut rt, &app);
    frames(&mut rt, 60);
    let short = messages(&conv, 1..=3);
    app.accounts[1].messages.reset(Some(conv));
    app.accounts[1].messages.finish_resync(short, true);
    app.active_account = Some(app.accounts[1].id.clone());
    sync(&mut rt, &app);
    rt.frame(1.0 / 60.0);
    assert_eq!(top_of(&rt, "m1"), Some(0.0));
}

#[test]
fn a_short_conversation_stays_in_place_through_a_reconnect() {
    let (mut app, conv, mut rt) = tall_feed();
    open(&mut app, &conv, 3, true);
    sync(&mut rt, &app);
    frames(&mut rt, 60);
    let still = |rt: &mut Runtime<PiluzViewState>, step: &str| {
        for frame in 0..60 {
            rt.frame(1.0 / 60.0);
            assert_eq!(top_of(rt, "m1"), Some(0.0), "{step}, frame {frame}");
            assert!(rt.find("older/button").is_none(), "{step}, frame {frame}");
        }
    };
    still(&mut rt, "before");

    // What the reducer does to the window for `QueueReset`, then for the newest page.
    app.accounts[0].messages.begin_resync();
    sync(&mut rt, &app);
    still(&mut rt, "waiting for the newest page");
    let page = messages(&conv, 1..=3);
    app.accounts[0].messages.finish_resync(page, true);
    sync(&mut rt, &app);
    still(&mut rt, "after the newest page");
}

#[test]
fn a_tall_conversation_opens_at_its_newest_message() {
    let (mut app, conv, mut rt) = tall_feed();
    wheel(&mut rt, 200.0, 5);
    open(&mut app, &conv, 30, false);
    sync(&mut rt, &app);
    rt.frame(1.0 / 60.0);
    let first = top_of(&rt, "m30");
    frames(&mut rt, 60);
    assert!(first.is_some_and(|y| y > 300.0), "{first:?}");
    assert_eq!(top_of(&rt, "m30"), first, "it moved after the first frame");
}

const IMAGE: &str = "https://chat.zune.test/user_uploads/thumbnail/2/ab/meme.png/840x560.webp";
/// The size of [`IMAGE`]: 320 pt high on screen, where a placeholder of unknown size takes 180.
const IMAGE_SIZE: (u32, u32) = (300, 320);

/// [`IMAGE`] alone, without a size from the server.
fn image_body() -> RenderDoc {
    RenderDoc {
        blocks: vec![Block::Image {
            src: IMAGE.to_owned(),
            href: None,
            alt: String::new(),
            dimensions: None,
            placeholder: false,
        }],
    }
}

/// A Conversation of 60 messages whose message 30 is [`IMAGE`], without a size from the server.
fn with_an_image() -> Runtime<PiluzViewState> {
    with_bodies(|views| views[29].body = Arc::new(image_body())).1
}

/// A Conversation of 60 messages as `edit` leaves them.
fn with_bodies(edit: impl FnOnce(&mut [MessageView])) -> (AppState, Runtime<PiluzViewState>) {
    let mut app = demo_app_state();
    let conv = open_conversation(&app);
    let mut views = messages(&conv, 1..=60);
    edit(&mut views);
    let window = &mut app.accounts[0].messages;
    window.reset(Some(conv));
    window.finish_resync(views, true);
    let rt = runtime(PiluzViewState::from_app_state(&app));
    (app, rt)
}

/// Scrolls up until message 30 starts `top` or less above the top of the message list.
fn scroll_to_the_image(rt: &mut Runtime<PiluzViewState>, top: f32) {
    let Some((x, y)) = rt.find("messages") else {
        panic!("no message list");
    };
    rt.pointer_move(x, y);
    for _ in 0..400 {
        if top_of(rt, "m30").is_some_and(|y| y >= -top) {
            break;
        }
        rt.wheel(x, y, 10.0);
        frames(rt, 1);
    }
    frames(rt, 60);
    let at = top_of(rt, "m30");
    assert!(
        at.is_some_and(|y| (-top..-top + 15.0).contains(&y)),
        "{at:?}"
    );
}

fn decoded(s: &mut PiluzViewState) {
    let (w, h) = IMAGE_SIZE;
    let pixels = Pixels::from_rgba(w, h, vec![200; (w * h * 4) as usize]);
    s.insert_media(IMAGE.to_owned(), pixels, 0);
}

fn decode_the_image(rt: &mut Runtime<PiluzViewState>) {
    rt.update(|s, _tx| decoded(s));
}

/// The height of message 30's row, with the space below it.
fn image_row(rt: &Runtime<PiluzViewState>) -> Option<f32> {
    Some(top_of(rt, "m31")? - top_of(rt, "m30")?)
}

/// Checks that message 32, which is in view, does not move for a second.
fn assert_still(rt: &mut Runtime<PiluzViewState>, before: Option<f32>, what: &str) {
    for frame in 0..60 {
        frames(rt, 1);
        let now = top_of(rt, "m32");
        assert!(
            before.zip(now).is_some_and(|(b, n)| (b - n).abs() <= 1.0),
            "{what}, frame {frame}: from {before:?} to {now:?}"
        );
    }
}

#[test]
fn an_image_that_grows_above_the_view_moves_nothing_in_it() {
    let mut rt = with_an_image();
    // The row is 220 pt high, all of it above the view.
    scroll_to_the_image(&mut rt, 250.0);
    let row = image_row(&rt);
    let before = top_of(&rt, "m32");
    decode_the_image(&mut rt);
    assert_still(&mut rt, before, "decoded");
    let grown = image_row(&rt).zip(row).map(|(now, was)| now - was);
    assert_eq!(grown, Some(140.0));
}

/// What `poll` in `crates/app/src/main.rs` does once the host has run. Returns the row it held.
fn poll(
    rt: &mut Runtime<PiluzViewState>,
    host: impl FnOnce(&mut PiluzViewState) + 'static,
) -> Option<String> {
    let held = Rc::new(RefCell::new(None));
    let out = held.clone();
    rt.update(move |s, tx| {
        host(s);
        if let Some(row) = s.take_frame_commands().scroll_anchor {
            tx.keep_on_screen(&row);
            tx.instant();
            out.replace(Some(row));
        }
    });
    held.take()
}

/// Rune holds the top of the first row in view, so what is below an image in that row would move
/// when the image grows (`docs/rune-gaps.md`, Gap 24).
#[test]
fn an_image_of_unknown_size_across_the_top_edge_moves_nothing_below_it() {
    let sized = |s: &mut PiluzViewState| s.note_media_dimensions(IMAGE, IMAGE_SIZE);
    for above in [30.0, 100.0, 190.0, 215.0] {
        for size_first in [false, true] {
            let what = format!("{above} above, size first: {size_first}");
            let mut rt = with_an_image();
            scroll_to_the_image(&mut rt, above);
            let row = image_row(&rt);
            let before = top_of(&rt, "m32");
            if size_first {
                assert_eq!(poll(&mut rt, sized).as_deref(), Some("m31"), "{what}");
                assert_still(&mut rt, before, &what);
                assert_eq!(poll(&mut rt, decoded), None, "{what}: the size is the same");
            } else {
                assert_eq!(poll(&mut rt, decoded).as_deref(), Some("m31"), "{what}");
            }
            assert_still(&mut rt, before, &what);
            let grown = image_row(&rt).zip(row).map(|(now, was)| now - was);
            assert_eq!(grown, Some(140.0), "{what}");
            assert_eq!(
                rt.state.take_frame_commands().scroll_anchor,
                None,
                "asked for once"
            );

            // Nothing is left of the hold to take part in the next scroll.
            wheel(&mut rt, 30.0, 1);
            let moved = top_of(&rt, "m32").zip(before).map(|(now, was)| now - was);
            assert!(
                moved.is_some_and(|by| (by - 30.0).abs() <= 1.0),
                "{what}: scrolled by {moved:?}"
            );
        }
    }
}

/// The hold ends with the frame that draws the image, so a scroll in the next one is not mixed
/// with the growth of the row.
#[test]
fn a_scroll_right_after_an_image_grew_goes_as_far_as_asked() {
    let mut rt = with_an_image();
    scroll_to_the_image(&mut rt, 100.0);
    let before = top_of(&rt, "m32");
    assert!(poll(&mut rt, decoded).is_some());
    frames(&mut rt, 1);
    wheel(&mut rt, 30.0, 1);
    let moved = top_of(&rt, "m32").zip(before).map(|(now, was)| now - was);
    assert!(
        moved.is_some_and(|by| (by - 30.0).abs() <= 1.0),
        "{moved:?}"
    );
}

#[test]
fn only_an_image_across_the_top_edge_asks_for_a_hold() {
    // Entirely above the view, where Rune holds the rows in it.
    let mut rt = with_an_image();
    scroll_to_the_image(&mut rt, 250.0);
    let before = top_of(&rt, "m32");
    assert_eq!(poll(&mut rt, decoded), None);
    assert_still(&mut rt, before, "above the view");

    // In view with its whole row, and in a row below the one across the edge.
    for top in [0.0, -100.0] {
        let mut rt = with_an_image();
        scroll_to_the_image(&mut rt, top);
        assert_eq!(poll(&mut rt, decoded), None, "{top}");
    }

    // Not on screen at all, and an image that this view does not have.
    let mut rt = with_an_image();
    assert_eq!(poll(&mut rt, decoded), None, "at the newest message");
    let mut rt = with_an_image();
    scroll_to_the_image(&mut rt, 100.0);
    let elsewhere = |s: &mut PiluzViewState| s.note_media_dimensions("elsewhere", IMAGE_SIZE);
    assert_eq!(poll(&mut rt, elsewhere), None);
}

#[test]
fn a_message_taller_than_the_view_is_held_too() {
    let (_, mut rt) = with_bodies(|views| {
        views[29].body = Arc::new(image_body());
        let long = "<p>more</p>".repeat(60);
        views[30].body = Arc::new(zrender::parse_zulip_html(&long, crate::DEMO_REALM));
    });
    scroll_to_the_image(&mut rt, 100.0);
    let before = top_of(&rt, "m31");
    assert!(before.is_some_and(|y| y > 0.0));
    assert_eq!(poll(&mut rt, decoded).as_deref(), Some("m31"));
    for frame in 0..60 {
        frames(&mut rt, 1);
        assert_eq!(top_of(&rt, "m31"), before, "frame {frame}");
    }
}

/// The thumbnail of a link card and an image in a line of text take no room until they are decoded.
#[test]
fn other_images_across_the_top_edge_are_covered_too() {
    let card = Block::LinkEmbed {
        href: "https://chat.zune.test/page".to_owned(),
        title: "Title".to_owned(),
        description: String::new(),
        image_url: Some(IMAGE.to_owned()),
    };
    let line = Block::Paragraph(vec![Inline::InlineImage {
        src: IMAGE.to_owned(),
        alt: String::new(),
    }]);
    for (what, block) in [("card", card), ("line", line)] {
        let (_, mut rt) = with_bodies(|views| {
            views[29].body = Arc::new(RenderDoc {
                blocks: vec![block],
            });
        });
        scroll_to_the_image(&mut rt, 30.0);
        let row = image_row(&rt);
        let before = top_of(&rt, "m32");
        // The size alone changes nothing here.
        let version = rt.state.messages_version;
        let sized = |s: &mut PiluzViewState| s.note_media_dimensions(IMAGE, IMAGE_SIZE);
        assert_eq!(poll(&mut rt, sized), None, "{what}");
        assert_eq!(rt.state.messages_version, version, "{what}");
        assert_eq!(poll(&mut rt, decoded).as_deref(), Some("m31"), "{what}");
        assert_still(&mut rt, before, what);
        assert!(image_row(&rt) > row, "{what}: the row grew");
    }
}

/// At the newest message, the list still follows the next one after a hold.
#[test]
fn a_hold_at_the_bottom_keeps_the_list_there() {
    let found = (30..60).find_map(|id: usize| {
        let (app, rt) = with_bodies(|views| views[id - 1].body = Arc::new(image_body()));
        let across = |y: f32| (-200.0..-20.0).contains(&y);
        let top = top_of(&rt, &format!("m{id}"));
        top.is_some_and(across).then_some((app, rt))
    });
    let Some((mut app, mut rt)) = found else {
        panic!("no image is across the top edge");
    };
    let before = top_of(&rt, "m60");
    assert!(poll(&mut rt, decoded).is_some());
    for frame in 0..60 {
        frames(&mut rt, 1);
        assert_eq!(top_of(&rt, "m60"), before, "frame {frame}");
    }
    let conv = open_conversation(&app);
    for view in messages(&conv, 61..=61) {
        app.accounts[0].messages.upsert(view);
    }
    sync(&mut rt, &app);
    frames(&mut rt, 90);
    // Message 60 made room for the new one.
    let up = before.zip(top_of(&rt, "m60")).map(|(was, now)| was - now);
    assert!(up.is_some_and(|by| by > 20.0), "{up:?}");
    assert!(top_of(&rt, "m61").is_some());
}

/// The rows were measured before older messages went above them, so their numbers say nothing
/// until the list is drawn again.
#[test]
fn a_hold_is_not_taken_from_rows_measured_before_older_messages_came_in() {
    let mut app = demo_app_state();
    let conv = open_conversation(&app);
    let window = &mut app.accounts[0].messages;
    window.reset(Some(conv.clone()));
    window.finish_resync(messages(&conv, 101..=160), false);
    let mut rt = runtime(PiluzViewState::from_app_state(&app));
    // Any row across the top edge will do.
    let first_in_view = |rt: &Runtime<PiluzViewState>| {
        (101..=160).find(|id| top_of(rt, &format!("m{id}")).is_some_and(|y| y > 1.0))
    };
    wheel(&mut rt, 100.0, 2);
    let Some(below) = first_in_view(&rt) else {
        panic!("no message in view");
    };
    // The older page has one message with an image, in the row that the message across the edge
    // had before.
    let across = below - 1 - 101;
    let mut older = messages(&conv, 1..=100);
    older[across as usize].body = Arc::new(image_body());
    app.accounts[0].messages.insert_older(older);
    let app = app.clone();
    let held = poll(&mut rt, move |s| {
        s.sync_from_app_state(&app);
        s.note_media_dimensions(IMAGE, IMAGE_SIZE);
    });
    assert_eq!(held, None);
}

#[test]
fn a_hold_does_not_outlive_its_view() {
    let anchored = || {
        let mut rt = with_an_image();
        scroll_to_the_image(&mut rt, 100.0);
        decoded(&mut rt.state);
        rt
    };
    assert_eq!(
        anchored()
            .state
            .take_frame_commands()
            .scroll_anchor
            .as_deref(),
        Some("m31")
    );

    let mut app = demo_app_state();
    let conv = open_conversation(&app);
    app.accounts[0].set_active_view(Some(ActiveView::CombinedFeed));
    app.accounts[0].messages.reset(None);
    let mut rt = anchored();
    rt.state.sync_from_app_state(&app);
    assert_eq!(
        rt.state.take_frame_commands().scroll_anchor,
        None,
        "another view"
    );

    // Another Organization with the same Conversation open.
    let mut app = demo_app_state();
    let mut other = app.accounts[0].clone();
    other.id = zmodel::AccountId("other".to_owned());
    app.active_account = Some(other.id.clone());
    app.accounts.push(other);
    assert_eq!(open_conversation(&app), conv);
    let mut rt = anchored();
    rt.state.sync_from_app_state(&app);
    assert_eq!(
        rt.state.take_frame_commands().scroll_anchor,
        None,
        "another Account"
    );
}

#[test]
fn an_image_whose_size_is_known_moves_nothing_when_it_is_decoded_or_dropped() {
    let mut rt = with_an_image();
    rt.update(|s, _tx| s.note_media_dimensions(IMAGE, IMAGE_SIZE));
    frames(&mut rt, 2);
    scroll_to_the_image(&mut rt, 100.0);
    let row = image_row(&rt);
    let before = top_of(&rt, "m32");
    assert_still(&mut rt, before, "loading");
    decode_the_image(&mut rt);
    assert_still(&mut rt, before, "decoded");

    // Larger than the memory cap, it is dropped again.
    rt.update(|s, _tx| {
        s.insert_media(
            IMAGE.to_owned(),
            Pixels::from_rgba(1, 1, vec![0; 4]),
            crate::MEDIA_BYTE_CAP + 1,
        );
        s.note_media_dimensions(IMAGE, IMAGE_SIZE);
    });
    assert!(rt.state.media.is_empty());
    assert_still(&mut rt, before, "dropped");
    assert_eq!(image_row(&rt), row);
}
