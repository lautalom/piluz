# Send a message

A user types in the composer of the open Conversation and sends. The message appears at the end of the Conversation, the composer empties, and the server holds the message in that Topic.

## Sub-features

- `send-chord` sends with Ctrl+Enter, or Cmd+Enter on macOS.
- `send-button` sends with the `Send` button.
- `send-enter-newline` adds a line with Enter and does not send.
- `send-empty` sends nothing for an empty or whitespace-only composer.

## How to get to it (user POV)

- Click the `Message` field under the open Conversation, type, and press Ctrl+Enter (Cmd+Enter on macOS).
- Type and click `Send`.

## Driving it with piluzctl

Preconditions:

- Signed in; the heading reads `#general › welcome`.
- `<text>` is unique to this run, such as `verify send 20261228-1052`.

- **Type.** Run `piluzctl fill --role textbox --label "Message" "<text>"` and `piluzctl snap send-chord-before`. The composer holds the text.
- **Send with the chord.** Run `piluzctl key Enter --cmd`, then `piluzctl wait --within messages --text "<text>"`. The printed path ends in `messages/message-rows/m<id>/body/b0`.
- **Composer emptied.** Run `piluzctl find --role textbox --label "Message"`. Its `text` is `""`.
- **Server view.** Run `piluzctl server-messages send-chord`. The last entry has `"topic": "welcome"` and `"content": "<p><text></p>"`.
- **Proof.** Run `piluzctl snap send-chord-after` and `piluzctl tree send-chord-after`. The message is the last row, under `Mock User`.
- **Send with the button.** Repeat with a second text, replacing the chord with `piluzctl tap --role button --label "Send"`.
- **Enter adds a line.** Run `piluzctl fill --role textbox --label "Message" "line one"`, `piluzctl key Enter`, `piluzctl type "line two"`, then `piluzctl find --role textbox --label "Message"`. The `text` holds both lines, and `piluzctl server-messages send-enter` shows no new message. Send or clear it before the next recipe.

## Gotchas

- `piluzctl wait --text "<text>"` without `--within messages` also matches the composer while it still holds the text, and proves nothing.
- zmock stamps every sent message with the same fixed time (Nov 14, 2023), so order and ID prove recency, not the timestamp.
- The message count on `#general` in the sidebar stays at 1 unread: your own message is not unread.
- `send-empty` has no visible result. Prove it with `server-messages` before and after.
