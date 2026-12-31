---
name: verify-piluz
description: Launch the real Piluz desktop app (Rust, Rune UI) against the zmock Zulip server and drive its window through Rune's inspect socket to prove a change works. Use after changing anything a user can see or do in Piluz (sign-in, sidebar, Conversations, composer, Settings, shortcuts), when asked to verify, demo or screenshot the app, or when unit tests pass but the behavior in the running app is in doubt.
---

# Verify Piluz

Piluz is a desktop GUI. This skill starts a real window signed in to `zmock` (the mock Zulip server in `tools/zmock`), sends clicks and keys through Rune's `--inspect-socket`, and saves screenshots, element trees and the server's own view of the result.

Everything goes through one helper. Run it from the repository root:

```sh
.agents/skills/verify-piluz/piluzctl.py <command>
```

`piluzctl.py --help` lists every command. The feature recipes are in [features/README.md](features/README.md). Read that index before driving, and use the matching feature file as the recipe.

## Launch

1. Build the debug app with the inspect socket and the mock server. A release build has no inspect socket.

   ```sh
   cargo build --locked -p app --features scenes -p zmock
   ```

2. Start both:

   ```sh
   .agents/skills/verify-piluz/piluzctl.py up
   ```

   `up` starts `target/debug/zmock serve` on a free port of 127.0.0.1 and `target/debug/piluz --inspect-socket <run dir>/inspect.sock --inspect-background` with:

   - `PILUZ_DATA_DIR=<run dir>/data`, an empty disposable directory, so the user's Accounts are never read. The SQLite schema migrates on first sign-in.
   - `RUNE_CREDENTIALS=memory`, so the API key goes to an in-memory store, not the OS keychain, and no keychain prompt appears.
   - `PILUZ_LOG=debug`.

   Ready means `up` printed `ready: the sign-in screen is showing`. It waits for the sign-in card, not just for the process.

3. Sign in the way a user does, through the form:

   ```sh
   .agents/skills/verify-piluz/piluzctl.py signin
   ```

   Ready means it printed `signed in to Piluz Mock as alice@example.com`, which it does only once the first Conversation and its `Message` composer are showing. The sidebar then lists `#general` with the Topic `welcome`, and the people `Mock User (you)` and `Mock Friend`.

The window opens on the user's screen but stays in the background and does not take focus. Tell the user a Piluz window will appear.

## Doctor

Run this first whenever anything looks off. It changes nothing:

```sh
.agents/skills/verify-piluz/piluzctl.py doctor
```

It checks that both processes `up` started are alive and still ours, that the inspect socket answers `hello`, that zmock answers `/api/v1/server_settings`, and that `target/debug/piluz` is not older than the Rust sources. It ends with `ok: this instance is worth driving`, or lists what is wrong and exits non-zero. A stale binary means: rebuild, `down`, `up`.

## Checks

Two kinds of verification, and each feature file says which applies to each sub-feature:

- **check**: a scripted journey with a pass or fail result and an exit code. Use it wherever the expected result is a fact: an element exists, a rect is inside the window, the server holds the message, the log has the warn.
- **judge**: you drive the steps, save a screenshot or tree, and decide against the criterion the feature file states. Use it for what a script cannot decide: whether a screen looks right, reads well, or matches a design.

Run every check from nothing. It starts and stops its own instances:

```sh
.agents/skills/verify-piluz/piluzctl.py check all
```

It prints one `PASS <name>: ...` or `FAIL <name>: <reason>` line per check and exits non-zero if any failed. The checks are `settings`, `signin`, `send`, `edit`, `message-menu`, `new-topic`, `help`, `quick-keys`, `agent-draft`, `agent-send` and `offline`. Run one alone with `piluzctl.py check <name>`: `settings` needs no instance up, `signin` needs `up`, the others need `up` and `signin`.

A change to a feature needs its check to pass and its judge items looked at. When you add behavior a script can decide, add it to that feature's `check_*` function in `piluzctl.py` and list it in the feature file. A check that fails is a finding: report it, and never weaken the check to make it pass.

What these checks do not cover is listed, with the test that does, in [features/README.md](features/README.md) under "Verified elsewhere".

## Drive

Selectors are the same for `find`, `tap`, `fill` and `wait`: any of `--role`, `--label`, `--text`, `--key`, `--within <ancestor key>`, `--nth`. Prefer role plus accessible label. Element keys repeat (`input`, `text`, `label`), so pair a key with `--within`.

| Action | Command |
|---|---|
| See what matches | `piluzctl.py find --role button` |
| Click | `piluzctl.py tap --role button --label "Send"` |
| Focus a field and type | `piluzctl.py fill --role textbox --label "Message" "hello"` |
| Type into the focused field | `piluzctl.py type "more text"` |
| Press a key | `piluzctl.py key Enter --cmd`, `piluzctl.py key '?'`, `piluzctl.py key Escape` |
| Wait for the result | `piluzctl.py wait --within messages --text "hello"` |
| Resize the window | `piluzctl.py call window.resize '{"width":941,"height":508}'` |
| Anything else in the protocol | `piluzctl.py call <method> '<json params>'` |

`--cmd` is the primary modifier: Command on macOS, Control on Linux and Windows.

The background window draws a frame only when asked, and `find` and `tree` read the last frame drawn. `piluzctl.py find`, `tap`, `fill`, `wait` and `tree` ask for a fresh frame first. A raw `piluzctl.py call find` or `call tree` does not, and can return the screen as it was before a network answer arrived.

Handles that exist in the signed-in window:

- Sidebar: buttons `Inbox`, `Combined Feed`, `Mentions`, `Starred`, `Browse channels`, `+ New direct message`, `Settings`, `Mute notifications`; the button `Filter channels and topics` shows and hides the search field of the same name; a Channel's name is the button `#general, 1 unread`, which opens the list of its Topics, and the button `Topics, #general` before it folds them; the button `Filter topics, #general` opens a field under it that filters its Topics, and its menu is the button `Channel actions, #general`.
- Conversation: the heading has key `heading` inside `conversation-header` and its label is `#general › welcome`; the link `#general` in it goes to the list of the Channel's Topics, where the button `welcome` (key `open-topic`) opens one; message bodies are under the key `messages`; textbox `Search messages`.
- Composer: textbox `Message`, textbox `Topic name` (new-Topic mode only), buttons `Send`, `Attach a file`, `Emoji picker`.
- Sign-in screen: textboxes `Server URL` and `Email`, the API key field (key `input` within `api-key`, it has no label), buttons `Check server` and `Sign in`.

To discover handles for a screen not listed here, run `piluzctl.py tree <name>` and read the saved file: one line per labelled element, as `path | role | label or text`.

## Evidence

Evidence goes to `target/verify-piluz/evidence/<run id>/` (printed by `up` and `doctor`; `target/` is ignored by git).

| What | Command | File |
|---|---|---|
| Screenshot | `piluzctl.py snap <name>` | `<name>.png` |
| Labelled element tree | `piluzctl.py tree <name>` | `<name>.tree.txt` |
| What the server holds | `piluzctl.py server-messages <name>` | `<name>.server.json` |
| App and server logs | copied by `down` | `piluz.log`, `zmock.log` |

Proof standards:

- Drive the path a user takes: the form, the menu, the key. `piluzctl.py call` is for window control and reads, not for skipping the UI.
- Capture the action and the result: a `snap` before the decisive key or click, and a `snap` plus `tree` after.
- For anything that writes, also capture the second view: `server-messages` reads zmock over its HTTP API, independent of the app's own state.
- Read the screenshots you saved before claiming a pass.
- zmock is the mock boundary. It is not Zulip: a pass here says Piluz sends and renders correctly, not that a real server accepts the request. Say so in the report. For behavior that depends on a real server, use the Docker Zulip demos in `scripts/m*-docker-demo.sh` and state that they were or were not run.

## Cleanup

```sh
.agents/skills/verify-piluz/piluzctl.py down
```

`down` asks Piluz to quit over the socket, then stops only the two process IDs `up` recorded, after checking each still carries this run's socket path or port in its command line. It never kills by name. It copies both logs into the evidence directory, deletes the run directory (data, socket) and the state file, and leaves `target/verify-piluz/evidence/` alone. Run `down` after a failed attempt too.

## Isolation

- One driven instance at a time. An unbundled `target/debug/piluz` claims a per-user single-instance socket, so a second one hands its launch to the first and exits. `up` refuses while a run is recorded and reports an instance that exits at once.
- Do not drive a Piluz that this skill did not start. A `Piluz.app` the user installed does not conflict and is never touched.
- The in-memory credential store means a restarted Piluz has the Account but no API key. Offline cold start with a kept sign-in cannot be verified with this harness; `cargo test --locked -p app --test m1_flow` covers it.

## Offline scenes

For a look at a screen with no server, a scenes build renders a built-in demo without opening a window:

```sh
PILUZ_DATA_DIR="$(mktemp -d)" target/debug/piluz --snap /tmp/piluz-scene.png --scene settings
```

Scene names are the table in `crates/app/src/main.rs` (`skeleton`, `m4-daily`, `dm-inbox`, `settings`, `login`, and others). A scene is canned state, so it proves layout, not behavior.

## Keeping this current

Run `/maintain-verification-skill` when the app's screens or labels change.
