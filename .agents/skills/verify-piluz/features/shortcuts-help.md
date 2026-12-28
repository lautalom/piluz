# Shortcuts help

A user presses `?` to see the keyboard shortcuts in an overlay, and closes it with `q`, Escape or its Close button.

## Sub-features

- `help-open` opens the overlay with `?`.
- `help-close-q` closes it with `q`.
- `help-close-escape` closes it with Escape.
- `help-close-button` closes it with the `Close shortcuts` button.
- `help-fits` keeps every row inside a short window.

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

- `help-fits` fails at b8323d5: the dialog's rect is `[250.5, -12.5, 440.0, 533.0]` in a 941x508 window, 25 pt taller than the window. All 18 rows and the Close button are still inside it; only the card's padding is cut. One more row, or a locale whose rows wrap, cuts content.
- While a text field has focus, `?` and `q` type into it and the overlay does not open.
- `q` with Shift, Ctrl, Cmd or Alt does not close the overlay.
