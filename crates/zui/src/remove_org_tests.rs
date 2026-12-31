//! The Remove button of the Organization on screen and the question it asks.

use rune::{Key, KeyEvent, Mods, Runtime};
use zmodel::{AccountId, AppState, ModelInput, UiAction, reduce};

use crate::tests::{frames, runtime, switcher_click};
use crate::{PiluzViewState, demo_daily_driver_app_state};

fn id(name: &str) -> AccountId {
    AccountId(name.to_owned())
}

/// The daily driver, with `demo` on screen and `labs` below it, and the question asked.
fn asked() -> Runtime<PiluzViewState> {
    let mut rt = runtime(PiluzViewState::demo_daily_driver());
    switcher_click(&mut rt, "remove-org");
    frames(&mut rt, 2);
    assert_eq!(rt.state.confirm_remove, Some(id("demo")));
    assert!(rt.find("confirm-remove").is_some());
    assert!(!rt.state.is_org_switcher_open(), "the question replaces it");
    assert!(
        crate::intent::test_support::ui_actions(&rt.state).is_empty(),
        "nothing removed yet"
    );
    rt
}

fn assert_withdrawn(rt: &mut Runtime<PiluzViewState>) {
    frames(rt, 2);
    assert_eq!(rt.state.confirm_remove, None);
    assert!(rt.find("confirm-remove").is_none());
    assert!(
        !crate::intent::test_support::ui_actions(&rt.state)
            .iter()
            .any(|a| matches!(a, UiAction::RemoveAccount(_)))
    );
}

/// Projects `app` as the host does, outside any handler.
fn sync(rt: &mut Runtime<PiluzViewState>, app: &AppState) {
    let app = app.clone();
    rt.update(move |v, _tx| v.sync_from_app_state(&app));
    frames(rt, 2);
}

fn press(rt: &mut Runtime<PiluzViewState>, key: Key) {
    rt.key(KeyEvent::from(key));
    frames(rt, 2);
}

fn focused(rt: &Runtime<PiluzViewState>) -> String {
    rt.elements()
        .into_iter()
        .find(|e| e.focused && !e.exiting)
        .map(|e| e.path)
        .unwrap_or_default()
}

#[test]
fn remove_is_queued_only_after_the_question() {
    let mut rt = asked();
    let question = rt
        .elements()
        .into_iter()
        .find(|e| e.path.ends_with("confirm-remove/question"))
        .and_then(|e| e.text);
    let name = rt.state.sidebar.organization_name.clone();
    assert_eq!(question, Some(format!("Remove {name}?")));
    rt.click("confirm-remove-org");
    assert_eq!(
        crate::intent::test_support::ui_actions(&rt.state),
        [UiAction::RemoveAccount(id("demo"))]
    );
    assert_eq!(rt.state.confirm_remove, None);
    assert!(rt.find("confirm-remove").is_none(), "one press, one action");
}

#[test]
fn typed_text_is_queued_before_the_removal() {
    let mut rt = asked();
    // Set without the field's change handler, as when a poll has not collected it yet.
    rt.state.composer.body.replace_text("half a thought");
    rt.click("confirm-remove-org");
    assert!(
        matches!(
            crate::intent::test_support::ui_actions(&rt.state).as_slice(),
            [UiAction::EditDraft { .. }, UiAction::RemoveAccount(_)]
        ),
        "{:?}",
        crate::intent::test_support::ui_actions(&rt.state)
    );
    rt.state.drain_intents();
    rt.state.collect_composer_edits();
    assert!(crate::intent::test_support::ui_actions(&rt.state).is_empty());
}

#[test]
fn cancel_and_escape_withdraw_the_question() {
    let mut rt = asked();
    rt.click("cancel-remove");
    assert_withdrawn(&mut rt);
    switcher_click(&mut rt, "remove-org");
    assert!(rt.state.confirm_remove.is_some(), "it can be asked again");

    let mut rt = asked();
    press(&mut rt, Key::Escape);
    assert_withdrawn(&mut rt);
    assert!(crate::intent::test_support::ui_actions(&rt.state).is_empty());

    // Also while typing in the composer, which keeps its text and focus.
    let mut rt = asked();
    rt.click("composer/body");
    press(&mut rt, Key::Text("x".to_owned()));
    assert!(rt.find("confirm-remove").is_some());
    let body = rt.state.composer.body.text.clone();
    press(&mut rt, Key::Escape);
    assert_withdrawn(&mut rt);
    assert_eq!(rt.state.composer.body.text, body);
    assert!(rt.state.composer.body.focused);
}

#[test]
fn a_second_return_cancels_and_focus_goes_back() {
    let mut rt = runtime(PiluzViewState::demo_daily_driver());
    for _ in 0..50 {
        if focused(&rt).ends_with("org-switcher-trigger") {
            break;
        }
        press(&mut rt, Key::Tab);
    }
    let ask = |rt: &mut Runtime<PiluzViewState>| {
        press(rt, Key::Enter);
        for _ in 0..5 {
            if focused(rt).ends_with("remove-org") {
                break;
            }
            press(rt, Key::Down);
        }
        press(rt, Key::Enter);
    };
    ask(&mut rt);
    assert!(rt.find("confirm-remove").is_some(), "{}", focused(&rt));
    assert!(focused(&rt).ends_with("cancel-remove"), "{}", focused(&rt));
    press(&mut rt, Key::Enter);
    assert_withdrawn(&mut rt);
    let at = focused(&rt);
    assert!(at.ends_with("org-switcher-trigger"), "{at}");

    ask(&mut rt);
    press(&mut rt, Key::Escape);
    assert_withdrawn(&mut rt);
    let at = focused(&rt);
    assert!(at.ends_with("org-switcher-trigger"), "{at}");
}

#[test]
fn leaving_the_organization_withdraws_the_question() {
    for row in ["org-switcher-org-labs", "org-switcher-org-demo"] {
        let mut rt = asked();
        switcher_click(&mut rt, row);
        assert_withdrawn(&mut rt);
    }

    let mut rt = asked();
    rt.key(KeyEvent {
        key: Key::Command('2'),
        mods: Mods {
            ctrl: true,
            ..Mods::default()
        },
    });
    assert_withdrawn(&mut rt);
    assert_eq!(
        crate::intent::test_support::ui_actions(&rt.state),
        [UiAction::SelectAccount(id("labs"))]
    );

    // Switched by the model, as a clicked notification does.
    let mut rt = asked();
    let mut app = demo_daily_driver_app_state();
    sync(&mut rt, &app);
    assert!(rt.state.confirm_remove.is_some(), "a sync alone keeps it");
    app.active_account = Some(id("labs"));
    sync(&mut rt, &app);
    assert_withdrawn(&mut rt);

    let mut rt = asked();
    switcher_click(&mut rt, "add-org");
    assert!(rt.state.login.open);
    assert_withdrawn(&mut rt);
}

#[test]
fn hiding_the_sidebar_withdraws_the_question() {
    let mut rt = asked();
    rt.click("toggle-sidebar");
    assert_withdrawn(&mut rt);

    // A window made narrow hides the sidebar too. Escape then acts on what is on screen.
    let mut rt = asked();
    rt.set_viewport((461.0, 508.0), 1.0);
    frames(&mut rt, 3);
    assert!(rt.find("panes/sidebar").is_none());
    rt.state.close_overlay();
    rt.state.search.replace_text("words");
    press(&mut rt, Key::Escape);
    assert_eq!(rt.state.search.text, "", "Escape was not swallowed");
}

#[test]
fn after_a_removal_the_next_organization_shows_and_then_the_empty_window() {
    let mut app = demo_daily_driver_app_state();
    let mut rt = asked();
    rt.click("confirm-remove-org");
    for (left, active) in [(1, Some("labs")), (0, None)] {
        for action in crate::intent::test_support::drain_ui_actions(&mut rt.state) {
            reduce(&mut app, ModelInput::Ui(action));
        }
        sync(&mut rt, &app);
        frames(&mut rt, 2);
        assert_eq!(rt.state.organizations.len(), left);
        assert_eq!(rt.state.active_account().map(AccountId::as_str), active);
        if left > 0 {
            switcher_click(&mut rt, "remove-org");
            assert_eq!(rt.state.confirm_remove, Some(id("labs")));
            rt.click("confirm-remove-org");
        }
    }
    // Without an Organization there is nothing to remove.
    assert_eq!(rt.state.confirm_remove, None);
}
