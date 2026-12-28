# Edit a message

A user edits their own message in place. Enter saves the edit. With "Enter adds a line when editing" on in Settings, Enter adds a line and the send chord (Cmd+Enter on macOS, Ctrl+Enter elsewhere) saves.

## Sub-features

- `edit-enter-saves` (check `edit`) saves with Enter by default, and the server holds the new text.
- `edit-setting` (check `edit`) turns the setting on and off in Settings, under Messages, and `settings.json` follows.
- `edit-enter-newline` (check `edit`) adds a line with Enter when the setting is on, without saving, and the chord saves.
- `edit-settings-look` (judge) Criterion: in `check-edit-settings-on.png` the sidebar of Settings marks Messages, only the Reading and Editing groups are beside it, the switch is on, and the line under it names Enter for a new line.

## How to get to it (user POV)

- Point at your own message and press the pencil, `Edit message`.
- Open Settings with the sliders button in the sidebar's header, pick Messages, and press "Enter adds a line when editing".

## Driving it with piluzctl

Preconditions:

- Signed in; an own message is in the open Conversation. The check sends one.

- **Run it.** Run `piluzctl check edit`.
- **Open the edit box.** Run `piluzctl tap --key edit --within m<id>`, then `piluzctl wait --role textbox --label "Edit message"`.
- **Change the setting.** Run `piluzctl tap --key open-settings`, `piluzctl tap --role tab --label Messages`, and `piluzctl tap --key settings-edit-newline`.
- **Server view.** Run `piluzctl server-messages <name>`. The message's `content` holds the saved text, and does not hold a line that was only typed.
- **Proof.** `check-edit-two-lines.png` shows both lines in the edit box, and `check-edit-chord-saves.server.json` holds them.

## Gotchas

- The text of a message is asked from the server when the edit box opens. Wait for the text box before typing.
- The edit box of a message whose text never arrived has no field, only Cancel.
