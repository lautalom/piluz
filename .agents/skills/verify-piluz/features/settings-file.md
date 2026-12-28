# Saved settings

Piluz keeps app-wide settings in `settings.json` in its data directory. When one saved value is not valid, only that setting goes back to its default; the others are kept, and the log names the setting and the value.

## Sub-features

- `settings-invalid-width` (check `settings`) keeps the saved language when `sidebar_width` is not a whole number.
- `settings-warn` (check `settings`) logs a warn that names `sidebar_width` and the value received.

## How to get to it (user POV)

- Edit `settings.json` by hand, or run a release that reads a file a later release wrote, then start Piluz.

## Driving it with piluzctl

Preconditions:

- No instance is up. The check starts its own with a prepared `settings.json` and stops it.

- **Run it.** Run `piluzctl check settings`. It starts Piluz on `{"notifications_muted": true, "locale": "es", "sidebar_width": 300.5, "dm_list_width": 205}`.
- **Language kept.** The sign-in card's title is the Spanish `login.title` from `crates/zui/i18n/app/es.json` (`Añadir una organización`), read through `find --key title --within login-card`.
- **Warn logged.** `piluz.log` has a line with `a saved setting is not valid`, `sidebar_width` and `300.5`.
- **Proof.** `check-settings.png` in the evidence directory, and `piluz.log` beside it.

## Gotchas

- At b8323d5 this check fails with `the saved language was lost`: one invalid value reset every setting.
- The check proves the language is kept. `notifications_muted` and `dm_list_width` are only visible after sign-in and are covered by `cargo test --locked -p zstore settings`.
- A width that parses but is outside 180 to 480 warns once at load and is clamped when drawn. That is covered by `cargo test --locked -p app --lib settings`, not here.
