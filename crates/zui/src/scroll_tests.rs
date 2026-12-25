//! Where the message list scrolls to when its rows or its view change under it.

use rune::Runtime;
use zmodel::{ActiveView, AppState, ConversationKey, MessageId, MessageView};

use rune::Pixels;
use zrender::{Block, RenderDoc};

use crate::tests::{frames, runtime};
use crate::{PiluzViewState, demo_app_state};

/// Messages `ids` in `conversation`, one to three lines each.
fn messages(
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
            body: zrender::parse_zulip_html(
                &format!(
                    "<p>message {id}</p>{}",
                    "<p>more</p>".repeat(id as usize % 3)
                ),
                crate::DEMO_REALM,
            ),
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
    let feed = messages(&conv, 1..=40);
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
    acct.set_active_view(Some(ActiveView::Conversation(conv.clone())));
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

/// A Conversation of 60 messages whose message 30 is [`IMAGE`], without a size from the server.
fn with_an_image() -> Runtime<PiluzViewState> {
    let mut app = demo_app_state();
    let conv = open_conversation(&app);
    let mut views = messages(&conv, 1..=60);
    views[29].body = RenderDoc {
        blocks: vec![Block::Image {
            src: IMAGE.to_owned(),
            href: None,
            alt: String::new(),
            dimensions: None,
            placeholder: false,
        }],
    };
    let window = &mut app.accounts[0].messages;
    window.reset(Some(conv));
    window.finish_resync(views, true);
    runtime(PiluzViewState::from_app_state(&app))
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

fn decode_the_image(rt: &mut Runtime<PiluzViewState>) {
    let (w, h) = IMAGE_SIZE;
    let pixels = Pixels::from_rgba(w, h, vec![200; (w * h * 4) as usize]);
    rt.update(move |s, _tx| s.insert_media(IMAGE.to_owned(), pixels, 0));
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

/// Rune holds the top of the first row in view, so what is below an image in that row moves when
/// the image grows (`docs/rune-gaps.md`, Gap 24). A failure here after a new Rune revision may
/// mean that the gap is closed.
#[test]
fn an_image_of_unknown_size_across_the_top_edge_pushes_the_rest_down() {
    let mut rt = with_an_image();
    scroll_to_the_image(&mut rt, 100.0);
    let before = top_of(&rt, "m32");
    decode_the_image(&mut rt);
    frames(&mut rt, 1);
    let moved = top_of(&rt, "m32").zip(before).map(|(now, was)| now - was);
    assert_eq!(moved, Some(140.0));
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
        s.media_dimensions.insert(IMAGE.to_owned(), IMAGE_SIZE);
    });
    assert!(rt.state.media.is_empty());
    assert_still(&mut rt, before, "dropped");
    assert_eq!(image_row(&rt), row);
}
