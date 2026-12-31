use rune::{Key, KeyEvent, Mods};
use zmodel::{ChannelId, ConnectionState, ConversationKey, MessageId, UiAction, UserId};

use crate::demo::demo_app_state;
use crate::layout_tests::{element, press, resize, settle};
use crate::state::{FONT_SIZE_MAX, FONT_SIZE_MIN};
use crate::tests::{Live, frames};
use crate::{EmojiPickerTarget, SettingsChange};

const FROM_IAGO: MessageId = MessageId(105);

fn live() -> Live {
    let mut live = Live::new(demo_app_state());
    live.change(|acct| acct.connection = ConnectionState::Connected);
    live.rt.state.drain_intents();
    live
}

fn command(live: &mut Live, key: char) {
    live.rt.key(KeyEvent {
        key: Key::Command(key),
        mods: Mods {
            ctrl: true,
            ..Mods::default()
        },
    });
    frames(&mut live.rt, 3);
}

fn type_key(live: &mut Live, key: &str) {
    press(&mut live.rt, Key::Text(key.to_owned()));
    frames(&mut live.rt, 3);
}

fn taken(live: &mut Live) -> Vec<UiAction> {
    crate::intent::test_support::drain_ui_actions(&mut live.rt.state)
}

fn select(live: &mut Live, id: MessageId) {
    live.rt.state.select_message(id);
    settle(&mut live.rt);
}

fn own_messages(live: &Live) -> Vec<MessageId> {
    let messages = &live.rt.state.conversation.messages;
    messages
        .iter()
        .filter(|m| m.is_mine)
        .map(|m| m.id)
        .collect()
}

fn someone_elses(live: &Live) -> MessageId {
    let messages = &live.rt.state.conversation.messages;
    messages
        .iter()
        .rev()
        .find(|m| !m.is_mine)
        .map_or(FROM_IAGO, |m| m.id)
}

fn divider(live: &Live) -> Option<String> {
    live.rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.path.ends_with("/new-messages"))
        .map(|e| e.path)
}

#[test]
fn the_jump_chord_finds_a_conversation_and_leaves_drafts_alone() {
    let mut live = live();
    live.rt.click("composer/body");
    type_key(&mut live, "x");
    taken(&mut live);
    command(&mut live, 'k');
    assert_eq!(
        element(&live.rt, "forward").label.as_deref(),
        Some("Go to a Conversation")
    );
    type_key(&mut live, "iago");
    press(&mut live.rt, Key::Enter);
    settle(&mut live.rt);
    assert!(live.rt.state.forward().is_none());
    let actions = taken(&mut live);
    assert!(
        matches!(
            actions[..],
            [UiAction::OpenConversation(ConversationKey::DirectMessage(
                _
            ))]
        ),
        "{actions:?}"
    );
    assert_eq!(live.rt.state.composer.body.text, "x");

    live.rt.state.login.open = true;
    settle(&mut live.rt);
    command(&mut live, 'k');
    assert!(
        live.rt.state.forward().is_none(),
        "nothing to go to over the login form"
    );
}

#[test]
fn message_keys_act_on_the_selected_message_only() {
    let mut live = live();
    for key in ["s", "e", "+", ">"] {
        type_key(&mut live, key);
    }
    assert!(taken(&mut live).is_empty(), "nothing is selected");
    assert!(live.rt.state.emoji_picker.is_none());

    let theirs = someone_elses(&live);
    select(&mut live, theirs);
    type_key(&mut live, "e");
    assert!(taken(&mut live).is_empty(), "not the user's to edit");
    type_key(&mut live, "s");
    assert_eq!(taken(&mut live), [UiAction::ToggleStar(theirs)]);
    type_key(&mut live, "+");
    let target = live.rt.state.emoji_picker.as_ref().map(|p| p.target);
    assert_eq!(target, Some(EmojiPickerTarget::Reaction(theirs)));
    press(&mut live.rt, Key::Escape);
    settle(&mut live.rt);

    let mine = own_messages(&live);
    select(&mut live, mine[0]);
    live.rt.update(|_, tx| tx.blur());
    settle(&mut live.rt);
    type_key(&mut live, "e");
    assert_eq!(taken(&mut live), [UiAction::BeginEditMessage(mine[0])]);

    select(&mut live, theirs);
    type_key(&mut live, ">");
    assert!(live.rt.state.composer.body.text.contains("```quote"));
    assert!(live.rt.state.composer.body.focused);
    taken(&mut live);
    let before = live.rt.state.composer.body.text.clone();
    type_key(&mut live, "s");
    assert_eq!(live.rt.state.composer.body.text, format!("{before}s"));
    assert!(!taken(&mut live).contains(&UiAction::ToggleStar(theirs)));
}

#[test]
fn up_in_an_empty_message_field_edits_the_last_own_message() {
    let mut live = live();
    let last = own_messages(&live).last().copied();
    live.rt.click("composer/body");
    live.rt.state.composer.body.replace_text(String::new());
    settle(&mut live.rt);
    taken(&mut live);
    press(&mut live.rt, Key::Up);
    assert_eq!(
        taken(&mut live),
        last.map(UiAction::BeginEditMessage).as_slice()
    );

    type_key(&mut live, "x");
    taken(&mut live);
    press(&mut live.rt, Key::Up);
    assert!(taken(&mut live).is_empty(), "the field has text");

    live.rt.state.composer.body.replace_text(String::new());
    live.rt.state.conversation.detached = true;
    settle(&mut live.rt);
    taken(&mut live);
    press(&mut live.rt, Key::Up);
    let actions = taken(&mut live);
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, UiAction::BeginEditMessage(_))),
        "the last message is not loaded"
    );
}

#[test]
fn font_size_chords_step_reset_and_stop_at_the_limits() {
    let mut live = live();
    command(&mut live, '=');
    command(&mut live, '+');
    assert_eq!(live.rt.state.shared.prefs.font_size_percent, Some(110));
    command(&mut live, '-');
    assert_eq!(live.rt.state.shared.prefs.font_size_percent, Some(105));
    command(&mut live, '0');
    assert_eq!(live.rt.state.shared.prefs.font_size_percent, None);
    assert_eq!(
        crate::intent::test_support::settings_changes(&live.rt.state).len(),
        4
    );

    for (key, limit) in [('=', FONT_SIZE_MAX), ('-', FONT_SIZE_MIN)] {
        live.rt.state.shared.prefs.font_size_percent = Some(limit);
        live.rt.state.drain_intents();
        command(&mut live, key);
        assert_eq!(live.rt.state.shared.prefs.font_size_percent, Some(limit));
        assert!(
            crate::intent::test_support::settings_changes(&live.rt.state).is_empty(),
            "nothing changed"
        );
        let back = if key == '=' { '-' } else { '=' };
        command(&mut live, back);
        assert!(matches!(
            crate::intent::test_support::settings_changes(&live.rt.state)[..],
            [SettingsChange::FontSize(Some(_))]
        ));
    }
}

#[test]
fn n_goes_through_the_unread_conversations_and_skips_the_open_one() {
    let mut live = live();
    let topic = |name: &str| ConversationKey::channel_topic(ChannelId(3), name);
    let open = live.rt.state.conversation.key.clone();
    let Some(open) = open else {
        panic!("the demo opens a Conversation");
    };
    live.change(|acct| {
        acct.unread.mark_all_read();
        acct.unread.add_message(MessageId(9003), &topic("newest"));
        acct.unread.add_message(MessageId(9002), &open);
        acct.unread.add_message(MessageId(9001), &topic("oldest"));
    });
    live.rt.state.drain_intents();
    type_key(&mut live, "n");
    assert_eq!(
        taken(&mut live),
        [UiAction::OpenConversation(topic("oldest"))]
    );
    live.change(|acct| acct.unread.mark_read(&[MessageId(9001)]));
    taken(&mut live);
    type_key(&mut live, "n");
    assert_eq!(
        taken(&mut live),
        [UiAction::OpenConversation(topic("newest"))],
        "wraps around"
    );
    live.change(|acct| acct.unread.mark_read(&[MessageId(9003)]));
    taken(&mut live);
    type_key(&mut live, "n");
    assert!(taken(&mut live).is_empty(), "only the open one is left");
}

#[test]
fn a_sender_opens_their_direct_message_and_a_time_shows_its_date() {
    let mut live = live();
    let theirs = someone_elses(&live);
    let sender = live
        .rt
        .state
        .conversation
        .messages
        .iter()
        .find(|m| m.id == theirs)
        .map(|m| m.sender_id);
    let me: Option<UserId> = live.rt.state.current_user;
    let row = format!("m{}/meta", theirs.0);
    let time = element(&live.rt, &format!("{row}/time"));
    let help = time.help.unwrap_or_default();
    assert!(help.contains("day, ") && help.contains("20"), "{help}");

    live.rt.click(&format!("{row}/sender"));
    settle(&mut live.rt);
    let expected = ConversationKey::direct_message(sender.into_iter().chain(me));
    assert_eq!(taken(&mut live), [UiAction::OpenConversation(expected)]);
    let Some(mine) = own_messages(&live).last().copied() else {
        panic!("the demo has a message of the user's");
    };
    select(&mut live, mine);
    let own_name = element(&live.rt, &format!("m{}/meta/sender", mine.0));
    assert_ne!(own_name.role, "button");
}

#[test]
fn the_new_messages_line_stays_at_the_first_unread_until_the_view_changes() {
    let mut app = demo_app_state();
    let acct = &mut app.accounts[0];
    acct.connection = ConnectionState::Connected;
    let Some(open) = acct.active_conversation.clone() else {
        panic!("the demo opens a Conversation");
    };
    acct.unread.mark_all_read();
    acct.unread.add_message(MessageId(104), &open);
    acct.unread.add_message(MessageId(105), &open);
    let mut live = Live::new(app);
    let at_104 = |live: &Live| divider(live).is_some_and(|path| path.contains("/m104/"));
    assert!(at_104(&live), "{:?}", divider(&live));

    live.change(|acct| acct.unread.mark_all_read());
    assert!(at_104(&live), "reading does not move it");
    live.change(|acct| acct.unread.add_message(MessageId(105), &open));
    assert!(at_104(&live));

    let elsewhere = ConversationKey::channel_topic(ChannelId(3), "elsewhere");
    live.change(|acct| {
        acct.unread.mark_all_read();
        acct.active_conversation = Some(elsewhere);
    });
    live.change(|acct| acct.active_conversation = Some(open.clone()));
    assert_eq!(divider(&live), None, "nothing is unread on the way back");
    live.change(|acct| acct.unread.add_message(MessageId(105), &open));
    assert_eq!(divider(&live), None, "a message that arrives while reading");

    live.change(|acct| acct.connection = ConnectionState::Offline);
    live.change(|acct| acct.connection = ConnectionState::Connected);
    let line = divider(&live);
    assert!(
        line.as_ref().is_some_and(|path| path.contains("/m105/")),
        "{line:?}"
    );
}

#[test]
fn moving_the_selection_scrolls_it_into_view() {
    let mut live = live();
    resize(&mut live.rt, (900.0, 320.0));
    let count = live.rt.state.conversation.messages.len();
    for _ in 0..count {
        type_key(&mut live, "k");
    }
    frames(&mut live.rt, 60);
    assert_eq!(live.rt.state.selected_message_index, Some(0));
    let first = live.rt.state.conversation.messages[0].id.0;
    let row = element(&live.rt, &format!("message-rows/m{first}")).rect;
    let list = element(&live.rt, "/messages").rect;
    assert!(
        row[1] + row[3] > list[1] && row[1] < list[1] + list[3],
        "{row:?} is not in {list:?}"
    );
}
