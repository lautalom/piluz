# Piluz verification map

This directory is the maintained source for verifying what a user can do in Piluz. Read this index before driving the app, then use the matching feature file as the recipe.

`piluzctl` below means `.agents/skills/verify-piluz/piluzctl.py`, run from the repository root.

## Baseline preconditions

- `cargo build --locked -p app --features scenes -p zmock` has run since the last source change.
- `piluzctl up` printed `ready: the sign-in screen is showing`.
- `piluzctl doctor` ends with `ok: this instance is worth driving`.
- Every recipe except sign-in starts after `piluzctl signin`.
- zmock's seed: Organization `Piluz Mock`; Channel `#general` with Topic `welcome` holding `first`, `second`, `third` from Mock Friend; people `Mock User (you)` and `Mock Friend`.
- Never drive an instance this run did not start.

## Driving conventions

- Start every recipe from the baseline unless its preconditions say otherwise.
- Prefer `--role` with `--label`. Pair a bare `--key` with `--within`.
- After an action, `piluzctl wait` for the element that proves it. Do not sleep.
- Before pressing a single-key shortcut, move focus out of text fields: `piluzctl tap --key heading --within conversation-header`.
- zmock keeps what a run sent until `piluzctl down`. Use text that is unique to the run, and start a fresh instance for a clean seed.

## Proof and skip reporting

- Capture the action and the resulting state: `piluzctl snap` before the decisive key or click, `snap` and `tree` after.
- A write also needs `piluzctl server-messages <name>`, the server's own view.
- Record the feature ID and the entry point used with every artifact name, such as `send-enter-chord-before`.
- Report an entry point you could not drive with the command you tried and what blocked it. Do not report it as verified through a different entry point.
- State in the report that the server was zmock.

## Check or judge

Every sub-feature is tagged in its feature file:

- `check` is decided by `piluzctl check <name>`, with an exit code. Run it; do not re-drive it by hand unless it fails and you need to see why.
- `judge` is decided by you from a screenshot or tree, against the criterion written next to it.

`piluzctl check all` runs every check from nothing.

## Feature entry contract

Each feature file starts with an H1 title and one paragraph on the user-visible behavior, then exactly four H2 sections in this order: `Sub-features`, `How to get to it (user POV)`, `Driving it with piluzctl`, `Gotchas`.

## Features

- [Sign in](./sign-in.md) covers adding an Organization with email and API key.
- [Send a message](./send-message.md) covers sending to the open Conversation with the send chord and the Send button, and that Enter adds a line.
- [Edit a message](./edit-message.md) covers what Enter does in the edit box, and the setting that changes it.
- [Message menu](./message-menu.md) covers the "More actions" button of a message: quick reactions, forwarding, marking unread, reminders, following the Topic, and copying.
- [Start a new Topic](./new-topic.md) covers the Channel menu entry, the first message, and the Topic opening once it is sent.
- [Shortcuts help](./shortcuts-help.md) covers opening the overlay with `?` and closing it with `q`, Escape and the Close button.
- [Saved settings](./settings-file.md) covers a `settings.json` with one invalid value.
- [Drafts from an AI agent](./agent-drafts.md) covers a Draft that an MCP client leaves with `piluz --mcp`.
- [Write offline](./offline-send.md) covers messages submitted without a connection: the queue, Cancel, and delivery after the reconnect.

## Verified elsewhere

These behaviors cannot be decided by driving the app against zmock. Run the test named instead, and say in the report that the app was not driven for them.

| Behavior | Why not here | Test |
|---|---|---|
| Re-registering after a server upgrade (`restart` events) | zmock sends every event type whatever the queue asked for | `cargo test --locked -p zapi piluz_register_request`; a real server for the rest |
| Links with a backslash | A click opens the user's browser | `cargo test --locked -p app --lib external_urls` |
| Visibility Policy for a Topic name in another case | Needs a server event zmock does not script from outside | `cargo test --locked -p app --lib a_visibility_policy_event` |
| Direct Message previews retried after a cache error | Needs a failing SQLite read | `cargo test --locked -p zmodel --test presence_and_previews deferred` |
| Typo tolerance and Return in the Direct Message search | zmock's seed has two people; the cases need chosen names | `cargo test --locked -p zui fold::tests`, `cargo test --locked -p zui dm_inbox_tests::return_` |
| File picker error in the profile picture section | Needs a picker that fails to open | `cargo test --locked -p zui profile_tests` |
| Queued messages surviving a restart or a kill | `RUNE_CREDENTIALS=memory` forgets the sign-in when Piluz stops, and nobody can sign in again while the server is down | `cargo test --locked -p app --test outbox` |
| A lost answer, a lost request, a failed lookup and a refusal while sending | zmock's faults are set from inside a test, not over its API | `cargo test --locked -p app --test outbox`, `cargo test --locked -p zmodel --test outbox` |
| Cached images surviving power loss | Needs a power loss | none; read `MediaCache::put` |

## Not mapped yet

Direct Messages and the DM inbox, search, Settings (language, profile picture, pane widths), reactions outside the message menu, starring and deleting, Channel browser, attachments, browser sign-in, notifications, self-update.
