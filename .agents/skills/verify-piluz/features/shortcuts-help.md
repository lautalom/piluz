# Shortcuts help

A user presses `?` to see the keyboard shortcuts in an overlay, and closes it with `q`, Escape or its Close button.

## Sub-features

- `help-open` (check `help`) opens the overlay with `?`.
- `help-close-q` (check `help`) closes it with `q`, and with `Q` when Caps Lock sends it without Shift.
- `help-close-escape` (check `help`) closes it with Escape.
- `help-close-button` (check `help`) closes it with the `Close shortcuts` button.
- `help-shift-q` (check `help`) stays open on Shift+Q.
- `help-settings-chord` (check `help`) opens Settings with Cmd+, (Ctrl+, off macOS) over the help and from the composer, and types nothing.
- `quick-keys` (check `quick-keys`) edits the last message with the up arrow, stars and reacts with `s` and `+`, changes the font size, and goes to a Conversation with Cmd+K.
- `help-fits` (check `help`) keeps the card inside 941x508 and 461x508 windows.
- `help-scroll` (judge) in a short window, the rows scroll under a header that stays, and the last row can be reached. Criterion: in `check-help-941x508.png` the header and Close button are fully visible and no row is cut by the card's edge without a scrollable rest.

## How to get to it (user POV)

- With focus outside any text field, press `?`.

## Driving it with piluzctl

Preconditions:

- Signed in.
- Focus is outside text fields: run `piluzctl tap --key heading --within conversation-header`.

- **Open.** Run `piluzctl key '?'`, then `piluzctl wait --role dialog --label "Keyboard shortcuts"` and `piluzctl snap help-open`. The printed path is `window/shortcuts-backdrop/shortcuts-help`.
- **Close with q.** Run `piluzctl key q`, then `piluzctl find --role dialog`. `matched` is `false`.
- **Close with Escape.** Open again, run `piluzctl key Escape`, and check `find` the same way.
- **Close with the button.** Open again, run `piluzctl tap --role button --label "Close shortcuts"`, and check `find` the same way.
- **Fits a short window.** Run `piluzctl call window.resize '{"width":941,"height":508}'`, open the overlay, then `piluzctl find --role dialog` and `piluzctl snap help-fits`. Compare the dialog's `rect` (`[x, y, width, height]`) with the 508 pt window height: `y` must not be negative and `y + height` must not exceed 508. Restore with `piluzctl call window.resize '{"width":1024,"height":680}'`.

## Gotchas

- `piluzctl check help` runs every step above and saves `check-help-941x508.png` and `check-help-461x508.png`. The steps are listed for when it fails and you need to see why.
- At b8323d5 the check fails twice over: `Q` without Shift does not close the overlay, and the card's rect is `[250.5, -12.5, 440.0, 533.0]` in a 941x508 window. With the fixes it is `[250.5, 20.32, 440.0, 467.36]`.
- The check stops at its first failure, so a `Q` failure hides the fit result. Fix and run again.
- While a text field has focus, `?` and `q` type into it and the overlay does not open.
- `q` with Ctrl, Cmd or Alt does not close the overlay.
