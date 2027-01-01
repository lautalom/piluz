# Write offline

A user submits a message while Piluz has no connection. The message leaves the composer and shows at the end of the Conversation with `Queued (offline)` and a `Cancel` button. Once the connection is back it is sent, in the order written, and the server's copy takes its place.

## Sub-features

- `offline-queue` (check `offline`) shows each submitted message at once with `Queued (offline)` and empties the composer.
- `offline-cancel` (check `offline`) puts the text of a queued message back in the composer and removes its row.
- `offline-deliver` (check `offline`) sends every queued message once, in the order written, after the reconnect.
- `offline-look` (judge) Criterion: in `check-offline-queued.png` the two queued messages are the last rows, each with its status and `Cancel` under the text, and the bar at the bottom says the app is reconnecting. In `check-offline-delivered.png` neither has a status line and the connection notice in the bar is gone.
- `offline-new-topic` (check `offline`) lists a new Topic in the sidebar as `<topic>, not sent` after another Conversation is opened, and drops the mark once the message is delivered. v0.4.0 fails here: the Topic had no row until then.
- `offline-mark-look` (judge) Criterion: in `check-offline-new-topic.png` the Topic's row, and that of `welcome`, end with an amber circled exclamation mark that does not cover the name.
- `offline-restart` and `offline-failures` are in the README under "Verified elsewhere".

## How to get to it (user POV)

- Lose the connection (the bar at the bottom reads `Reconnecting in … s`), type in the `Message` field and press Ctrl+Enter (Cmd+Enter on macOS) or click `Send`.
- Click `Cancel` under a queued message to edit or drop it.

## Driving it with piluzctl

Preconditions:

- Signed in; the heading reads `#general › welcome`.
- `<text>` is unique to this run.

- **Go offline.** Run `piluzctl server stop`, then `piluzctl wait --key connection --within status-bar --timeout 20`. The connection notice exists only while there is connection trouble.
- **Submit.** Run `piluzctl fill --role textbox --label "Message" "<text>"` and `piluzctl key Enter --cmd`, then `piluzctl wait --within messages --text "<text>"`. The printed path has `message-rows/echo-<id>/body`.
- **Queued.** Run `piluzctl wait --within messages --text "Queued (offline)" --nth 0` and `piluzctl snap offline-queued`.
- **Cancel.** Run `piluzctl tap --role button --label "Cancel, <text>"`, then `piluzctl find --role textbox --label "Message"`. Its `text` is `<text>` again and the row is gone.
- **New Topic.** Start a Topic from the menu of `#general`, submit its first message, and open `welcome` again. `piluzctl find --within sidebar-lists --role button --label "<topic>, not sent"` finds its row.
- **Reconnect.** Run `piluzctl server start`. Piluz retries on its own schedule, so allow 90 s: `piluzctl wait --within messages --text "<text>" --timeout 90` prints a path with `message-rows/m<id>/body` once the server's copy has replaced the row.
- **Server view.** Run `piluzctl server-messages offline-after`. The text is there once.

## Gotchas

- `piluzctl server start` starts a new zmock with the seed data only. Messages sent earlier in the run are gone from the server, though Piluz still shows them from its cache. Compare by text, never by count.
- Two queued rows both say `Queued (offline)`, so that query is ambiguous without `--nth 0`.
- A row's key is `echo-<random id>`. Find its buttons by label: `Cancel, <first 40 characters of the text>`, and `Retry, …` on a failed one.
- The first tap on `Cancel` can miss when the list is still settling after a new row. The check taps up to three times; by hand, `find` the button again before deciding it does not work.
- Submit before the bar appears and the row reads `Sending…` until Piluz notices the lost connection.
- Delivery after the reconnect took about 11 s in one run; the wait between tries doubles up to 60 s.
