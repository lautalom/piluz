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

## Feature entry contract

Each feature file starts with an H1 title and one paragraph on the user-visible behavior, then exactly four H2 sections in this order: `Sub-features`, `How to get to it (user POV)`, `Driving it with piluzctl`, `Gotchas`.

## Features

- [Sign in](./sign-in.md) covers adding an Organization with email and API key.
- [Send a message](./send-message.md) covers sending to the open Conversation with the send chord and the Send button, and that Enter adds a line.
- [Start a new Topic](./new-topic.md) covers the Channel menu entry, the first message, and the Topic opening once it is sent.
- [Shortcuts help](./shortcuts-help.md) covers opening the overlay with `?` and closing it with `q`, Escape and the Close button.

## Not mapped yet

Direct Messages and the DM inbox, search, Settings (language, profile picture, pane widths), reactions and message actions, Channel browser, attachments, browser sign-in, notifications, self-update.
