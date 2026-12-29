# Message menu

Every message of the active Organization has a "More actions" button, last in its row of buttons. Its menu holds five quick reactions and the emoji picker, Forward message, Mark unread from here, Remind me, Follow topic (in a Channel), Copy link to message, Copy text, and Star message.

## Sub-features

- `menu-react` (check `message-menu`) adds a quick reaction, and the server has it.
- `menu-unread` (check `message-menu`) takes the `read` flag from the message on the server.
- `menu-remind` (check `message-menu`) sets a reminder an hour ahead on the server and says so in a banner.
- `menu-forward` (check `message-menu`) puts a quote with a link in the Draft of the picked Conversation and sends nothing.
- `menu-look` (judge) Criterion: in `check-message-menu-open.png` the menu is under the button of the message `third`, whole, with the reactions on one line above the items and no text cut off.
- `menu-forward-look` (judge) Criterion: in `check-message-menu-forward.png` the dialog shows the search field with Mock Friend under it.
- That scrolling does not mark it read again: `cargo test --locked -p zmodel messages_marked_unread`.
- Follow topic, the copied link and text, the times offered, and servers without reminders: `cargo test --locked -p zui message_menu_tests`.

## How to get to it (user POV)

- Point at a message and press the three dots, `More actions`.
- Tab to the button and press Enter. The arrows move through the menu, and Escape closes it.

## Driving it with piluzctl

Preconditions:

- Signed in; the seed's message `third` is in `welcome`.

- **Run it.** Run `piluzctl check message-menu`.
- **Open the menu.** Run `piluzctl tap --key message-menu-<id>`, then `piluzctl wait --key forward --within message-menu`.
- **Server view.** zmock answers `GET /api/v1/reminders` with every reminder it was asked for.
- **Proof.** `check-message-menu-reminder.png` shows the banner, and `check-message-menu-forwarded.png` the quote in the composer.

## Gotchas

- Piluz marks messages read by itself only while its window has focus, which a driven window may not have. The check presses Mark read first.
- Reminders need feature level 381. On an older server "Remind me" is not in the menu.
- The buttons of a message are invisible until the pointer is on it. They are in the tree all the same.
