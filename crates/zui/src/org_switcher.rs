//! The Organization switcher: the button at the start of the sidebar's header, and the popover it
//! opens with every Organization and the ways to add and remove one.

use rune::{
    Align, Direction, El, KeyEvent, ScrollSpec, Side, SurfaceFit, Tx, col, el, icon, row, text,
};
use zmodel::AccountId;

use crate::brand;
use crate::i18n::t;
use crate::icons::{CHECK, CHEVRON_DOWN, NEW_WINDOW};
use crate::intent::HostIntent;
use crate::menu::{focus_step_from, menu_item, menu_step, menu_text_item};
use crate::overlay::ActiveOverlay;
use crate::shortcuts::{
    account_chord, handle_global_chord, is_switcher_chord, modifier_name, select_account,
};
use crate::state::{HasViewState, OrgRailItem, PiluzViewState};
use crate::theme::{BODY, HEADING, Palette, SMALL};
use crate::view::{badge_count, with_unread};

/// Key of the button that opens the switcher.
pub(crate) const TRIGGER: &str = "org-switcher-trigger";
/// Keys of the two rows under the Organizations.
const ADD: &str = "add-org";
const REMOVE: &str = "remove-org";

fn row_key(id: &AccountId) -> String {
    format!("org-switcher-org-{id}")
}

fn new_window_key(id: &AccountId) -> String {
    format!("org-switcher-new-window-{id}")
}

/// Opens the switcher over everything else that is open, or closes it.
pub(crate) fn toggle_org_switcher(v: &mut PiluzViewState, tx: &mut Tx, ring: bool) {
    if v.is_org_switcher_open() {
        close(v, tx);
        return;
    }
    v.open_overlay(ActiveOverlay::OrgSwitcher);
    let first = v.organizations.iter().find(|o| o.active);
    let first = first.map_or_else(|| ADD.to_owned(), |o| row_key(&o.account_id));
    tx.scroll_into_view_in("orgs", first.clone());
    tx.focus_when_shown(first, ring);
}

/// Closes the switcher and hands focus back to the button that opens it.
fn close(v: &mut PiluzViewState, tx: &mut Tx) {
    if v.is_org_switcher_open() {
        v.close_overlay();
    }
    tx.return_focus(TRIGGER, tx.focus_visible());
}

/// An Organization's logo once decoded, else its initials.
fn face(p: &Palette, v: &PiluzViewState, org: &OrgRailItem) -> El {
    match v.shared.org_icons.get(&org.account_id) {
        Some(pixels) => el()
            .key("icon")
            .size(24.0, 24.0)
            .shrink_by(0.0)
            .radius(6.0)
            .pixels_fit(pixels, SurfaceFit::Fill)
            .a11y_hidden(),
        None => el()
            .key("face")
            .size(24.0, 24.0)
            .shrink_by(0.0)
            .radius(6.0)
            .center()
            .fill(p.window)
            .a11y_hidden()
            .child(
                text(org.initials.clone())
                    .key("initials")
                    .font(SMALL)
                    .color(p.text)
                    .a11y_hidden(),
            ),
    }
}

/// The active Organization's name, which opens the switcher. A dot says that another one has
/// unread messages.
pub(crate) fn switcher_trigger<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let active = v.organizations.iter().find(|o| o.active);
    let name = match active {
        Some(_) if !v.sidebar.organization_name.is_empty() => v.sidebar.organization_name.clone(),
        _ => t!(tr, "sidebar.no_org").to_owned(),
    };
    let elsewhere = v.organizations.iter().any(|o| !o.active && o.unread > 0);
    let label = if elsewhere {
        format!("{name}, {}", t!(tr, "sidebar.other_unread"))
    } else {
        name.clone()
    };
    let help = format!(
        "{} ({})",
        t!(tr, "orgs.switch"),
        t!(
            tr,
            "key.switcher",
            modifier = modifier_name(tr, cfg!(target_os = "macos"))
        )
    );
    let face = match active {
        Some(org) => face(p, v, org),
        None => icon(&brand::PILUZ_MARK, 24.0)
            .key("mark")
            .shrink_by(0.0)
            .a11y_hidden(),
    };
    row()
        .key(TRIGGER)
        .role("button")
        .label(label)
        .help(help)
        .expanded(v.is_org_switcher_open())
        .h(36.0)
        .px(4.0)
        .gap(6.0)
        .center_y()
        .radius(6.0)
        .hover(p.raised)
        .on_press(|s: &mut S, tx: &mut Tx| {
            let ring = tx.focus_visible();
            toggle_org_switcher(s.view_state_mut(), tx, ring);
        })
        .child(face)
        .child(
            text(name)
                .key("org-name")
                .font(HEADING)
                .color(p.text)
                .dir(Direction::Auto)
                .shrink()
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
        .children(elsewhere.then(|| {
            el().key("other-unread")
                .size(6.0, 6.0)
                .shrink_by(0.0)
                .radius(3.0)
                .fill(p.accent)
                .a11y_hidden()
        }))
        .child(
            icon(&CHEVRON_DOWN, 12.0)
                .key("chevron")
                .shrink_by(0.0)
                .color(p.text_faint)
                .a11y_hidden(),
        )
}

fn org_row<S: HasViewState>(p: &Palette, v: &PiluzViewState, i: usize, org: &OrgRailItem) -> El {
    let tr = v.tr();
    let unread = (org.unread > 0).then(|| {
        el().key("unread")
            .h(18.0)
            .min_w(18.0)
            .shrink_by(0.0)
            .px(5.0)
            .radius(9.0)
            .center()
            .fill(p.accent)
            .a11y_hidden()
            .child(
                text(badge_count(org.unread))
                    .key("count")
                    .font(SMALL)
                    .color(p.accent_text)
                    .a11y_hidden(),
            )
    });
    let check = org.active.then(|| {
        icon(&CHECK, 14.0)
            .key("check")
            .shrink_by(0.0)
            .color(p.accent)
            .a11y_hidden()
    });
    let hint = (i < 9).then(|| {
        text(t!(
            tr,
            "key.ctrl_n",
            modifier = modifier_name(tr, cfg!(target_os = "macos")),
            n = i + 1
        ))
        .key("chord")
        .font(SMALL)
        .color(p.text_faint)
        .shrink_by(0.0)
        .a11y_hidden()
    });
    let choose = menu_item(p, row_key(&org.account_id))
        .role("menuitemradio")
        .label(with_unread(tr, &org.name, org.unread))
        .checked(org.active)
        .h(36.0)
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            let v = s.view_state_mut();
            close(v, tx);
            select_account(v, i);
        })
        .child(face(p, v, org))
        .child(
            text(org.name.clone())
                .key("name")
                .font(BODY)
                .color(p.text)
                .dir(Direction::Auto)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
        .children(check)
        .children(unread)
        .children(hint);
    // Where focus opens.
    let choose = if org.active {
        choose.autofocus()
    } else {
        choose
    };
    // With one Organization a second window would only repeat this one.
    let new_window =
        (v.organizations.len() > 1).then(|| new_window_button::<S>(p, v, &org.account_id));
    // The two are siblings: a control inside another has no name or focus of its own for a
    // screen reader.
    row()
        .key(format!("org-switcher-row-{}", org.account_id))
        .w_full()
        .shrink_by(0.0)
        .gap(2.0)
        .center_y()
        .child(choose)
        .children(new_window)
}

/// Opens the Organization `id` in a window of its own, or brings that window forward.
fn new_window_button<S: HasViewState>(p: &Palette, v: &PiluzViewState, id: &AccountId) -> El {
    let tr = v.tr();
    let name = v.organizations.iter().find(|o| o.account_id == *id);
    let name = name.map(|o| o.name.as_str()).unwrap_or_default();
    let id = id.clone();
    el().key(new_window_key(&id))
        .role("menuitem")
        .focusable(true)
        .label(t!(tr, "orgs.new_window_for", name = name))
        .help(t!(tr, "orgs.new_window"))
        .size(24.0, 24.0)
        .shrink_by(0.0)
        .radius(6.0)
        .center()
        .hover(p.raised)
        .focus_ring(2.0, -2.0, p.accent)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            let v = s.view_state_mut();
            close(v, tx);
            v.push_intent(HostIntent::OpenOrgWindow(id.clone()));
        })
        .child(
            icon(&NEW_WINDOW, 14.0)
                .key("icon")
                .color(p.text_muted)
                .a11y_hidden(),
        )
}

fn switcher_key<S: HasViewState>(s: &mut S, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let v = s.view_state_mut();
    if let Some(index) = account_chord(ev) {
        if index < v.organizations.len() {
            close(v, tx);
        }
        return select_account(v, index);
    }
    let plain_o = matches!(&ev.key, rune::Key::Text(t) if t == "o");
    if is_switcher_chord(ev) || plain_o || ev.key == rune::Key::Escape {
        close(v, tx);
        return true;
    }
    if let Some(handled) = handle_global_chord(v, ev, tx) {
        return handled;
    }
    let Some(delta) = menu_step(ev) else {
        return false;
    };
    // From the button beside an Organization, the arrows go on from its row.
    let beside = v
        .organizations
        .iter()
        .position(|o| tx.focus_within(&new_window_key(&o.account_id)));
    let mut keys: Vec<String> = v
        .organizations
        .iter()
        .map(|o| row_key(&o.account_id))
        .collect();
    keys.push(ADD.to_owned());
    if v.organizations.iter().any(|o| o.active) {
        keys.push(REMOVE.to_owned());
    }
    focus_step_from(tx, &keys, beside, delta);
    true
}

/// The open popover, under its button while the sidebar shows it, else at the window's top left.
pub(crate) fn org_switcher<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    sidebar_shown: bool,
) -> Option<El> {
    if !v.is_org_switcher_open() {
        return None;
    }
    let tr = v.tr();
    let rows = v
        .organizations
        .iter()
        .enumerate()
        .map(|(i, org)| org_row::<S>(p, v, i, org));
    let add = menu_text_item(
        p,
        ADD,
        t!(tr, "orgs.add"),
        t!(tr, "orgs.add").to_owned(),
        p.text,
    )
    .on_press(|s: &mut S| {
        let v = s.view_state_mut();
        v.open_login();
        v.login.error = None;
    });
    let remove = v.organizations.iter().find(|o| o.active).map(|org| {
        let id = org.account_id.clone();
        let label = t!(tr, "orgs.remove", name = org.name);
        menu_text_item(p, REMOVE, &label, label.clone(), p.danger).on_press(
            move |s: &mut S, tx: &mut Tx| {
                let v = s.view_state_mut();
                v.close_overlay();
                v.close_login();
                // The question is under the sidebar's header, so the sidebar has to show.
                v.sidebar_before_remove = Some(v.sidebar_open);
                v.sidebar_open = v.narrow_window.then_some(true);
                v.confirm_remove = Some(id.clone());
                // A second press on Return cancels.
                tx.focus_when_shown("cancel-remove", tx.focus_visible());
            },
        )
    });
    let card = col()
        .key("org-switcher")
        .role("menu")
        .label(t!(tr, "orgs.label"))
        .modal_tx(true, |s: &mut S, tx: &mut Tx| close(s.view_state_mut(), tx))
        // The window's handlers do not run behind a modal.
        .key_layer(switcher_key::<S>)
        .w(256.0)
        .max_h_frac(0.85)
        .padding(6.0)
        .gap(2.0)
        .radius(8.0)
        .fill(p.sidebar)
        .border(1.0, p.hairline)
        .child(
            col()
                .key("orgs")
                .w_full()
                .shrink()
                .min_h(0.0)
                .gap(2.0)
                .scroll(ScrollSpec::default())
                .children(rows),
        )
        .child(
            el().key("divider")
                .w_full()
                .h(1.0)
                .shrink_by(0.0)
                .fill(p.hairline),
        )
        .child(add)
        .children(remove);
    Some(if sidebar_shown && !v.login.open {
        card.anchored_fit(TRIGGER, Side::Bottom, Align::Start, 6.0)
    } else {
        col()
            .key("org-switcher-layer")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .pt(48.0)
            .pl(16.0)
            .items_start()
            .child(card)
    })
}
