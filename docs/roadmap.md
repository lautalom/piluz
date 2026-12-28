# Roadmap

Project Piluz builds a native Rust and Rune desktop client for Zulip (`zulip_feature_level >= 277`, Zulip 9.0+). Decisions behind this plan live in [docs/adr/](adr/) and [GLOSSARY.md](../GLOSSARY.md); verified platform and API facts live in [docs/ground-truth.md](ground-truth.md).

## Platform order

1. Linux (x86_64) first, verified locally on `mfm`.
2. macOS verified locally on a Mac laptop starting in M0 (window smoke check) and bundled as `.app` for M4 notifications and M5 signing.
3. Windows (x86_64) last. CI is set up to build, test and package it, with `scripts/package-windows.ps1` producing the archives. On 2026-12-25 the portable ZIP passed a smoke check in a Windows 11 virtual machine: startup without the Visual C++ redistributable, rendering, single instance, `piluz://` links and `--version`. The same day `7a43a0b` passed there with a server on a loopback address: login, a Credential Manager key that survives a restart, sending Unicode text, opening an external link once, a toast notification, the embedded icon, the dark title bar and the centered window. Uploading a file to a live server and IMM32 IME input are still to be tested, `piluz.exe` has no Authenticode signature, and TSF IME input is not supported.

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

### M0: Skeleton (done)

- Workspace matching [docs/contracts.md](contracts.md) builds on Rust `1.99.1` with Rune pinned at `f89a243c4c26616d73d5c2773ac441ced71c4ae3` and zero `[patch.crates-io]` entries.
- `piluz` opens a Rune window on Linux and passes a `--snap` headless frame smoke check. Mac laptop runs verify a live macOS window early before committing further UI work ([ADR 0004](adr/0004-pin-rune-dev-post-rewrite.md)).
- `zplatform::logging` redacting `tracing` subscriber and `tests/redaction.rs` exist and pass.
- `scripts/check_rune_pins.py`, `scripts/ci-local.sh`, and `.github/workflows/ci.yml` (Linux, macOS and Windows matrix; Windows joined after M5) are committed.
- Release binary size recorded.

### M1: Read-only (done)

- Log in with email (or LDAP username when `require_email_format_usernames` is false) and API key against `ghcr.io/zulip/zulip-server:13.5-0` (seeded via `manage.py create_realm` / `create_user` plus `POST /api/v1/fetch_api_key`). Reject servers with `zulip_feature_level < 277` (tested in `zmock`).
- Store API keys strictly in `zplatform::SecretStore` (live-test Linux Secret Service and macOS Keychain).
- `zmodel`, `zstore` (one SQLite WAL file per Account, [ADR 0002](adr/0002-per-account-sqlite-wal.md)), and `zsync` handle Channels, Topics, and 1:1/group Direct Messages from day one.
- Render Channels, Topics, Direct Messages, and the last 50 messages of a Conversation from real server HTML via `zrender` (styled TeX fallback from `<annotation encoding="application/x-tex">`, read-only poll/todo state from `submessages`, custom emoji and authenticated images via a 256 MB per-Account LRU disk cache).
- Lazy per-Conversation backfill; `zmodel` RAM holds sidebar metadata plus only the active Conversation window.
- Survives restart and paints from cache in under 300 ms.
- `zrender` snapshot tests and a 1-hour `cargo fuzz` run with zero panics.

### M2: Live (done)

- New messages, edits (including `rendering_only` thumbnail updates), deletions, reactions, typing indicators, `user_topic` changes, and read-state changes arrive in under 1 s via `POST /api/v1/register` and long-poll `GET /api/v1/events`.
- Recover from a 10-minute network outage and `BAD_EVENT_QUEUE_ID` with no gaps and no duplicates (full re-register plus re-fetch of open views).
- `zmodel` property tests confirm applying any event sequence followed by a full resync yields the same state.
- `zsync` passes `zmock` chaos tests (dropped connections, 500s, slow responses, out-of-order delivery, queue expiry).

### M3: Write (done)

- Multi-line composer with @-mention, Channel/Topic autocomplete, emoji picker, file upload (`POST /api/v1/user_uploads`), message edit, delete, reactions, and online-only message sends with Retry on failure ([ADR 0003](adr/0003-online-only-sends-for-m3.md)).
- Drafts scoped per `(Account, Conversation)` plus one new-topic Draft per Channel, flushed asynchronously on a background `zstore` thread (50 ms debounce, SQLite WAL, `synchronous = NORMAL`). Survives `kill -9` mid-typing.
- Enable `rune-kit-core` `math` display math blocks and interactive poll/todo actions (`POST /api/v1/submessage`) in M3 or M4.
- Keystroke-to-glyph latency under 8 ms measured in the composer.

### M4: Daily driver (done)

- Exact unread parity with Zulip web (`is_row_muted` / `aggregate_unread_data` rules, `user_topic` visibility policies, split wildcard-mention flags) verified against `ghcr.io/zulip/zulip-server:13.5-0`.
- Debounced auto-mark-as-read on scroll when the window is focused (`POST /api/v1/messages/flags`), manual mark-Conversation and mark-Channel-as-read actions, and a toggle to disable auto-mark-on-scroll.
- Virtual views: Combined Feed, Unread (called Inbox until [ADR 0008](adr/0008-dm-inbox-unread-and-presence.md)), Starred, and Mentions.
- Keyboard-first navigation mirroring Zulip web shortcuts where applicable.
- Search using Zulip Narrow syntax (and local `zstore` FTS5).
- Native notifications through `rune-notify` (click-to-focus on Linux; bundled `.app` on macOS).
- Tray/menubar badge via `rune-shell`.
- Multi-Organization support in a single window with a left Organization rail (Cmd/Ctrl+1 through 9). [ADR 0009](adr/0009-unified-sidebar-and-calm-ui.md) later replaced the rail with the Organization switcher.

### M5: Ship (engineering complete; pre-release human items pending)

- Opt-in `zulip://` registration for system-browser SSO (`mobile_flow_otp` / `otp_encrypted_api_key`), keeping `piluz://` for Piluz deep links and manual API-key paste as fallback ([ADR 0005](adr/0005-sso-callback-and-url-schemes.md)).
- Signed-manifest auto-update evaluated with `rune-update` (`zplatform::RuneUpdater` over `ReqwestUpdateTransport`, [ADR 0007](adr/0007-auto-updater-rune-update.md)); Linux (`scripts/package-linux.sh`) and macOS (`scripts/package-macos.sh`, ad-hoc verified on `macm6`) packaging scripts and `.github/workflows/release.yml` committed.
- Accessibility pass: WCAG 2.2 AA palette contrast, target sizes, keyboard navigation, and `A11yAuditOptions::all()` plus custom checks across all 7 states and 20 translated locales (`virtual_rows` limits documented in [docs/rune-gaps.md](rune-gaps.md)).
- 36 CLDR locales supported with `rune-i18n` (20 translated, `ar` and `he` RTL mirrored and verified visually and geometrically).
- Scoped Red Team review across `zrender`, auth/SSO/redaction/`zplatform`, `zsync`, `app`, and release packaging completed; all 17 findings fixed with regression tests (0 Critical/High open).
- Remaining human-only pre-release items before publishing a release (tracked in [docs/release-checklist.md](release-checklist.md)):
  - Bump workspace version from `0.0.0` to the release version (e.g. `0.1.0`).
  - `PILUZ_UPDATE_ED25519_KEY`, `PILUZ_UPDATE_MANIFEST_URL`, and `PILUZ_UPDATE_PUBLIC_KEYS` were configured on `2026-12-25` (local seed backed up offline and shredded). macOS Developer ID signing and notarization secrets remain optional and deferred past `v0.1.0`; close the open items in ADR 0007 before shipping live updates.
  - Check `UNUserNotificationCenter` notifications with a Developer ID signed `/Applications/Piluz.app`. The interactive Keychain round trip (`live_os_keychain_round_trip`) passed on `macm6` in an Aqua session on 2026-12-25.
  - Run a manual real-browser SSO sign-in and OS `zulip://` claim/restore check on macOS. Linux passed on 2026-12-25, in an isolated Sway session.
  - Done on 2026-12-25: the courtesy notice to `support@zulip.com` about the compatibility phrase "Piluz, an unofficial native desktop client for Zulip" (no published trademark policy existed as of 2026-12-19). Emily replied the same day. The reply points to Zulip's Apache-2.0 license and welcomes unofficial apps in the Zulip Development Community.

### After M5

- Cross-Organization search (done): the "All organizations" toggle on search results searches the SQLite FTS5 cache of every Account, merges the matches by time, and shows the newest 200. It finds cached messages only. Opening a result switches to its Organization. Asking every server, and applying operators such as `channel:` and `is:` to the caches, are still open.

## Performance budgets

- Cold start to first painted message from cache: under 300 ms on a mid-range laptop.
- Scrolling a 100k-message Topic: holds display refresh rate, zero frames over 16 ms in profiler trace.
- Memory with 5 Organizations and 1M cached messages: under 200 MB resident RAM.
- Keystroke to glyph in the composer: under 8 ms.
- Binary size: recorded at every milestone and compared against the official Electron app install size.

Missing any budget fails the milestone until the owning crate delivers a profile, root cause, and fix.

## Next wave

Queued ahead of the remaining desired features below:

- **Logged-in one-click auto-update with live progress, restart-in-place, and Settings controls**: show update availability only once signed in, start download and apply from a single click with dynamic loading/progress feedback, persist the active Account, view/Conversation, and scroll or selected-message position so the restarted app reopens in the same place, and add persisted Settings controls for manual vs automatic update discovery, check frequency, and a "Check for updates" action to trigger discovery immediately.
- **Incremental recent-activity DM loading and typo-tolerant DM search** (done): the DM Inbox lists the 40 newest Direct Messages and adds 40 with each "Show more", unread and open ones are always listed, and previews are read from SQLite only for the rows listed. The search in the DM Inbox and in the DM picker tolerates one or two typos and any word order, after exact and accent-folded matches.
- **Immediate `?` keybindings overlay with `q` / `Escape` close**: ensure pressing `?` outside text inputs opens the keybindings reference immediately across keyboard layouts, and wire both `q` and `Escape` to close it.
- **Multiline Enter in composer with Ctrl/Cmd+Enter send and Send tooltip**: make plain Enter insert a newline in the message composer for multi-line formatting (keeping Enter for autocomplete selection when open), bind Ctrl+Enter (Cmd+Enter on macOS) to send, and show the send keybinding on hover over the Send button.
- **Resizable lateral sidebar and DM list with drag-line preview**: allow dragging the edge of the lateral sidebar (channels, topics, people) and the DM list pane to resize them; show a moving vertical guide line while the mouse button is held, re-render the pane's subcomponents to the new width on release (persisting the widths), and clip/truncate text that does not fit without wrapping.

## Desired features

Features intentionally left out of the initial milestones, tracked here for later work:

- **Optimistic local echo and persistent offline send queue**: add a local outbox table in `zstore` behind `zmodel::SendState` ([ADR 0003](adr/0003-online-only-sends-for-m3.md)). Use `Idempotency-Key` (v4 UUID) on servers at `zulip_feature_level >= 529` (Zulip 14.0+) for server-side retry deduplication, and `queue_id` + `local_id` / `local_message_id` reconciliation on older servers.
- **Native Linux notification inline reply**: implement a `zplatform` D-Bus / XDG portal backend bypassing `rune-notify` for inline reply text boxes on Linux desktops that support them.
- **Simultaneous multi-window support**: allow opening different Organizations in separate OS windows instead of only switching in one window.
- **Inline KaTeX math typesetting**: render inline `<span class="katex">` formulas graphically in addition to display math blocks.
- **Windows runtime validation, signing, and TSF IME**: the portable ZIP and `.tar.zst` are packaged in CI, and the Windows 11 checks listed under [Platform order](#platform-order) passed, including login, Credential Manager, external links and notifications. Still open are file upload to a live server, IMM32 input and an Authenticode certificate (the last two are in [docs/release-checklist.md](release-checklist.md)), and TSF input, since Rune has IMM32 only.
