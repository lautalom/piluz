# Roadmap

Project Piluz builds a native Rust and Rune desktop client for Zulip (`zulip_feature_level >= 277`, Zulip 9.0+). Decisions behind this plan live in [docs/adr/](adr/) and [GLOSSARY.md](../GLOSSARY.md); verified platform and API facts live in [docs/ground-truth.md](ground-truth.md).

## Platform order

1. Linux (x86_64) first, verified locally on `mfm`.
2. macOS verified locally on a Mac laptop starting in M0 (window smoke check) and bundled as `.app` for M4 notifications and M5 signing.
3. Windows deferred until after Linux and macOS reach M5 (IMM32 IME and packaging validation happen then).

## Workflow, review, and Red Team policy

- Implementation runs in Orca `claude` workers on isolated git worktrees (`claude-opus-5-5` for high-risk crates and architecture work, Sonnet for well-scoped crates, fixtures, and harnesses).
- Code and architecture reviews run on Antigravity (Neon for deep reviews, Helium for narrow diff checks).
- Red Team reviews are scoped to high-risk surfaces instead of running on every milestone:
  - `zrender` HTML parser and fuzzing corpus (untrusted server HTML and inline styles/URLs)
  - Secret redaction, keychain handling, and `zulip://login` SSO callback parsing
  - `zsync` hostile-server and queue-expiry recovery under `zmock` chaos
  - Pre-release hardening before M5 ships

## Milestones

Each milestone ends with a runnable demo, full local test results, binary size reporting, and a short status report. No milestone closes with a failing acceptance item.

### M0: Skeleton

- Workspace matching [docs/contracts.md](contracts.md) builds on Rust `1.99.1` with Rune pinned at `f89a243c4c26616d73d5c2773ac441ced71c4ae3` and zero `[patch.crates-io]` entries.
- `piluz` opens a Rune window on Linux and passes a `--snap` headless frame smoke check. Mac laptop runs verify a live macOS window early before committing further UI work ([ADR 0004](adr/0004-pin-rune-dev-post-rewrite.md)).
- `zplatform::logging` redacting `tracing` subscriber and `tests/redaction.rs` exist and pass.
- `scripts/check_rune_pins.py`, `scripts/ci-local.sh`, and a local `.github/workflows/ci.yml` (Linux + macOS matrix; no remote push) are committed.
- Release binary size recorded.

### M1: Read-only

- Log in with email (or LDAP username when `require_email_format_usernames` is false) and API key against `ghcr.io/zulip/zulip-server:13.5-0` (seeded via `manage.py create_realm` / `create_user` plus `POST /api/v1/fetch_api_key`). Reject servers with `zulip_feature_level < 277` (tested in `zmock`).
- Store API keys strictly in `zplatform::SecretStore` (live-test Linux Secret Service and macOS Keychain).
- `zmodel`, `zstore` (one SQLite WAL file per Account, [ADR 0002](adr/0002-per-account-sqlite-wal.md)), and `zsync` handle Channels, Topics, and 1:1/group Direct Messages from day one.
- Render Channels, Topics, Direct Messages, and the last 50 messages of a Conversation from real server HTML via `zrender` (styled TeX fallback from `<annotation encoding="application/x-tex">`, read-only poll/todo state from `submessages`, custom emoji and authenticated images via a 256 MB per-Account LRU disk cache).
- Lazy per-Conversation backfill; `zmodel` RAM holds sidebar metadata plus only the active Conversation window.
- Survives restart and paints from cache in under 300 ms.
- `zrender` snapshot tests and a 1-hour `cargo fuzz` run with zero panics.

### M2: Live

- New messages, edits (including `rendering_only` thumbnail updates), deletions, reactions, typing indicators, `user_topic` changes, and read-state changes arrive in under 1 s via `POST /api/v1/register` and long-poll `GET /api/v1/events`.
- Recover from a 10-minute network outage and `BAD_EVENT_QUEUE_ID` with no gaps and no duplicates (full re-register plus re-fetch of open views).
- `zmodel` property tests confirm applying any event sequence followed by a full resync yields the same state.
- `zsync` passes `zmock` chaos tests (dropped connections, 500s, slow responses, out-of-order delivery, queue expiry).

### M3: Write

- Multi-line composer with @-mention, Channel/Topic autocomplete, emoji picker, file upload (`POST /api/v1/user_uploads`), message edit, delete, reactions, and online-only message sends with Retry on failure ([ADR 0003](adr/0003-online-only-sends-for-m3.md)).
- Drafts scoped per `(Account, Conversation)` plus one new-topic Draft per Channel, flushed asynchronously on a background `zstore` thread (50 ms debounce, SQLite WAL, `synchronous = NORMAL`). Survives `kill -9` mid-typing.
- Enable `rune-kit-core` `math` display math blocks and interactive poll/todo actions (`POST /api/v1/submessage`) in M3 or M4.
- Keystroke-to-glyph latency under 8 ms measured in the composer.

### M4: Daily driver

- Exact unread parity with Zulip web (`is_row_muted` / `aggregate_unread_data` rules, `user_topic` visibility policies, split wildcard-mention flags) verified against `ghcr.io/zulip/zulip-server:13.5-0`.
- Debounced auto-mark-as-read on scroll when the window is focused (`POST /api/v1/messages/flags`), manual mark-Conversation and mark-Channel-as-read actions, and a toggle to disable auto-mark-on-scroll.
- Virtual views: Combined Feed, Inbox, Starred, and Mentions.
- Keyboard-first navigation mirroring Zulip web shortcuts where applicable.
- Search using Zulip Narrow syntax (and local `zstore` FTS5).
- Native notifications through `rune-notify` (click-to-focus on Linux; bundled `.app` on macOS).
- Tray/menubar badge via `rune-shell`.
- Multi-Organization support in a single window with a left Organization rail (Cmd/Ctrl+1 through 9).

### M5: Ship

- Opt-in `zulip://` registration for system-browser SSO (`mobile_flow_otp` / `otp_encrypted_api_key`), keeping `piluz://` for Piluz deep links and manual API-key paste as fallback ([ADR 0005](adr/0005-sso-callback-and-url-schemes.md)).
- Signed Linux/macOS builds and auto-update evaluation (`zplatform::Updater` wrapping `rune-update` or replacement).
- Accessibility pass (screen-reader labels, focus order, contrast, `virtual_rows` limits checked).
- Every locale Rune supports, with RTL verified.
- Scoped Red Team review across `zrender`, auth/SSO/redaction, and `zsync`.
- Ask Kandra Labs regarding use of the compatibility phrase "Piluz — a client for Zulip" before any public release (no published trademark policy exists as of 2026-12-19).

## Performance budgets

- Cold start to first painted message from cache: under 300 ms on a mid-range laptop.
- Scrolling a 100k-message Topic: holds display refresh rate, zero frames over 16 ms in profiler trace.
- Memory with 5 Organizations and 1M cached messages: under 200 MB resident RAM.
- Keystroke to glyph in the composer: under 8 ms.
- Binary size: recorded at every milestone and compared against the official Electron app install size.

Missing any budget fails the milestone until the owning crate delivers a profile, root cause, and fix.

## Desired features and contributor ideas

Features intentionally left out of the initial milestones, tracked here for later work or contributors:

- **Optimistic local echo and persistent offline send queue**: add a local outbox table in `zstore` behind `zmodel::SendState` ([ADR 0003](adr/0003-online-only-sends-for-m3.md)). Use `Idempotency-Key` (v4 UUID) on servers at `zulip_feature_level >= 529` (Zulip 14.0+) for server-side retry deduplication, and `queue_id` + `local_id` / `local_message_id` reconciliation on older servers.
- **Native Linux notification inline reply**: implement a `zplatform` D-Bus / XDG portal backend bypassing `rune-notify` for inline reply text boxes on Linux desktops that support them.
- **Simultaneous multi-window support**: allow opening different Organizations in separate OS windows instead of only switching via the left rail.
- **Cross-Organization unified search**: fan out search queries in Rust across each Account's SQLite database file and merge ranked results.
- **Inline KaTeX math typesetting**: render inline `<span class="katex">` formulas graphically in addition to display math blocks.
- **Windows packaging, signing, and TSF IME validation**: bring Windows up to parity after Linux and macOS finish M5.
