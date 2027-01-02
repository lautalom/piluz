//! The Inbox split view, the sidebar's people, and the Unread view beside them.

use rune::{Key, Pixels, Runtime, TextEdit};
use rune_i18n::TimeZone;
use zmodel::{
    AccountId, AccountState, ActiveView, AppState, ConnectionState, ConversationKey, DmPreview,
    MessageId, ModelInput, PresenceStatus, UiAction, UserId, UserPresence, UserSummary, reduce,
};

use crate::dm_inbox::format_compact_time;
use crate::i18n::Tr;
use crate::i18n::supported_locales;
use crate::layout_tests::{
    SHORT, TILED, assert_apart, assert_audit_clean, element, press, resize, settle, show, sized,
    type_text,
};
use crate::{
    DM_INBOX_PAGE, DM_INBOX_PEOPLE_CAP, DM_INBOX_PREVIEW, DM_INBOX_RECENT_AVATAR_CAP,
    DmPickerState, PiluzViewState, SIDEBAR_PEOPLE_CAP, SIDEBAR_PEOPLE_PREVIEW,
    demo_daily_driver_app_state, demo_dm_inbox_app_state,
};

const ME: UserId = UserId(10);
const IAGO: UserId = UserId(8);
const CORDELIA: UserId = UserId(9);
const PROSPERO: UserId = UserId(13);
const INBOX: ActiveView = ActiveView::Inbox { selected: None };
/// What the demo's clock says, in Unix seconds.
const NOW: i64 = 1_797_764_400;

type Window = Runtime<PiluzViewState>;

fn dm(others: &[UserId]) -> ConversationKey {
    ConversationKey::direct_message(others.iter().copied().chain([ME]))
}

/// The demo's model with `view` open.
fn demo_in(view: ActiveView) -> AppState {
    let mut app = demo_dm_inbox_app_state();
    let acct = &mut app.accounts[0];
    if view.conversation().is_none() {
        acct.messages.reset(None);
    }
    acct.set_active_view(Some(view));
    app
}

fn view_of(app: &AppState) -> PiluzViewState {
    let mut v = PiluzViewState::from_app_state(app);
    v.timestamp_tz = TimeZone::Utc;
    v.timestamp_now_secs = Some(NOW);
    v
}

fn row_labels(v: &PiluzViewState) -> Vec<&str> {
    v.dm_inbox_rows().map(|dm| dm.label.as_str()).collect()
}

fn people(v: &PiluzViewState) -> Vec<&str> {
    let names = v.dm_inbox_people.iter().map(|p| p.full_name.as_str());
    names.collect()
}

fn label_of(rt: &Window, key: &str) -> String {
    element(rt, key).label.unwrap_or_default()
}

/// Fails if anything in the main pane sticks out of it sideways, or if text that must not be cut
/// is.
fn assert_inside_the_pane(rt: &Window, what: &str) {
    let [left, _, width, _] = element(rt, "panes/dm-inbox").rect;
    for e in rt.elements() {
        let [x, _, w, _] = e.rect;
        if e.exiting || !e.path.contains("/dm-inbox/") {
            continue;
        }
        assert!(
            x >= left - 0.5 && x + w <= left + width + 0.5,
            "{what}: {} {:?} leaves the pane at {left} to {}",
            e.path,
            e.rect,
            left + width
        );
        let whole = ["dm-inbox-empty/", "start-new/text"];
        assert!(
            !(e.text_cut && whole.iter().any(|key| e.path.contains(key))),
            "{what}: {} is cut",
            e.path
        );
    }
}

/// The states the layout tests draw: nothing open, a Direct Message open, only unread ones, and a
/// search. The names are too long for their rows.
fn layout_states(locale: &str) -> Vec<(&'static str, PiluzViewState)> {
    let long = |mut app: AppState| {
        for (id, name) in [
            (IAGO, "Iago Bartholomew of the Venetian Arsenal and Cyprus"),
            (
                UserId(14),
                "Aaron Wolfeschlegelsteinhausenbergerdorff the Moor",
            ),
        ] {
            if let Some(user) = app.accounts[0].users.get_mut(&id) {
                user.full_name = name.to_owned();
            }
        }
        let mut v = view_of(&app);
        v.set_locale(locale);
        v.sync_from_app_state(&app);
        v
    };
    let open = long(demo_dm_inbox_app_state());
    let empty = long(demo_in(INBOX));
    let mut unread = empty.clone();
    unread.dm_inbox_unread_only = true;
    unread.refresh_dm_inbox();
    let mut search = empty.clone();
    search.dm_inbox_search = TextEdit::new("or");
    search.refresh_dm_inbox();
    let mut nothing = empty.clone();
    nothing.dm_inbox_search = TextEdit::new("nobody is called this");
    nothing.refresh_dm_inbox();
    vec![
        ("empty", empty),
        ("open", open),
        ("unread", unread),
        ("search", search),
        ("no match", nothing),
    ]
}

fn assert_inbox_fits(size: (f32, f32)) {
    let split = size == SHORT;
    let mut rt = sized(view_of(&demo_in(INBOX)), size);
    for locale in supported_locales() {
        for (state, v) in layout_states(locale) {
            let what = format!("{size:?} {locale} {state}");
            let open = v.conversation.key.is_some();
            let has_query = !v.dm_inbox_search.text.is_empty();
            show(&mut rt, v);
            assert_inside_the_pane(&rt, &what);
            assert_audit_clean(&rt, &what);
            assert_eq!(rt.find("dm-list").is_some(), split || !open, "{what}");
            assert_eq!(rt.find("dm-thread").is_some(), split || open, "{what}");
            if split || !open {
                let list = element(&rt, "dm-inbox/dm-list").rect;
                let mut keys = vec![
                    "dm-list/header/dm-inbox-new",
                    "dm-list/header/title",
                    "dm-list/header/dm-inbox-filter",
                    "search/dm-inbox-search",
                    "dm-list/dm-inbox-list",
                ];
                keys.extend(has_query.then_some("dm-inbox-search-clear"));
                assert_apart(&rt, &what, list, &keys);
                let title = element(&rt, "dm-list/header/title").rect;
                assert!(title[2] >= 64.0, "{what}: {title:?}");
                assert!(!element(&rt, "dm-inbox-filter/text").text_cut, "{what}");
            }
            if open {
                let header = element(&rt, "dm-thread-header").rect;
                let mut keys = vec![
                    "dm-thread-header/avatar",
                    "dm-thread-header/heading",
                    "dm-thread-header/mark-read",
                ];
                keys.extend((!split).then_some("dm-inbox-back"));
                keys.extend((size == TILED).then_some("dm-thread-header/toggle-sidebar"));
                assert_apart(&rt, &what, header, &keys);
                let heading = element(&rt, "dm-thread-header/heading").rect;
                assert!(heading[2] >= 95.5, "{what}: {heading:?}");
                let thread = element(&rt, "dm-inbox/dm-thread").rect;
                assert_apart(
                    &rt,
                    &what,
                    thread,
                    &[
                        "dm-thread-header",
                        "composer/body",
                        "controls/attach",
                        "controls/emoji",
                        "controls/send",
                    ],
                );
            }
        }
    }
}

fn assert_unread_fits(size: (f32, f32)) {
    let base = view_of(&demo_in(ActiveView::Unread));
    let mut rt = sized(base.clone(), size);
    for locale in supported_locales() {
        let mut v = base.clone();
        v.set_locale(locale);
        show(&mut rt, v);
        let what = format!("{size:?} {locale}");
        assert_audit_clean(&rt, &what);
        let pane = element(&rt, "panes/conversation").rect;
        for i in 0..5 {
            let (open, read) = (format!("unread-{i}/open"), format!("unread-{i}/mark-read"));
            assert_apart(&rt, &what, pane, &[&open, &read]);
        }
    }
}

#[test]
fn the_split_inbox_fits_in_every_locale() {
    assert_inbox_fits(SHORT);
}

#[test]
fn the_inbox_fits_in_a_tiled_window_in_every_locale() {
    assert_inbox_fits(TILED);
}

#[test]
fn the_unread_view_fits_in_small_windows_in_every_locale() {
    assert_unread_fits(SHORT);
    assert_unread_fits(TILED);
}

#[test]
fn inbox_and_unread_pass_the_audit_with_avatars_and_logos() {
    for size in [SHORT, TILED, (1024.0, 680.0)] {
        for (name, v) in [
            ("open", PiluzViewState::demo_dm_inbox()),
            ("empty", PiluzViewState::demo_dm_inbox_empty()),
            ("unread", PiluzViewState::demo_unread()),
        ] {
            let mut rt = sized(v, size);
            assert_audit_clean(&rt, &format!("{name} {size:?}"));
            if size == TILED {
                rt.click("toggle-sidebar");
                settle(&mut rt);
                assert_audit_clean(&rt, &format!("{name} {size:?}, sidebar"));
            }
        }
    }
}

#[test]
fn the_list_and_the_thread_take_turns_in_a_narrow_pane() {
    let mut rt = sized(view_of(&demo_dm_inbox_app_state()), SHORT);
    let list = element(&rt, "dm-inbox/dm-list").rect;
    let thread = element(&rt, "dm-inbox/dm-thread").rect;
    // The divider has the last of the list's 260 points.
    assert_eq!((list[2], thread[2]), (259.0, 429.0));
    assert!(rt.find("dm-inbox-back").is_none());

    resize(&mut rt, TILED);
    assert!(rt.find("dm-list").is_none());
    assert_eq!(element(&rt, "dm-inbox/dm-thread").rect[2], 461.0);
    rt.click("dm-inbox-back");
    assert_eq!(
        crate::intent::test_support::ui_actions(&rt.state),
        [UiAction::OpenView(INBOX)]
    );

    let mut rt = sized(view_of(&demo_in(INBOX)), TILED);
    assert!(rt.find("dm-thread").is_none());
    assert_eq!(element(&rt, "dm-inbox/dm-list").rect[2], 461.0);
    rt.click("dm-inbox-row-0");
    assert_eq!(
        crate::intent::test_support::ui_actions(&rt.state),
        [UiAction::OpenConversation(dm(&[IAGO]))]
    );
}

#[test]
fn rows_say_who_is_around_what_was_last_said_and_when() {
    let app = demo_in(INBOX);
    let v = view_of(&app);
    let rows = &v.sidebar.direct_messages;
    assert_eq!(rows.len(), 6);
    let preview = |i: usize| rows[i].preview_text.as_deref().unwrap_or_default();
    assert!(preview(0).starts_with("Great. "), "{}", preview(0));
    assert!(preview(1).starts_with("Cordelia Lear: Can"));
    assert!(preview(2).starts_with("You: Thanks"));
    assert!(preview(5).starts_with("You: Reading"));
    assert!(rows[1].is_group);
    assert_eq!((rows[1].presence, &rows[1].avatar_url), (None, &None));
    assert_eq!(rows[1].initials, "CH");
    assert_eq!(rows[0].presence, Some(PresenceStatus::Online));
    assert_eq!(rows[3].presence, Some(PresenceStatus::Idle));
    assert_eq!(rows[4].presence, Some(PresenceStatus::Offline));
    assert_eq!(rows[5].label, "Ada Lovelace (you)");
    assert_eq!(rows[5].initials, "AL");
    assert_eq!(
        rows[0].avatar_url.as_deref(),
        Some("https://chat.zune.test/user_avatars/2/demo/8.png")
    );

    let rt = sized(v, (1024.0, 680.0));
    assert_eq!(
        label_of(&rt, "dm-inbox-row-0"),
        "Iago, Online, 2 unread, Great. I will bring the printed copies to the review., now"
    );
    assert_eq!(
        label_of(&rt, "dm-inbox-person-14"),
        "Aaron Moor, Online",
        "the Chat chip is decoration"
    );
    assert_eq!(label_of(&rt, "person-8"), "Iago, Online, 2 unread");
}

#[test]
fn a_preview_names_its_sender_as_they_are_called_now() {
    let mut app = demo_in(INBOX);
    let acct = &mut app.accounts[0];
    let group = dm(&[CORDELIA, UserId(12)]);
    let set = |acct: &mut AccountState, sender: UserId, name: &str, text: &str| {
        let row = acct.dm_conversations.iter_mut().find(|d| d.key == group);
        if let Some(row) = row {
            row.preview = Some(DmPreview {
                message_id: MessageId(131),
                sender_id: sender,
                sender_name: name.to_owned(),
                preview_text: text.to_owned(),
                timestamp: NOW,
            });
        }
    };
    let shown = |app: &AppState| view_of(app).sidebar.direct_messages[1].preview_text.clone();
    set(acct, CORDELIA, "Cordelia Oldname", "hi");
    assert_eq!(shown(&app).as_deref(), Some("Cordelia Lear: hi"));
    set(&mut app.accounts[0], UserId(999), "Left Longago", "bye");
    assert_eq!(shown(&app).as_deref(), Some("Left Longago: bye"));
    // A lone image has no text.
    set(&mut app.accounts[0], CORDELIA, "Cordelia Lear", "");
    assert_eq!(shown(&app), None);

    set(&mut app.accounts[0], ME, "Ada Lovelace", "hola");
    let mut v = view_of(&app);
    v.set_locale("es");
    v.sync_from_app_state(&app);
    let row = &v.sidebar.direct_messages[1];
    assert_eq!(row.preview_text.as_deref(), Some("Tú: hola"));
}

#[test]
fn search_and_filter_apply_before_the_next_sync() {
    let mut rt = sized(view_of(&demo_in(INBOX)), (1024.0, 680.0));
    rt.click("dm-inbox-search");
    type_text(&mut rt, "ICÓNS");
    assert_eq!(row_labels(&rt.state), ["Cordelia Lear, Hamlet Prince"]);
    assert!(rt.find("dm-inbox-row-0").is_some() && rt.find("dm-inbox-row-1").is_none());
    assert!(rt.find("dm-inbox-people").is_none(), "nobody is called so");

    rt.click("dm-inbox-search-clear");
    assert_eq!(rt.state.dm_inbox_search.text, "");
    assert_eq!(row_labels(&rt.state).len(), 6);
    type_text(&mut rt, "moor");
    assert!(row_labels(&rt.state).is_empty());
    assert_eq!(people(&rt.state), ["Aaron Moor", "Othello Moor"]);
    settle(&mut rt);
    assert_eq!(
        element(&rt, "dm-inbox-no-rows").text.as_deref(),
        Some("No direct messages match this search.")
    );
    press(&mut rt, Key::Enter);
    assert_eq!(
        crate::intent::test_support::drain_ui_actions(&mut rt.state).pop(),
        Some(UiAction::OpenConversation(dm(&[UserId(14)]))),
        "Return opens the first match"
    );
    assert!(crate::intent::test_support::ui_actions(&rt.state).is_empty());

    rt.click("dm-inbox-search-clear");
    rt.click("dm-inbox-filter");
    settle(&mut rt);
    assert!(rt.state.dm_inbox_unread_only);
    assert_eq!(row_labels(&rt.state), ["Iago", "Desdemona Brabantio"]);
    assert!(rt.find("dm-inbox-people").is_none());
    assert_eq!(
        element(&rt, "dm-inbox-filter/text").text.as_deref(),
        Some("Unread")
    );
    // A search still finds people.
    rt.click("dm-inbox-search");
    type_text(&mut rt, "rosa");
    assert_eq!(people(&rt.state), ["Rosalind Arden"]);
    settle(&mut rt);
    assert!(rt.find("dm-inbox-person-19").is_some());
}

#[test]
fn a_direct_message_read_while_open_stays_in_the_unread_list() {
    let mut app = demo_dm_inbox_app_state();
    let mut v = view_of(&app);
    v.dm_inbox_unread_only = true;
    app.accounts[0].unread.mark_all_read();
    v.sync_from_app_state(&app);
    assert_eq!(row_labels(&v), ["Iago"]);
    app.accounts[0].set_active_view(Some(INBOX));
    v.sync_from_app_state(&app);
    assert!(row_labels(&v).is_empty());
    let rt = sized(v, SHORT);
    assert_eq!(
        element(&rt, "dm-inbox-no-rows").text.as_deref(),
        Some("No unread direct messages.")
    );
}

#[test]
fn people_go_online_first_and_recent_partners_lead_the_offline_ones() {
    let v = view_of(&demo_in(INBOX));
    let names: Vec<&str> = v
        .sidebar
        .people
        .iter()
        .map(|p| p.full_name.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "Aaron Moor",
            "Ada Lovelace (you)",
            "Beatrice Messina",
            "Iago",
            "Zoe Quinn",
            "Cordelia Lear",
            "Desdemona Brabantio",
            "Hamlet Prince",
            "Prospero Duke",
            "Othello Moor",
            "Polonius Elsinore",
            "Rosalind Arden",
        ]
    );
    assert_eq!(v.sidebar.total_people, 12);
    assert_eq!(v.sidebar.dm_unread, 4);
    // The Inbox lists the others.
    assert_eq!(
        people(&v),
        [
            "Aaron Moor",
            "Beatrice Messina",
            "Cordelia Lear",
            "Hamlet Prince",
            "Othello Moor",
            "Polonius Elsinore",
            "Rosalind Arden",
        ]
    );
}

#[test]
fn bots_and_namesakes_in_the_people_lists() {
    let mut app = demo_in(INBOX);
    let users = &mut app.accounts[0].users;
    let template = users[&IAGO].clone();
    let mut add = |id: u64, name: &str, is_bot: bool| {
        let user = UserSummary {
            id: UserId(id),
            full_name: name.to_owned(),
            is_bot,
            avatar_url: None,
            ..template.clone()
        };
        users.insert(user.id, user);
    };
    add(30, "Sam Smith", false);
    add(31, "Sam Smith", false);
    add(32, "Weather Bot", true);
    let mut v = view_of(&app);
    let listed: Vec<String> = v.sidebar.people.iter().map(|p| p.label()).collect();
    let lists = |name: &str| listed.iter().any(|label| label == name);
    assert!(lists("Sam Smith (#30)") && lists("Sam Smith (#31)"));
    assert!(!lists("Weather Bot"));
    assert_eq!(v.sidebar.total_people, 14, "bots do not count");
    v.dm_inbox_search = TextEdit::new("weather");
    v.refresh_dm_inbox();
    assert_eq!(people(&v), ["Weather Bot"], "a search finds them");
}

/// The size of the test Organization on zulip.com's own scale.
const MANY: u64 = 2_589;

fn large_organization() -> AppState {
    let mut acct = AccountState::new(AccountId("big".to_owned()), "https://big.zune.test/");
    acct.realm_name = "Big".to_owned();
    acct.user_id = Some(ME);
    acct.connection = ConnectionState::Connected;
    acct.server_clock_offset_secs = Some(NOW);
    for id in 1..=MANY {
        acct.users.insert(
            UserId(id),
            UserSummary {
                id: UserId(id),
                full_name: format!("Person {id:04}"),
                is_bot: false,
                is_active: true,
                avatar_url: Some(format!("/user_avatars/1/{id}.png")),
            },
        );
    }
    // 60 recent Direct Messages with people from the end of the alphabet, newest first.
    for (message, id) in (1_u64..).zip(MANY - 59..=MANY) {
        acct.note_dm(dm(&[UserId(id)]), MessageId(message));
    }
    acct.presence.insert(
        UserId(2_000),
        UserPresence {
            active_timestamp: Some(NOW),
            idle_timestamp: Some(NOW),
        },
    );
    acct.set_active_view(Some(INBOX));
    AppState {
        active_account: Some(acct.id.clone()),
        accounts: vec![acct],
        now_ms: 0,
        unix_secs: 0,
    }
}

#[test]
fn a_large_organization_keeps_the_lists_and_the_avatars_bounded() {
    let mut app = large_organization();
    let mut v = view_of(&app);
    assert_eq!(v.active_users.len(), 2_589);
    assert_eq!(v.sidebar.total_people, 2_589);
    assert_eq!(v.sidebar.people.len(), SIDEBAR_PEOPLE_CAP);
    assert_eq!(v.dm_inbox_people.len(), DM_INBOX_PEOPLE_CAP);
    let ids: Vec<u64> = v.sidebar.people.iter().map(|p| p.id.0).take(4).collect();
    assert_eq!(
        ids,
        [10, 2_000, MANY, MANY - 1],
        "online, then the partners"
    );
    let last = v.sidebar.people.last().map(|p| p.id.0);
    assert_eq!(last, Some(MANY - 47), "partners before strangers");

    let bound = DM_INBOX_RECENT_AVATAR_CAP + DM_INBOX_PEOPLE_CAP;
    assert_eq!(
        v.referenced_media_urls().len(),
        DM_INBOX_PREVIEW + DM_INBOX_PEOPLE_CAP
    );
    v.dm_inbox_search = TextEdit::new("person");
    v.refresh_dm_inbox();
    assert_eq!(v.dm_inbox_people.len(), DM_INBOX_PEOPLE_CAP);
    assert!(v.referenced_media_urls().len() <= bound);
    v.dm_inbox_search = TextEdit::new("person 0123");
    v.refresh_dm_inbox();
    assert_eq!(
        v.referenced_media_urls(),
        [
            "https://big.zune.test/user_avatars/1/123.png",
            "https://big.zune.test/user_avatars/1/10.png",
        ]
    );
    v.clear_dm_inbox_search();

    // The open Direct Message's avatar comes on top, once.
    let open = dm(&[UserId(MANY)]);
    app.accounts[0].set_active_view(Some(ActiveView::for_conversation(open)));
    v.sync_from_app_state(&app);
    assert_eq!(
        v.referenced_media_urls().len(),
        DM_INBOX_PREVIEW + DM_INBOX_PEOPLE_CAP
    );
    let stranger = dm(&[UserId(1_500)]);
    app.accounts[0].set_active_view(Some(ActiveView::for_conversation(stranger)));
    v.sync_from_app_state(&app);
    assert_eq!(
        v.referenced_media_urls().len(),
        DM_INBOX_PREVIEW + DM_INBOX_PEOPLE_CAP + 1
    );
    // Other views load only the signed-in user's own sidebar footer avatar.
    app.accounts[0].set_active_view(Some(ActiveView::Unread));
    v.sync_from_app_state(&app);
    assert_eq!(
        v.referenced_media_urls(),
        ["https://big.zune.test/user_avatars/1/10.png"]
    );

    let mut rt = sized(v, (1024.0, 2_400.0));
    assert!(!has(&rt, "/more-people"), "only under the whole list");
    rt.click("show-more-people");
    rt.click("more-people");
    assert_eq!(
        crate::intent::test_support::ui_actions(&rt.state),
        [UiAction::OpenView(INBOX)]
    );
}

/// The IDs of the people the sidebar draws, from the top.
fn sidebar_people(rt: &Window) -> Vec<u64> {
    let mut rows: Vec<_> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting && e.path.contains("/sidebar-lists/"))
        .filter_map(|e| {
            let id = e.path.rsplit('/').next()?.strip_prefix("person-")?;
            Some((e.rect[1], id.parse().ok()?))
        })
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows.into_iter().map(|(_, id)| id).collect()
}

/// A window tall enough to draw every row of the sidebar.
const TALL: (f32, f32) = (1024.0, 2_400.0);

fn has(rt: &Window, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.path.ends_with(key))
}

/// [`large_organization`] with only its first `n` people.
fn organization_of(n: u64) -> AppState {
    let mut app = large_organization();
    let acct = &mut app.accounts[0];
    acct.users.retain(|id, _| id.0 <= n);
    acct.dm_conversations.clear();
    app
}

#[test]
fn the_sidebar_lists_ten_people_until_asked_for_more() {
    let app = large_organization();
    let mut rt = sized(view_of(&app), TALL);
    let listed =
        |v: &PiluzViewState| -> Vec<u64> { v.sidebar.people.iter().map(|p| p.id.0).collect() };
    let all = listed(&rt.state);
    assert_eq!(all.len(), SIDEBAR_PEOPLE_CAP);
    assert_eq!(sidebar_people(&rt), all[..SIDEBAR_PEOPLE_PREVIEW]);
    assert_eq!(label_of(&rt, "show-more-people"), "Show more");
    assert!(!has(&rt, "show-fewer-people") && !has(&rt, "/more-people"));

    rt.click("show-more-people");
    settle(&mut rt);
    assert_eq!(sidebar_people(&rt), all);
    assert_eq!(label_of(&rt, "show-fewer-people"), "Show fewer");
    let top = |key: String| element(&rt, &key).rect[1];
    let person = |i: usize| top(format!("person-{}", all[i]));
    let fewer = top("show-fewer-people".to_owned());
    assert!(person(SIDEBAR_PEOPLE_PREVIEW - 1) < fewer && fewer < person(SIDEBAR_PEOPLE_PREVIEW));
    assert!(!has(&rt, "show-more-people") && has(&rt, "/more-people"));
    assert_eq!(
        label_of(&rt, "show-fewer-people-end"),
        "Show fewer, end of list"
    );
    // The choice outlives what the server sends.
    rt.update(move |v, _| v.sync_from_app_state(&app));
    settle(&mut rt);
    assert_eq!(sidebar_people(&rt).len(), SIDEBAR_PEOPLE_CAP);

    rt.click("show-fewer-people");
    settle(&mut rt);
    assert_eq!(sidebar_people(&rt), all[..SIDEBAR_PEOPLE_PREVIEW]);
    assert!(has(&rt, "show-more-people") && !has(&rt, "/more-people"));
    assert!(crate::intent::test_support::ui_actions(&rt.state).is_empty());
}

#[test]
fn the_keyboard_folds_and_unfolds_the_people_without_losing_its_place() {
    let mut rt = sized(view_of(&large_organization()), TALL);
    let focused = |rt: &Window| {
        let elements = rt.elements();
        let focused = elements.into_iter().find(|e| e.focused && !e.exiting);
        focused.and_then(|e| e.key).unwrap_or_default()
    };
    for _ in 0..200 {
        if focused(&rt) == "show-more-people" {
            break;
        }
        press(&mut rt, Key::Tab);
    }
    assert_eq!(focused(&rt), "show-more-people");
    press(&mut rt, Key::Enter);
    settle(&mut rt);
    assert_eq!(sidebar_people(&rt).len(), SIDEBAR_PEOPLE_CAP);
    assert_eq!(focused(&rt), "show-fewer-people");
    press(&mut rt, Key::Text(" ".to_owned()));
    settle(&mut rt);
    assert_eq!(sidebar_people(&rt).len(), SIDEBAR_PEOPLE_PREVIEW);
    assert_eq!(focused(&rt), "show-more-people");
}

#[test]
fn the_person_whose_direct_message_is_open_is_listed_past_the_tenth() {
    let mut app = large_organization();
    let all: Vec<u64> = view_of(&app)
        .sidebar
        .people
        .iter()
        .map(|p| p.id.0)
        .collect();
    for (index, extra) in [(10, true), (30, true), (3, false)] {
        let open = dm(&[UserId(all[index])]);
        app.accounts[0].set_active_view(Some(ActiveView::for_conversation(open)));
        let rt = sized(view_of(&app), TALL);
        let mut expected = all[..SIDEBAR_PEOPLE_PREVIEW].to_vec();
        if extra {
            expected.push(all[index]);
        }
        assert_eq!(sidebar_people(&rt), expected, "person {index} is open");
        let row = format!("sidebar-lists/person-{}", all[index]);
        assert!(element(&rt, &row).rect[1] < element(&rt, "show-more-people").rect[1]);
    }
    // A group Direct Message is nobody's row.
    let group = dm(&[UserId(all[20]), UserId(all[30])]);
    app.accounts[0].set_active_view(Some(ActiveView::for_conversation(group)));
    assert_eq!(
        sidebar_people(&sized(view_of(&app), TALL)),
        all[..SIDEBAR_PEOPLE_PREVIEW]
    );
}

/// An Organization of `n` people, all online and without Direct Messages, after the user opened
/// the one with the person at `index`. Also returns everyone's ID, in the order of the list.
fn open_the_first_message_with(n: u64, index: usize) -> (AppState, Vec<u64>) {
    let mut app = organization_of(n);
    let acct = &mut app.accounts[0];
    let around = UserPresence {
        active_timestamp: Some(NOW),
        idle_timestamp: Some(NOW),
    };
    acct.presence = acct.users.keys().map(|id| (*id, around)).collect();
    let v = view_of(&app);
    assert!(v.sidebar.direct_messages.is_empty());
    assert!(
        v.active_users
            .iter()
            .all(|u| u.presence == PresenceStatus::Online)
    );
    let ids = v.active_users.iter().map(|u| u.id.0).collect::<Vec<_>>();
    let open = dm(&[UserId(ids[index])]);
    let open = ModelInput::Ui(UiAction::OpenConversation(open));
    reduce(&mut app, open);
    (app, ids)
}

#[test]
fn opening_a_direct_message_nobody_wrote_in_lists_its_person() {
    for index in [10, 49] {
        let (app, ids) = open_the_first_message_with(50, index);
        let v = view_of(&app);
        assert!(v.sidebar.direct_messages.is_empty(), "still no messages");
        let active: Vec<u64> = v
            .sidebar
            .people
            .iter()
            .filter(|p| p.active)
            .map(|p| p.id.0)
            .collect();
        assert_eq!(active, [ids[index]]);
        let mut rt = sized(v, TALL);
        let mut expected = ids[..SIDEBAR_PEOPLE_PREVIEW].to_vec();
        expected.push(ids[index]);
        assert_eq!(sidebar_people(&rt), expected, "person {index}, folded");
        rt.click("show-more-people");
        settle(&mut rt);
        assert_eq!(sidebar_people(&rt), ids, "person {index}, unfolded");
    }
}

#[test]
fn the_open_person_past_the_cap_takes_the_last_row() {
    let (app, ids) = open_the_first_message_with(60, 54);
    let v = view_of(&app);
    assert_eq!(v.sidebar.people.len(), SIDEBAR_PEOPLE_CAP);
    assert_eq!(v.sidebar.total_people, 60);
    let mut rt = sized(v, TALL);
    let mut folded = ids[..SIDEBAR_PEOPLE_PREVIEW].to_vec();
    folded.push(ids[54]);
    assert_eq!(sidebar_people(&rt), folded);
    rt.click("show-more-people");
    settle(&mut rt);
    let mut all = ids[..SIDEBAR_PEOPLE_CAP - 1].to_vec();
    all.push(ids[54]);
    assert_eq!(sidebar_people(&rt), all);
    assert!(has(&rt, "/more-people"));
}

#[test]
fn eleven_people_with_the_eleventh_open_have_nothing_to_unfold() {
    let (app, ids) = open_the_first_message_with(11, 10);
    let mut rt = sized(view_of(&app), TALL);
    let nothing_to_press = |rt: &Window| {
        assert_eq!(sidebar_people(rt), ids);
        assert!(!has(rt, "show-more-people") && !has(rt, "show-fewer-people"));
        assert!(!has(rt, "/more-people"));
    };
    nothing_to_press(&rt);
    // Unfolded before they were opened, the list has nothing to fold either.
    rt.update(|v, _| v.list_all_people(true));
    settle(&mut rt);
    nothing_to_press(&rt);

    let (app, _) = open_the_first_message_with(11, 0);
    let rt = sized(view_of(&app), TALL);
    assert_eq!(sidebar_people(&rt), ids[..SIDEBAR_PEOPLE_PREVIEW]);
    assert!(has(&rt, "show-more-people"));
}

#[test]
fn an_organization_of_ten_has_nothing_to_unfold() {
    for (n, folds) in [(9, false), (10, false), (11, true)] {
        let app = organization_of(n);
        let v = view_of(&app);
        assert_eq!(v.sidebar.people.len() as u64, n);
        let rt = sized(v, TALL);
        assert_eq!(sidebar_people(&rt).len() as u64, n.min(10), "{n} people");
        assert_eq!(has(&rt, "show-more-people"), folds, "{n} people");
        assert!(!has(&rt, "show-fewer-people") && !has(&rt, "/more-people"));
    }
    // Unfolded, eleven are all there are.
    let mut rt = sized(view_of(&organization_of(11)), TALL);
    rt.click("show-more-people");
    settle(&mut rt);
    assert_eq!(sidebar_people(&rt).len(), 11);
    assert!(has(&rt, "show-fewer-people") && !has(&rt, "/more-people"));
}

#[test]
fn each_organization_remembers_whether_its_people_are_unfolded() {
    let mut app = large_organization();
    let mut second = large_organization().accounts.remove(0);
    let (big, other) = (app.accounts[0].id.clone(), AccountId("other".to_owned()));
    second.id = other.clone();
    app.accounts.push(second);
    let mut rt = sized(view_of(&app), TALL);
    rt.click("show-more-people");
    settle(&mut rt);
    for (account, count) in [(&other, SIDEBAR_PEOPLE_PREVIEW), (&big, SIDEBAR_PEOPLE_CAP)] {
        app.active_account = Some(account.clone());
        let shown = app.clone();
        rt.update(move |v, _| v.sync_from_app_state(&shown));
        settle(&mut rt);
        assert_eq!(sidebar_people(&rt).len(), count, "{account:?}");
    }
    assert_eq!(rt.state.sidebar_people_expanded.get(&big), Some(&true));
    assert!(!rt.state.sidebar_people_expanded.contains_key(&other));
}

#[test]
fn the_unfolded_people_pass_the_audit_in_every_locale() {
    let mut rt = sized(view_of(&large_organization()), TALL);
    for locale in supported_locales() {
        let app = large_organization();
        for unfolded in [false, true] {
            let mut v = view_of(&app);
            v.set_locale(locale);
            v.sync_from_app_state(&app);
            v.list_all_people(unfolded);
            show(&mut rt, v);
            let key = if unfolded {
                "show-fewer-people"
            } else {
                "show-more-people"
            };
            assert!(!element(&rt, &format!("{key}/text")).text_cut, "{locale}");
            assert_audit_clean(&rt, &format!("{locale} {key}"));
        }
    }
}

/// Every key typed in the search builds the view again, so only the rows near those on screen are
/// built.
#[test]
fn a_thousand_direct_messages_build_few_rows() {
    let mut app = large_organization();
    for (message, id) in (100_u64..).zip(1_000..1_940) {
        app.accounts[0].note_dm(dm(&[UserId(id)]), MessageId(message));
    }
    let mut v = view_of(&app);
    v.dm_inbox_limit = 1_000;
    v.refresh_dm_inbox();
    let mut rt = sized(v, SHORT);
    assert_eq!(rt.state.dm_inbox_rows().count(), 1_000);
    assert!(!rt.state.dm_inbox_has_more);
    let built = |rt: &Window| {
        let paths = rt.elements().into_iter().filter(|e| !e.exiting);
        let rows = paths.filter_map(|e| e.key);
        rows.filter(|key| key.starts_with("dm-inbox-row-")).count()
    };
    assert!((7..60).contains(&built(&rt)), "{}", built(&rt));
    assert_audit_clean(&rt, "a thousand");
    let list = element(&rt, "dm-inbox-list").rect;

    rt.click("dm-inbox-search");
    let start = std::time::Instant::now();
    type_text(&mut rt, "person");
    let six = start.elapsed();
    assert_eq!(rt.state.dm_inbox_rows().count(), 1_000);
    assert!(built(&rt) < 60, "{}", built(&rt));
    println!(
        "a key in the search of 1,000 Direct Messages: {:?}",
        six / 6
    );
    // Far above what it takes, for a busy machine. All the rows took seconds.
    assert!(six.as_secs() < 3, "{six:?}");

    // The end is within reach, with the people under it.
    let (x, y) = (list[0] + 50.0, list[1] + 50.0);
    rt.pointer_move(x, y);
    for _ in 0..80 {
        rt.wheel(x, y, -2_000.0);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt);
    // Without the search's "Show fewer" bar under it, the list is taller than it was.
    let list = element(&rt, "dm-inbox-list").rect;
    let last = rt.state.dm_inbox_people.last().map(|p| p.id.0);
    let last = format!("dm-inbox-person-{}", last.unwrap_or_default());
    let person = element(&rt, &last).rect;
    assert!(
        crate::layout_tests::within(person, list),
        "{person:?} in {list:?}"
    );
    assert!(built(&rt) < 60, "{}", built(&rt));
}

/// The IDs of the people whose Direct Messages the Inbox lists, from the top.
fn listed(v: &PiluzViewState) -> Vec<u64> {
    let id = |key: &ConversationKey| match key {
        ConversationKey::DirectMessage(users) => users.iter().find(|id| **id != ME).copied(),
        ConversationKey::ChannelTopic { .. } => None,
    };
    let ids = v.dm_inbox_rows().filter_map(|dm| id(&dm.key));
    ids.map(|id| id.0).collect()
}

/// [`large_organization`] with Direct Messages with 100 people. Person 1,100 wrote last, and person
/// 1,001 the longest ago.
fn a_hundred_dms() -> AppState {
    let mut app = large_organization();
    app.accounts[0].dm_conversations.clear();
    for id in 1_001..=1_100 {
        app.accounts[0].note_dm(dm(&[UserId(id)]), MessageId(id));
    }
    app
}

fn newest(n: u64) -> Vec<u64> {
    (1_101 - n..=1_100).rev().collect()
}

#[test]
fn the_inbox_lists_recent_direct_messages_a_page_at_a_time() {
    let mut app = a_hundred_dms();
    let mut rt = sized(view_of(&app), TALL);
    assert_eq!(DM_INBOX_PREVIEW, 6);
    assert_eq!(DM_INBOX_PAGE, 40);
    assert_eq!(listed(&rt.state), newest(6));
    let more = element(&rt, "dm-inbox-more");
    assert_eq!(more.label.as_deref(), Some("Show more, Direct messages"));
    assert_eq!(
        element(&rt, "dm-inbox-more/text").text.as_deref(),
        Some("Show more")
    );
    let top = |rt: &Window, key: &str| element(rt, key).rect[1];
    assert!(top(&rt, "dm-inbox-row-5") < more.rect[1]);
    assert!(!has(&rt, "dm-inbox-fewer"));
    assert_eq!(rt.state.dm_inbox_people.len(), DM_INBOX_PEOPLE_CAP);

    rt.click("dm-inbox-more");
    settle(&mut rt);
    assert_eq!(listed(&rt.state), newest(46));
    assert!(rt.state.dm_inbox_can_collapse());
    // A new message moves its Conversation to the top and keeps the pages.
    app.accounts[0].note_dm(dm(&[UserId(1_001)]), MessageId(2_000));
    rt.state.sync_from_app_state(&app);
    assert_eq!(listed(&rt.state).len(), 46);
    assert_eq!(listed(&rt.state)[..2], [1_001, 1_100]);

    rt.state.list_more_dms();
    assert_eq!(listed(&rt.state).len(), 86);
    rt.state.list_more_dms();
    assert_eq!(listed(&rt.state).len(), 100);
    settle(&mut rt);
    assert!(!rt.state.dm_inbox_has_more && !has(&rt, "dm-inbox-more"));
    assert!(rt.state.dm_inbox_can_collapse());

    // Collapsing returns to the top 6.
    rt.state.list_fewer_dms();
    settle(&mut rt);
    assert_eq!(listed(&rt.state).len(), DM_INBOX_PREVIEW);
    assert!(has(&rt, "dm-inbox-more") && !has(&rt, "dm-inbox-fewer"));

    // Another Organization starts with the preview count.
    let other = AccountId("other".to_owned());
    let mut second = app.accounts[0].clone();
    second.id = other.clone();
    app.accounts.push(second);
    app.active_account = Some(other);
    rt.state.sync_from_app_state(&app);
    assert_eq!(listed(&rt.state).len(), DM_INBOX_PREVIEW);
}

#[test]
fn show_fewer_collapses_an_expanded_inbox() {
    let mut app = a_hundred_dms();
    app.accounts[0].dm_conversations.truncate(10);
    let mut rt = sized(view_of(&app), TALL);
    assert_eq!(listed(&rt.state).len(), DM_INBOX_PREVIEW);
    assert!(has(&rt, "dm-inbox-more") && !has(&rt, "dm-inbox-fewer"));
    rt.click("dm-inbox-more");
    settle(&mut rt);
    assert_eq!(listed(&rt.state).len(), 10);
    assert!(!has(&rt, "dm-inbox-more") && has(&rt, "dm-inbox-fewer"));
    let (list, fewer) = (
        element(&rt, "dm-inbox-list").rect,
        element(&rt, "dm-inbox-fewer").rect,
    );
    assert!(fewer[1] >= list[1] + list[3], "under the list, not in it");
    rt.click("dm-inbox-fewer");
    settle(&mut rt);
    assert_eq!(listed(&rt.state).len(), DM_INBOX_PREVIEW);
    assert!(has(&rt, "dm-inbox-more") && !has(&rt, "dm-inbox-fewer"));
}

#[test]
fn a_short_list_has_no_button_for_more() {
    let mut app = a_hundred_dms();
    app.accounts[0].dm_conversations.truncate(DM_INBOX_PREVIEW);
    let v = view_of(&app);
    assert_eq!(listed(&v).len(), DM_INBOX_PREVIEW);
    assert!(!v.dm_inbox_has_more);
    assert!(!v.dm_inbox_can_collapse());
    assert!(!view_of(&demo_in(INBOX)).dm_inbox_has_more);
}

#[test]
fn unread_and_open_direct_messages_past_the_page_are_listed() {
    let mut app = a_hundred_dms();
    let acct = &mut app.accounts[0];
    acct.unread
        .add_message(MessageId(1_005), &dm(&[UserId(1_005)]));
    acct.set_active_view(Some(ActiveView::for_conversation(dm(&[UserId(1_002)]))));
    let mut v = view_of(&app);
    let mut expected = newest(DM_INBOX_PREVIEW as u64);
    expected.extend([1_005, 1_002]);
    assert_eq!(listed(&v), expected);
    assert!(v.dm_inbox_has_more);
    let wanted = v.dm_previews_wanted();
    assert_eq!(wanted.len(), DM_INBOX_PREVIEW + 2);
    assert!(wanted.contains(&&dm(&[UserId(1_005)])));

    v.dm_inbox_unread_only = true;
    v.refresh_dm_inbox();
    assert_eq!(listed(&v), [1_005, 1_002]);
    assert!(!v.dm_inbox_has_more, "there are no others");
    let rt = sized(v, SHORT);
    assert!(!has(&rt, "dm-inbox-more"));
}

#[test]
fn a_search_goes_past_the_page() {
    let mut app = a_hundred_dms();
    let acct = &mut app.accounts[0];
    let old = dm(&[UserId(1_003)]);
    let preview = DmPreview {
        message_id: MessageId(1_003),
        sender_id: UserId(1_003),
        sender_name: "Person 1003".to_owned(),
        preview_text: "the walrus is asleep".to_owned(),
        timestamp: NOW,
    };
    acct.apply_dm_preview(&old, preview);
    if let Some(user) = acct.users.get_mut(&UserId(1_004)) {
        user.full_name = "Beatrice Messina".to_owned();
    }
    let mut v = view_of(&app);
    assert_eq!(listed(&v).len(), DM_INBOX_PREVIEW);
    for (query, id) in [
        ("person 1002", 1_002),
        ("walrus", 1_003),
        ("beatrcie", 1_004),
    ] {
        v.dm_inbox_search = TextEdit::new(query);
        v.refresh_dm_inbox();
        assert_eq!(listed(&v), [id], "{query}");
        assert!(!v.dm_inbox_has_more);
        assert_eq!(v.dm_previews_wanted().len(), 100, "previews are searched");
    }
    v.clear_dm_inbox_search();
    assert_eq!(
        listed(&v),
        newest(DM_INBOX_PREVIEW as u64),
        "back to the preview"
    );
    app.accounts[0].set_active_view(Some(ActiveView::Unread));
    v.sync_from_app_state(&app);
    assert!(v.dm_previews_wanted().is_empty(), "not in the Inbox");
}

/// Pressed from the keyboard, the button hands its focus to the first row it added.
#[test]
fn show_more_passes_its_focus_to_the_first_new_row() {
    let mut rt = sized(view_of(&a_hundred_dms()), TALL);
    let focused = |rt: &Window| {
        let focused = rt.elements().into_iter().find(|e| e.focused && !e.exiting);
        focused.and_then(|e| e.key).unwrap_or_default()
    };
    rt.update(|_, tx| tx.focus("dm-inbox-row-5", true));
    settle(&mut rt);
    press(&mut rt, Key::Tab);
    assert_eq!(focused(&rt), "dm-inbox-actions-5");
    press(&mut rt, Key::Tab);
    assert_eq!(focused(&rt), "dm-inbox-more");
    press(&mut rt, Key::Enter);
    settle(&mut rt);
    assert_eq!(focused(&rt), "dm-inbox-row-6");
}

#[test]
fn show_more_fits_in_every_locale() {
    let app = a_hundred_dms();
    let mut rt = sized(view_of(&app), TALL);
    for locale in supported_locales() {
        let mut v = view_of(&app);
        v.set_locale(locale);
        v.sync_from_app_state(&app);
        show(&mut rt, v);
        assert!(!element(&rt, "dm-inbox-more/text").text_cut, "{locale}");
        assert_audit_clean(&rt, locale);
    }
}

/// Six people, of whom those in `with_dm` have a Direct Message, the last of them the newest.
fn garcias(with_dm: &[u64]) -> AppState {
    let mut app = large_organization();
    let acct = &mut app.accounts[0];
    acct.dm_conversations.clear();
    acct.users.retain(|id, _| *id == ME);
    for (id, name) in [
        (21, "García Accented"),
        (22, "Garcia Plain"),
        (23, "Mia García"),
        (24, "Gacria Swapped"),
        (25, "Karcis Two"),
        (26, "Unrelated Person"),
    ] {
        let user = UserSummary {
            id: UserId(id),
            full_name: name.to_owned(),
            is_bot: false,
            is_active: true,
            avatar_url: None,
        };
        acct.users.insert(user.id, user);
    }
    for (message, id) in (1..).zip(with_dm) {
        acct.note_dm(dm(&[UserId(*id)]), MessageId(message));
    }
    app
}

#[test]
fn the_best_matches_lead_the_direct_messages_and_the_people() {
    let mut app = garcias(&[21, 22, 23, 24, 25, 26]);
    let said = DmPreview {
        message_id: MessageId(6),
        sender_id: UserId(26),
        sender_name: "Unrelated Person".to_owned(),
        preview_text: "ask garcía".to_owned(),
        timestamp: NOW,
    };
    app.accounts[0].apply_dm_preview(&dm(&[UserId(26)]), said);
    let mut v = view_of(&app);
    assert_eq!(listed(&v), [26, 25, 24, 23, 22, 21], "newest first");
    let mut find = |query: &str| {
        v.dm_inbox_search = TextEdit::new(query);
        v.refresh_dm_inbox();
        let people = v.dm_inbox_people.iter().map(|p| p.id.0).collect();
        (listed(&v), people)
    };
    let (dms, people): (_, Vec<u64>) = find("garcía");
    assert_eq!(dms, [21, 22, 23, 24, 25, 26], "the message comes last");
    assert_eq!(people, [21, 22, 23, 24, 25]);
    // A preview is not searched for typos, and neither is anything for two characters.
    assert_eq!(find("akss"), (vec![], vec![]));
    assert_eq!(find("agrcia"), (vec![23, 22, 21, 24], vec![23, 22, 21, 24]));
    assert_eq!(find("qz"), (vec![], vec![]));
    assert_eq!(find("qwertyui"), (vec![], vec![]));
}

/// What follows Return is typed to whoever it opens.
#[test]
fn return_prefers_the_name_typed_to_a_direct_message_with_a_close_one() {
    for (with_dm, opened) in [(&[24][..], 22), (&[24, 21][..], 21)] {
        let mut rt = sized(view_of(&garcias(with_dm)), SHORT);
        rt.click("dm-inbox-search");
        type_text(&mut rt, "garcia");
        press(&mut rt, Key::Enter);
        assert_eq!(
            crate::intent::test_support::ui_actions(&rt.state),
            [UiAction::OpenConversation(dm(&[UserId(opened)]))]
        );
    }
    let mut rt = sized(view_of(&garcias(&[21])), SHORT);
    rt.click("dm-inbox-search");
    type_text(&mut rt, "gacira");
    press(&mut rt, Key::Enter);
    assert_eq!(
        crate::intent::test_support::ui_actions(&rt.state),
        [UiAction::OpenConversation(dm(&[UserId(21)]))],
        "nobody is called so"
    );
}

#[test]
fn return_prefers_the_name_typed_to_a_direct_message_that_only_says_it() {
    for (with_dm, typed, opened) in [
        (&[26][..], "garcia", 22),
        (&[26, 21][..], "garcia", 21),
        (&[26][..], "gacira", 26),
        (&[26][..], "abundant", 26),
    ] {
        let mut app = garcias(with_dm);
        let said = DmPreview {
            message_id: MessageId(1),
            sender_id: UserId(26),
            sender_name: "Unrelated Person".to_owned(),
            preview_text: "abundant garcia gacira".to_owned(),
            timestamp: NOW,
        };
        app.accounts[0].apply_dm_preview(&dm(&[UserId(26)]), said);
        let mut rt = sized(view_of(&app), SHORT);
        rt.click("dm-inbox-search");
        type_text(&mut rt, typed);
        press(&mut rt, Key::Enter);
        assert_eq!(
            crate::intent::test_support::ui_actions(&rt.state),
            [UiAction::OpenConversation(dm(&[UserId(opened)]))],
            "{typed} with {with_dm:?}"
        );
    }
}

/// The name before a preview says who wrote it. It is not part of the message.
#[test]
fn the_search_reads_previews_without_the_name_before_them() {
    let mut v = view_of(&demo_in(INBOX));
    let own = v.dm_inbox_rows().any(|dm| {
        dm.preview_text
            .as_deref()
            .is_some_and(|text| text.starts_with("You: Thanks"))
    });
    assert!(own, "the demo has one");
    let mut find = |query: &str| {
        v.dm_inbox_search = TextEdit::new(query);
        v.refresh_dm_inbox();
        row_labels(&v)
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    // "you" alone finds the notes to oneself, "Ada Lovelace (you)".
    assert_eq!(find("you: thanks"), Vec::<String>::new());
    assert_eq!(find("thanks, the crash"), ["Zoe Quinn"]);
    assert_eq!(find("lear: can one"), Vec::<String>::new());
    assert_eq!(find("can one of"), ["Cordelia Lear, Hamlet Prince"]);
}

#[test]
fn resolved_avatar_urls_are_remembered_and_follow_changes() {
    let mut app = large_organization();
    let mut v = view_of(&app);
    assert_eq!(v.avatar_urls.len(), 2_589);
    for round in 0..3 {
        for user in app.accounts[0].users.values_mut() {
            user.avatar_url = Some(format!("/user_avatars/1/{}-{round}.png", user.id.0));
        }
        v.sync_from_app_state(&app);
        assert!(v.avatar_urls.len() <= 3 * 2_589, "old URLs go");
        assert_eq!(
            v.active_users[0].avatar_url.as_deref(),
            Some(format!("https://big.zune.test/user_avatars/1/1-{round}.png").as_str())
        );
    }
    // The same relative URL on another server.
    app.accounts[0].realm_url = "https://other.zune.test/".to_owned();
    v.sync_from_app_state(&app);
    let url = v.active_users[0].avatar_url.clone().unwrap_or_default();
    assert!(url.starts_with("https://other.zune.test/"), "{url}");
}

#[test]
fn time_alone_changes_who_is_around() {
    let mut app = demo_in(INBOX);
    let v = view_of(&app);
    assert!(!v.presence_status_changed(&app));
    let threshold = app.accounts[0].presence_offline_threshold_secs;
    app.now_ms = (threshold - 60) * 1000;
    assert!(!v.presence_status_changed(&app), "nobody is late yet");
    app.now_ms = (threshold + 60) * 1000;
    assert!(v.presence_status_changed(&app));
    let later = view_of(&app);
    assert!(!later.presence_status_changed(&app));
    assert_eq!(
        later.sidebar.direct_messages[0].presence,
        Some(PresenceStatus::Offline)
    );
    assert!(!v.presence_status_changed(&AppState::default()));
}

#[test]
fn nobody_has_a_status_while_the_organization_has_presence_off() {
    let mut app = demo_dm_inbox_app_state();
    app.accounts[0].presence_disabled = true;
    let v = view_of(&app);
    assert!(v.sidebar.presence_disabled);
    assert!(
        v.sidebar
            .direct_messages
            .iter()
            .all(|d| d.presence.is_none())
    );
    app.now_ms = 10_000_000;
    assert!(!v.presence_status_changed(&app));
    let rt = sized(v, (1024.0, 680.0));
    assert_eq!(label_of(&rt, "person-8"), "Iago, 2 unread");
    assert!(rt.find("person-8/dot").is_none());
    assert!(rt.find("dm-inbox-row-0/avatar/presence").is_none());
    assert!(rt.find("dm-inbox-person-14/text/status").is_none());
    assert!(rt.find("dm-thread-header/heading/title").is_some());
    assert!(rt.find("dm-thread-header/heading/subtitle").is_none());
}

#[test]
fn a_direct_message_nobody_wrote_in_yet_has_a_header() {
    let mut app = demo_in(ActiveView::for_conversation(dm(&[UserId(14)])));
    app.accounts[0].messages.reset(Some(dm(&[UserId(14)])));
    let v = view_of(&app);
    assert!(v.sidebar.direct_messages.iter().all(|d| !d.active));
    let open = v.open_dm();
    let open = open.as_ref();
    assert_eq!(open.map(|d| d.initials.as_str()), Some("AM"));
    assert_eq!(open.and_then(|d| d.presence), Some(PresenceStatus::Online));
    assert!(open.is_some_and(|d| d.avatar_url.is_some()));
    let rt = sized(v, SHORT);
    assert_eq!(
        element(&rt, "heading/title").text.as_deref(),
        Some("Aaron Moor")
    );
    assert!(rt.find("dm-thread/empty-state").is_some());
    assert!(rt.find("composer/body").is_some());
}

#[test]
fn slash_and_escape_work_the_inbox_search() {
    let mut rt = sized(view_of(&demo_dm_inbox_app_state()), SHORT);
    type_text(&mut rt, "/");
    type_text(&mut rt, "zoe");
    assert_eq!(rt.state.dm_inbox_search.text, "zoe");
    assert_eq!(rt.state.search.text, "");
    press(&mut rt, Key::Escape);
    assert_eq!(rt.state.dm_inbox_search.text, "", "cleared first");
    assert_eq!(row_labels(&rt.state).len(), 6);
    assert!(rt.state.dm_inbox_search.focused);
    press(&mut rt, Key::Escape);
    assert!(!rt.state.dm_inbox_search.focused, "then left");
    assert!(crate::intent::test_support::ui_actions(&rt.state).is_empty());

    // Text left in the search goes from anywhere but another field.
    rt.click("dm-inbox-search");
    type_text(&mut rt, "zoe");
    rt.click("composer/body");
    press(&mut rt, Key::Escape);
    assert_eq!(rt.state.dm_inbox_search.text, "zoe");

    // Whatever is on top goes first.
    rt.state
        .open_overlay(crate::ActiveOverlay::DmPicker(DmPickerState::new()));
    press(&mut rt, Key::Escape);
    assert!(rt.state.dm_picker().is_none());
    assert_eq!(rt.state.dm_inbox_search.text, "zoe");
}

#[test]
fn slash_goes_back_to_the_list_when_the_thread_took_its_place() {
    let mut app = demo_dm_inbox_app_state();
    let mut rt = sized(view_of(&app), TILED);
    type_text(&mut rt, "/");
    assert_eq!(
        crate::intent::test_support::drain_ui_actions(&mut rt.state),
        [UiAction::OpenView(INBOX)]
    );
    app.accounts[0].set_active_view(Some(INBOX));
    rt.update(move |s, _| s.sync_from_app_state(&app));
    settle(&mut rt);
    type_text(&mut rt, "zoe");
    assert_eq!(rt.state.dm_inbox_search.text, "zoe");
    assert_eq!(row_labels(&rt.state), ["Zoe Quinn"]);
}

#[test]
fn both_new_chat_buttons_open_the_picker_ready_to_type() {
    for key in ["dm-inbox-new", "dm-inbox-start-new"] {
        let mut rt = sized(view_of(&demo_in(INBOX)), SHORT);
        rt.click(key);
        settle(&mut rt);
        type_text(&mut rt, "ros");
        let picker = rt.state.dm_picker();
        assert_eq!(picker.map(|p| p.search.text.as_str()), Some("ros"), "{key}");
        press(&mut rt, Key::Enter);
        assert_eq!(
            crate::intent::test_support::ui_actions(&rt.state),
            [UiAction::OpenConversation(dm(&[UserId(19)]))]
        );
    }
}

#[test]
fn sidebar_people_open_their_direct_message() {
    let mut rt = sized(
        view_of(&demo_in(ActiveView::CombinedFeed)),
        (1024.0, 1200.0),
    );
    rt.click("person-13");
    assert_eq!(
        crate::intent::test_support::drain_ui_actions(&mut rt.state).pop(),
        Some(UiAction::OpenConversation(dm(&[PROSPERO])))
    );
    // The demo has twelve, and the user is among the first ten.
    rt.click("person-10");
    assert_eq!(
        crate::intent::test_support::drain_ui_actions(&mut rt.state).pop(),
        Some(UiAction::OpenConversation(ConversationKey::direct_message(
            [ME]
        ))),
        "notes to oneself"
    );
    rt.click("show-more-people");
    settle(&mut rt);
    assert!(!has(&rt, "/more-people"), "all of them are listed");
}

/// However a Direct Message is opened, the keys that follow are its text.
#[test]
fn typing_goes_to_the_direct_message_just_opened() {
    type Way = (&'static str, fn(&mut Window));
    let ways: [Way; 4] = [
        ("row", |rt| rt.click("dm-inbox-row-1")),
        ("person", |rt| {
            rt.state.dm_inbox_search = TextEdit::new("cordelia");
            rt.state.refresh_dm_inbox();
            settle(rt);
            rt.click("dm-inbox-person-9");
        }),
        ("search", |rt| {
            type_text(rt, "/");
            type_text(rt, "zoe");
            press(rt, Key::Enter);
        }),
        ("sidebar", |rt| {
            rt.state.sidebar_open = Some(true);
            settle(rt);
            let (x, y) = rt.find("sidebar-lists").unwrap_or_default();
            rt.pointer_move(x, y);
            for _ in 0..20 {
                rt.wheel(x, y, -80.0);
                rt.frame(1.0 / 60.0);
            }
            crate::tests::tap(rt, "sidebar-lists/person-9");
        }),
    ];
    for size in [SHORT, TILED] {
        for (way, open) in ways {
            let mut app = demo_in(INBOX);
            let mut rt = sized(view_of(&app), size);
            open(&mut rt);
            let actions = crate::intent::test_support::drain_ui_actions(&mut rt.state);
            let Some(UiAction::OpenConversation(key)) = actions.last().cloned() else {
                panic!("{size:?} {way}: {actions:?}");
            };
            app.accounts[0].set_active_view(Some(ActiveView::for_conversation(key)));
            rt.update(move |s, _| s.sync_from_app_state(&app));
            settle(&mut rt);
            type_text(&mut rt, "hi");
            assert_eq!(rt.state.composer.body.text, "hi", "{size:?} {way}");
        }
    }
}

#[test]
fn a_new_topic_started_from_the_inbox_has_its_composer() {
    for size in [SHORT, TILED] {
        let mut v = view_of(&demo_in(INBOX));
        v.enter_new_topic(zmodel::ChannelId(3), "general".to_owned());
        let rt = sized(v, size);
        assert!(rt.find("new-topic-row/topic-name").is_some(), "{size:?}");
        assert_audit_clean(&rt, &format!("{size:?}"));
    }
}

#[test]
fn failures_show_in_the_narrow_list_too() {
    let mut app = demo_in(INBOX);
    app.accounts[0].write_error = Some(zmodel::WriteError::Other(
        "The server refused it.".to_owned(),
    ));
    let rt = sized(view_of(&app), TILED);
    assert!(rt.find("write-error-overlay").is_some());
    assert_audit_clean(&rt, "write error");
}

#[test]
fn a_refused_delete_is_explained() {
    let mut app = demo_in(INBOX);
    app.accounts[0].write_error = Some(zmodel::WriteError::Delete(zmodel::DeleteError::TooLate));
    let rt = sized(view_of(&app), TILED);
    assert!(rt.find("write-error-overlay").is_some());
    assert_audit_clean(&rt, "delete error");
}

#[test]
fn search_and_filter_belong_to_one_organization() {
    let mut app = demo_in(INBOX);
    let mut v = view_of(&app);
    v.dm_inbox_search = TextEdit::new("zoe");
    v.dm_inbox_unread_only = true;
    v.sync_from_app_state(&app);
    assert_eq!(v.dm_inbox_search.text, "zoe");
    app.active_account = Some(AccountId("labs".to_owned()));
    v.sync_from_app_state(&app);
    assert_eq!(v.dm_inbox_search.text, "");
    assert!(!v.dm_inbox_unread_only);
    assert_eq!(people(&v), ["Ada Lovelace (you)", "Grace Hopper"]);
}

#[test]
fn logos_replace_initials_and_leave_the_badge_whole() {
    let app = demo_daily_driver_app_state();
    let mut v = view_of(&app);
    let labs = AccountId("labs".to_owned());
    v.shared
        .org_icons
        .insert(labs, Pixels::from_rgba(2, 2, vec![255; 16]));
    // Syncing prunes images that no message shows. Logos stay.
    v.sync_from_app_state(&app);
    assert_eq!(v.shared.org_icons.len(), 1);
    assert_eq!(v.media_bytes(), 0);
    let rt = sized(v, (1024.0, 680.0));
    let mut rt = rt;
    rt.click("org-switcher-trigger");
    settle(&mut rt);
    assert!(rt.find("org-switcher-org-labs/icon").is_some());
    assert!(rt.find("org-switcher-org-labs/initials").is_none());
    assert!(rt.find("org-switcher-org-demo/face/initials").is_some());
    let row = element(&rt, "org-switcher-org-labs").rect;
    let badge = element(&rt, "org-switcher-org-labs/unread").rect;
    assert!(
        crate::layout_tests::within(badge, row),
        "{badge:?} in {row:?}"
    );
    assert_eq!(
        label_of(&rt, "org-switcher-org-labs"),
        "Zune Labs, 4 unread"
    );
}

#[test]
fn an_avatar_replaces_the_initials_once_it_is_decoded() {
    let mut v = view_of(&demo_in(INBOX));
    let url = "https://chat.zune.test/user_avatars/2/demo/8.png".to_owned();
    assert_eq!(v.referenced_media_urls().first(), Some(&url));
    let rt = sized(v.clone(), SHORT);
    assert!(rt.find("dm-inbox-row-0/avatar/face").is_some());
    v.insert_media(url, Pixels::from_rgba(2, 2, vec![255; 16]), 0);
    let rt = sized(v, SHORT);
    assert!(rt.find("dm-inbox-row-0/avatar/img").is_some());
    assert!(rt.find("dm-inbox-row-0/avatar/face").is_none());
    assert_eq!(
        element(&rt, "dm-inbox-row-0/avatar/img").rect[2..],
        [36.0; 2]
    );
}

#[test]
fn compact_times_stay_short() {
    const HOUR: i64 = 3_600;
    const DAY: i64 = 24 * HOUR;
    let shown = |locale: &str, ago: i64| {
        format_compact_time(Tr::new(locale), NOW - ago, NOW, TimeZone::Utc)
    };
    for (ago, text) in [
        (-30, "now"),
        (0, "now"),
        (59, "now"),
        (60, "1m"),
        (59 * 60 + 59, "59m"),
        (HOUR, "1h"),
        (DAY - 1, "23h"),
        (DAY, "1d"),
        (7 * DAY - 1, "6d"),
        (7 * DAY, "1w"),
        (35 * DAY - 1, "4w"),
        (35 * DAY, "Nov 15"),
        (400 * DAY, "Nov 15, 2025"),
    ] {
        assert_eq!(shown("en", ago), text, "{ago}");
    }
    assert_eq!(shown("es", 5 * 60), "5 min");
    for locale in supported_locales() {
        for ago in [0, 59 * 60, 23 * HOUR, 6 * DAY, 30 * DAY, 300 * DAY] {
            let text = shown(locale, ago);
            assert!((1..=14).contains(&text.chars().count()), "{locale}: {text}");
        }
    }
    // Nonsense from the server.
    for sent in [i64::MIN, i64::MAX] {
        assert!(!format_compact_time(Tr::new("en"), sent, NOW, TimeZone::Utc).is_empty());
    }
}

#[test]
fn debug_output_names_nobody_and_quotes_nothing() {
    let mut v = PiluzViewState::demo_dm_inbox();
    v.dm_inbox_search = TextEdit::new("secret search");
    let out = format!(
        "{v:?} {:?} {:?} {:?} {:?}",
        v.sidebar, v.dm_inbox_people, v.active_users, v.conversation.key
    );
    for private in [
        "Iago", "Cordelia", "Aaron", "Great", "Thanks", "avatars", "secret",
    ] {
        assert!(!out.contains(private), "{private:?} in {out}");
    }
    assert!(out.contains("dm_inbox_search_len: 13"), "{out}");
    assert!(out.contains("org_icons: 2"), "{out}");
}

#[test]
fn pinned_dms_float_to_top_and_archived_dms_are_filtered() {
    let mut app = demo_dm_inbox_app_state();
    let Some(acct) = app.accounts.first_mut() else {
        panic!("expected demo account");
    };
    let Some(third) = acct.dm_conversations.get(2).map(|d| d.key.clone()) else {
        panic!("expected at least 3 DMs");
    };
    let Some(first) = acct.dm_conversations.first().map(|d| d.key.clone()) else {
        panic!("expected first DM");
    };
    acct.dm_inbox_flags.set_pinned(third.clone(), true);
    acct.dm_inbox_flags.set_archived(first.clone(), true);

    let mut v = view_of(&app);
    v.refresh_dm_inbox();
    let listed: Vec<&ConversationKey> = v.dm_inbox_rows().map(|dm| &dm.key).collect();
    assert_eq!(listed.first().copied(), Some(&third));
    assert!(!listed.contains(&&first));

    v.dm_inbox_archived_only = true;
    v.refresh_dm_inbox();
    let archived: Vec<&ConversationKey> = v.dm_inbox_rows().map(|dm| &dm.key).collect();
    assert_eq!(archived, vec![&first]);
}

#[test]
fn dm_context_menu_actions_queue_expected_ui_actions() {
    let mut app = demo_dm_inbox_app_state();
    let Some(acct) = app.accounts.first_mut() else {
        panic!("expected demo account");
    };
    let me = acct.user_id.unwrap_or(UserId(1));
    let Some(dm) = acct.dm_conversations.first_mut() else {
        panic!("expected DM");
    };
    dm.max_message_id = zmodel::MessageId(42);
    dm.preview = Some(zmodel::DmPreview {
        message_id: zmodel::MessageId(42),
        sender_id: me,
        sender_name: "Me".to_owned(),
        preview_text: "hello".to_owned(),
        timestamp: 100,
    });
    let dm = dm.clone();
    let mut v = view_of(&app);
    v.open_dm_menu(dm.key.clone());
    let mut rt = sized(v, (1280.0, 800.0));

    assert!(has(&rt, "dm-menu"));
    for item in [
        "dm-menu-pin",
        "dm-menu-read",
        "dm-menu-mute",
        "dm-menu-archive",
        "dm-menu-delete",
    ] {
        assert!(has(&rt, item), "missing {item}");
    }

    rt.click("dm-menu-pin");
    assert!(rt.state.dm_menu().is_none());
    assert!(
        crate::intent::test_support::ui_actions(&rt.state).contains(&UiAction::SetDmPinned {
            conversation: dm.key.clone(),
            pinned: true,
        })
    );

    rt.state.open_dm_menu(dm.key.clone());
    rt.update(|_, _| {});
    rt.click("dm-menu-mute");
    assert!(
        crate::intent::test_support::ui_actions(&rt.state).contains(&UiAction::SetDmMuted {
            conversation: dm.key.clone(),
            muted: true,
        })
    );

    rt.state.open_dm_menu(dm.key.clone());
    rt.update(|_, _| {});
    rt.click("dm-menu-archive");
    assert!(crate::intent::test_support::ui_actions(&rt.state).contains(
        &UiAction::SetDmArchived {
            conversation: dm.key.clone(),
            archived: true,
        }
    ));

    // Delete requires two-step confirmation.
    rt.state.open_dm_menu(dm.key.clone());
    rt.update(|_, _| {});
    rt.click("dm-menu-delete");
    assert!(has(&rt, "dm-menu-delete-confirm"));
    assert!(
        !crate::intent::test_support::ui_actions(&rt.state)
            .contains(&UiAction::DeleteMessage(dm.max_message_id))
    );
    rt.click("dm-menu-delete-confirm");
    assert!(
        crate::intent::test_support::ui_actions(&rt.state)
            .contains(&UiAction::DeleteMessage(dm.max_message_id))
    );
}

#[test]
fn delete_latest_is_not_offered_from_a_preview_older_than_the_latest_message() {
    let mut app = demo_dm_inbox_app_state();
    let Some(acct) = app.accounts.first_mut() else {
        panic!("expected demo account");
    };
    let me = acct.user_id.unwrap_or(UserId(1));
    let Some(dm) = acct.dm_conversations.first_mut() else {
        panic!("expected DM");
    };
    // The other person replied, and the reply's preview has not arrived yet.
    dm.max_message_id = zmodel::MessageId(42);
    dm.preview = Some(zmodel::DmPreview {
        message_id: zmodel::MessageId(41),
        sender_id: me,
        sender_name: "Me".to_owned(),
        preview_text: "hello".to_owned(),
        timestamp: 100,
    });
    let key = dm.key.clone();
    let mut v = view_of(&app);
    v.open_dm_menu(key);
    let rt = sized(v, (1280.0, 800.0));

    assert!(has(&rt, "dm-menu"));
    assert!(!has(&rt, "dm-menu-delete"));
}

#[test]
fn dm_menu_closes_when_its_row_is_filtered_out() {
    let app = demo_dm_inbox_app_state();
    let Some(dm) = app.accounts[0].dm_conversations.first() else {
        panic!("expected DM");
    };
    let mut v = view_of(&app);
    v.open_dm_menu(dm.key.clone());
    assert!(v.dm_menu().is_some());
    v.dm_inbox_archived_only = true;
    v.refresh_dm_inbox();
    assert!(v.dm_menu().is_none());
}

#[test]
fn suggested_heading_has_resize_handle_when_multiple_dms_exist() {
    let app = demo_dm_inbox_app_state();
    let v = view_of(&app);
    let rt = sized(v, (1280.0, 800.0));
    assert!(has(&rt, "dm-inbox-people"));
    assert!(has(&rt, "dm-suggested-resize"));
}

#[test]
fn suggested_resize_cursor_points_toward_allowed_directions() {
    let mut app = demo_dm_inbox_app_state();
    app.accounts[0].note_dm(dm(&[UserId(12)]), MessageId(201));
    app.accounts[0].note_dm(dm(&[UserId(14)]), MessageId(202));
    let mut rt = sized(view_of(&app), (1280.0, 960.0));
    let total = rt
        .state
        .sidebar
        .direct_messages
        .iter()
        .filter(|dm| !dm.archived)
        .count();
    assert!(
        total > crate::DM_INBOX_PREVIEW,
        "need room above and below default limit: {total}"
    );

    let hover_suggested = |rt: &mut Window| {
        let [x, y, w, h] = element(rt, "dm-suggested-resize").rect;
        rt.pointer_move(x + w / 2.0, y + h / 2.0);
        crate::tests::frames(rt, 1);
        rt.cursor()
    };

    // Default limit is in the middle: both up and down are allowed.
    assert_eq!(hover_suggested(&mut rt), rune::Cursor::ResizeRow);

    // At the top limit (1 DM): only dragging down is allowed.
    rt.update(|v, _| {
        v.dm_inbox_limit = 1;
        v.refresh_dm_inbox();
    });
    settle(&mut rt);
    assert_eq!(hover_suggested(&mut rt), rune::Cursor::ResizeS);

    // At or past the bottom limit (all DMs): only dragging up is allowed, and Escape restores
    // an oversized limit while dragging up one row moves immediately from `total`.
    rt.update(|v, _| {
        v.dm_inbox_limit = total + 25;
        v.refresh_dm_inbox();
    });
    settle(&mut rt);
    assert_eq!(hover_suggested(&mut rt), rune::Cursor::ResizeN);

    let [x, y, w, h] = element(&rt, "dm-suggested-resize").rect;
    let (cx, cy) = (x + w / 2.0, y + h / 2.0);
    rt.pointer_down(cx, cy);
    crate::tests::frames(&mut rt, 1);
    rt.pointer_move(cx, cy - 60.0);
    crate::tests::frames(&mut rt, 1);
    press(&mut rt, rune::Key::Escape);
    rt.pointer_up(cx, cy - 60.0);
    settle(&mut rt);
    assert_eq!(rt.state.dm_inbox_limit, total + 25);

    crate::tests::frames(&mut rt, 120);
    let [x, y, w, h] = element(&rt, "dm-suggested-resize").rect;
    let (cx, cy) = (x + w / 2.0, y + h / 2.0);
    rt.pointer_down(cx, cy);
    crate::tests::frames(&mut rt, 1);
    rt.pointer_move(cx, cy - 120.0);
    crate::tests::frames(&mut rt, 1);
    rt.pointer_move(cx, cy);
    crate::tests::frames(&mut rt, 1);
    rt.pointer_up(cx, cy);
    settle(&mut rt);
    assert_eq!(rt.state.dm_inbox_limit, total + 25);

    crate::tests::frames(&mut rt, 120);
    let [x, y, w, h] = element(&rt, "dm-suggested-resize").rect;
    let (cx, cy) = (x + w / 2.0, y + h / 2.0);
    rt.pointer_down(cx, cy);
    crate::tests::frames(&mut rt, 1);
    rt.pointer_move(cx, cy - 60.0);
    crate::tests::frames(&mut rt, 1);
    rt.pointer_up(cx, cy - 60.0);
    settle(&mut rt);
    assert_eq!(rt.state.dm_inbox_limit, total - 1);
    assert_eq!(hover_suggested(&mut rt), rune::Cursor::ResizeRow);

    // Dragging away from a normal limit and back to the start restores the starting limit.
    crate::tests::frames(&mut rt, 120);
    let start_limit = rt.state.dm_inbox_limit;
    let [x, y, w, h] = element(&rt, "dm-suggested-resize").rect;
    let (cx, cy) = (x + w / 2.0, y + h / 2.0);
    rt.pointer_down(cx, cy);
    crate::tests::frames(&mut rt, 1);
    rt.pointer_move(cx, cy - 120.0);
    crate::tests::frames(&mut rt, 1);
    assert_eq!(rt.state.dm_inbox_limit, start_limit - 2);
    rt.pointer_move(cx, cy);
    crate::tests::frames(&mut rt, 1);
    rt.pointer_up(cx, cy);
    settle(&mut rt);
    assert_eq!(rt.state.dm_inbox_limit, start_limit);
}

#[test]
fn folding_a_scrolled_inbox_goes_back_to_the_newest() {
    let mut rt = sized(view_of(&a_hundred_dms()), SHORT);
    rt.click("dm-inbox-more");
    settle(&mut rt);
    let list = element(&rt, "dm-inbox-list").rect;
    let (x, y) = (list[0] + 50.0, list[1] + 50.0);
    rt.pointer_move(x, y);
    for _ in 0..80 {
        rt.wheel(x, y, -2_000.0);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt);
    rt.click("dm-inbox-fewer");
    settle(&mut rt);
    let list = element(&rt, "dm-inbox-list").rect;
    let newest = element(&rt, "dm-inbox-row-0").rect;
    assert!(
        crate::layout_tests::within(newest, list),
        "{newest:?} in {list:?}"
    );
}

#[test]
fn folding_the_inbox_keeps_focus_where_there_is_no_room_for_more() {
    let mut rt = sized(view_of(&a_hundred_dms()), (800.0, 260.0));
    rt.update(|v, _| v.list_more_dms());
    settle(&mut rt);
    rt.click("dm-inbox-fewer");
    settle(&mut rt);
    let focused = rt.elements().into_iter().find(|e| e.focused && !e.exiting);
    assert_eq!(
        focused.and_then(|e| e.key).as_deref(),
        Some("dm-inbox-row-0")
    );
}

#[test]
fn dm_row_actions_button_and_right_click_open_the_menu() {
    let app = crate::demo_dm_inbox_app_state();
    let mut rt = sized(view_of(&app), (1280.0, 800.0));
    let button = "dm-inbox-actions-0";
    let focused_key = |rt: &Window| {
        rt.elements()
            .into_iter()
            .find(|e| e.focused && !e.exiting)
            .and_then(|e| e.key)
            .unwrap_or_default()
    };

    rt.click(button);
    settle(&mut rt);
    assert!(has(&rt, "dm-menu"));
    assert!(has(&rt, "dm-menu-archive"));
    let anchor = element(&rt, button).rect;
    let menu = element(&rt, "dm-menu").rect;
    assert_eq!(menu[1], anchor[1] + anchor[3] + 4.0, "{menu:?} {anchor:?}");
    assert!(
        menu[0] + menu[2] <= anchor[0] + anchor[2] + 0.5,
        "menu right edge exceeded anchor: {menu:?} {anchor:?}"
    );

    press(&mut rt, Key::Escape);
    settle(&mut rt);
    assert!(rt.state.dm_menu().is_none());
    assert_eq!(focused_key(&rt), button);

    // Keyboard activation on the actions button moves focus into the menu.
    press(&mut rt, Key::Enter);
    settle(&mut rt);
    assert!(has(&rt, "dm-menu"));
    assert_eq!(focused_key(&rt), "dm-menu-pin");
    press(&mut rt, Key::Escape);
    settle(&mut rt);

    // Right-clicking the row or the actions button also opens the menu and restores focus on close.
    for target in ["dm-inbox-row-0", button] {
        let rect = element(&rt, target).rect;
        let cx = rect[0] + rect[2] * 0.5;
        let cy = rect[1] + rect[3] * 0.5;
        rt.secondary_down(cx, cy);
        rt.secondary_up(cx, cy);
        settle(&mut rt);
        assert!(has(&rt, "dm-menu"), "secondary click failed on {target}");
        assert!(has(&rt, "dm-menu-archive"));
        press(&mut rt, Key::Escape);
        settle(&mut rt);
        assert!(rt.state.dm_menu().is_none());
        assert_eq!(focused_key(&rt), button);
    }
}
