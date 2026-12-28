//! What the popover menus share: their rows and keyboard movement between them.

use rune::{Color, El, Key, KeyEvent, Tx, row, text};

use crate::theme::{BODY, Palette};

/// A row of a popover menu. The caller adds its content and press handler.
pub(crate) fn menu_item(p: &Palette, key: impl Into<String>) -> El {
    row()
        .key(key.into())
        .role("menuitem")
        .focusable(true)
        .w_full()
        .h(32.0)
        .shrink_by(0.0)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(6.0)
        .hover(p.raised)
        // Inside the row: a ring outside it is clipped at the popover's edge.
        .focus_ring(2.0, -2.0, p.accent)
}

/// A popover menu row whose body is a single truncated line of text.
pub(crate) fn menu_text_item(
    p: &Palette,
    key: impl Into<String>,
    shown: &str,
    label: String,
    ink: Color,
) -> El {
    menu_item(p, key).label(label).child(
        text(shown.to_owned())
            .key("text")
            .font(BODY)
            .color(ink)
            .grow(1.0)
            .min_w(0.0)
            .truncate()
            .a11y_hidden(),
    )
}

/// Which way `ev` moves through a menu: the arrows, or `j` and `k`.
pub(crate) fn menu_step(ev: &KeyEvent) -> Option<isize> {
    match &ev.key {
        Key::Down => Some(1),
        Key::Up => Some(-1),
        Key::Text(t) if t == "j" => Some(1),
        Key::Text(t) if t == "k" => Some(-1),
        _ => None,
    }
}

/// Moves focus `delta` rows from the focused one of `keys`, wrapping at both ends.
pub(crate) fn focus_step(tx: &mut Tx, keys: &[String], delta: isize) {
    focus_step_from(tx, keys, None, delta);
}

/// [`focus_step`] from the row `at`, or from the focused one of `keys` without it.
pub(crate) fn focus_step_from(tx: &mut Tx, keys: &[String], at: Option<usize>, delta: isize) {
    let len = keys.len() as isize;
    if len == 0 {
        return;
    }
    let at = at.or_else(|| keys.iter().position(|key| tx.focus_within(key)));
    let next = match at {
        Some(at) => (at as isize + delta).rem_euclid(len),
        None if delta > 0 => 0,
        None => len - 1,
    };
    if let Some(key) = keys.get(next as usize) {
        tx.focus(key.clone(), true);
    }
}
