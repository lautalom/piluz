# Rune gaps

Gaps in `anomalyco/rune` at pinned commit `f89a243c4c26616d73d5c2773ac441ced71c4ae3` that affect Piluz, grounded in [docs/ground-truth.md](ground-truth.md). None are fixed by forking or vendoring Rune.

## Gap 1: No HTML display widget for Zulip message content

- What we needed: render Zulip server-rendered HTML (`p`, headings, lists, tables, `codehilite`, KaTeX, spoilers, mentions, channel/topic/message links, emoji, inline images, videos, embeds, `<time>`) inside `zui`.
- What is missing: Rune has no HTML-to-`El` display widget. `rune-markdown` parses CommonMark/GFM (requesting `apply_markdown=false` drops server-side mentions, emoji, linkifiers, image previews, thumbnails, and KaTeX), `rune-edit/src/html.rs` only handles clipboard HTML round-trips, and `rune-runtime-a11y` only exports static HTML.
- Source: [docs/ground-truth.md §1.6](ground-truth.md#16-rich-content) and [§2.7](ground-truth.md#27-server-rendered-message-html).
- Workaround: build `zrender` as a pure, fuzzable HTML-to-`RenderDoc` parser and map `RenderDoc` nodes to Rune `El`, text spans, pills, and `InlineImage` in `zui`.
- Upstream status: no upstream issue drafted (HTML display is application-specific).

## Gap 2: Native image fetching and HTTP TLS

- What we needed: fetch authenticated Zulip uploads (`/user_uploads/...`), thumbnails, and custom emoji over HTTPS and display them in `zui`.
- What is missing: `ImageCache::url` fetches over HTTP only on web; on native desktops it treats the URL as a local file path. `rune-http` is a blocking HTTP/1.1 client with no bundled TLS or root certificate store.
- Source: `crates/rune-image/src/from_url.rs` and `crates/rune-http/src/lib.rs` at `f89a243c` ([docs/ground-truth.md §1.6](ground-truth.md#16-rich-content), [§1.7](ground-truth.md#17-platform-glue)).
- Workaround: fetch images and API traffic in `zapi` (`reqwest` with rustls), cache image bytes in a 256 MB per-Account LRU disk cache managed by `zstore`, and pass decoded bytes to Rune `Pixels` / `ImageCache`.
- Upstream status: draft candidate for `ImageCache::url` documentation / pluggable loader once M1 is running.

## Gap 3: Notifications lack Linux inline reply and require a bundled macOS `.app`

- What we needed: M4 native notifications with inline reply and click-to-focus on Linux and macOS.
- What is missing: `rune-notify` on Linux (`org.freedesktop.Notifications` / XDG portal) exposes no reply text box, and notification clicks arrive only while the posting process is running. On macOS, `UNUserNotificationCenter` reports `available` only inside a bundled `.app` with a bundle identifier (unbundled `cargo run` binaries show no notifications).
- Source: `crates/rune-notify/src/lib.rs` at `f89a243c` ([docs/ground-truth.md §1.7](ground-truth.md#17-platform-glue)).
- Workaround: use `rune-notify` behind `zplatform::Notifier` for M4 with click-to-focus on Linux and bundled `.app` notifications on macOS. Defer custom Linux D-Bus inline reply past M4 (listed in [docs/roadmap.md](roadmap.md)).
- Upstream status: draft candidate after M4 notification testing.

## Gap 4: Unverified live keychain backends on macOS and Linux

- What we needed: OS keychain storage for API keys on Linux (Secret Service) and macOS (Keychain), with zero secrets in plain config files.
- What is missing: in `crates/rune-shell/src/credentials.rs` at `f89a243c`, only the Windows Credential Manager backend has been exercised against a real store. macOS Keychain and Linux Secret Service were compiled and unit-tested behind internal seams without live calls. All calls block and must run off the UI thread.
- Source: `crates/rune-shell/src/credentials.rs` line 50 at `f89a243c` ([docs/ground-truth.md §1.7](ground-truth.md#17-platform-glue)).
- Workaround: wrap `rune-shell::credentials` behind `zplatform::SecretStore` (`RuneSecretStore` with `rune-shell` features `["dbus", "desktop-shell"]`; `dbus` alone compiles only the stub returning `Unsupported`), run calls on a background worker, and execute live Secret Service and Keychain smoke tests in M1. Keep a clean swap path to the `keyring` crate if a live backend fails.
- Verification update (`c24302a`): Linux Secret Service (`gnome-keyring-daemon` / `org.freedesktop.secrets`) passed the live `live_os_keychain_round_trip` test with `is_persistent() == true` and no leftover keyring entry. Over non-interactive SSH on `macm6`, `live_os_keychain_round_trip` compiled and returned `Backend("credential store access denied")` (`CredentialError::Denied`) in 0.05 s; interactive GUI-session verification on `macm6` remains pending.
- Upstream status: live test results can inform an upstream report or PR draft if bugs surface.

## Gap 5: `El::virtual_rows` limits selection, find, and accessibility to mounted rows

- What we needed: cross-message text selection, find-in-conversation, and complete accessibility tree traversal across a 100k-message topic.
- What is missing: rows outside `virtual_rows`'s mounted window (viewport plus up to two viewports per side) have no elements, so text selection, Tab order, element-tree find, and `rune-a11y` only see built rows.
- Source: `crates/rune-el/src/el/virtual_rows/builders.rs` at `f89a243c` ([docs/ground-truth.md §1.5](ground-truth.md#15-lists)).
- Workaround: run search through `zstore` FTS5 and Zulip narrow APIs instead of element-tree find. Accept mounted-window selection through M4 and revisit keyboard/screen-reader navigation in the M5 accessibility pass.
- Upstream status: not drafted yet.

## Gap 6: Math rendering limited to display fences and pulls in `wasmi`

- What we needed: render Zulip KaTeX inline and display math from server HTML.
- What is missing: Rune has no KaTeX HTML renderer. `rune-kit-core`'s optional `math` feature runs sandboxed RaTeX inside `wasmi` with OFL-1.1 KaTeX fonts, and targets closed `latex`/`math` display fences only.
- Source: `crates/rune-kit-core/Cargo.toml` at `f89a243c` ([docs/ground-truth.md §1.6](ground-truth.md#16-rich-content), [§1.9](ground-truth.md#19-early-gaps-for-docsrune-gapsmd)).
- Workaround: extract `<annotation encoding="application/x-tex">` in `zrender` and render styled TeX text in M1. M4 enabled `rune-kit` (`default-features = false, features = ["markdown", "math"]`) for `Block::MathDisplay` via dynamic backtick-fenced `rune_kit::Markdown` (since `rune-kit-core`'s `poll_or_enqueue` and `poll_inline` are `pub(crate)`), driven by `MathClient::set_waker` and `MathClient::changed()` in `app`'s `setup`/`poll` (`--snap` needs `--at 3` so typesetting completes before capture). Enabling `rune-kit` math and `rune-notify` grew the stripped Linux x86_64 release binary from 42,997,240 bytes (M3) to 47,057,528 bytes (+4,060,288 bytes, +9.44%); the stripped macOS arm64 release binary grew from 38,194,160 bytes (M3) to 42,258,704 bytes (+4,064,544 bytes, +10.64%). Inline KaTeX typesetting is listed in [docs/roadmap.md](roadmap.md).
- Upstream status: not drafted yet.

## Gap 7: No bundled emoji or CJK fonts

- What we needed: color emoji and CJK text rendering out of the box on Linux and macOS.
- What is missing: `rune-text-fonts` bundles only Inter and IBM Plex Mono. Emoji and CJK glyphs load lazily from installed system fonts via fontconfig (Linux) or CoreText (macOS); Linux hosts without those fonts show missing glyphs.
- Source: `crates/rune-text-fonts/src/fonts/system_fonts.rs` and `fallback.rs` at `f89a243c` ([docs/ground-truth.md §1.4](ground-truth.md#14-text-capabilities)).
- Workaround: rely on installed OS fonts for Unicode emoji and CJK (document recommended Linux packages such as `noto-fonts-emoji` and `noto-fonts-cjk`), and fetch Zulip custom emoji through `zapi`/`zstore` to render via `InlineImage`.
- Upstream status: no upstream issue needed (intentional binary-size choice).

## Gap 8: `rune-update` has no known production user

- What we needed: signed auto-update in M5.
- What is missing: `rune-update` is not re-exported by `rune`, and `opencode-rune` ships its own `features/updater` instead of using it.
- Source: `crates/rune-update/src/lib.rs` at `f89a243c` ([docs/ground-truth.md §1.7](ground-truth.md#17-platform-glue)).
- Workaround: wrap auto-update behind `zplatform::Updater` and evaluate `rune-update` end-to-end in M5 before locking in an updater backend.
- Upstream status: not drafted yet.

## Gap 9: Rapid `dev` churn, no tags, red CI shards, and stale docs

- What we needed: a tagged, green-CI release of Rune.
- What is missing: Rune has no git tags, averaged ~350 commits/day during the week ending 2026-12-20, failed macOS test shards at `f89a243c` (and Linux/Windows/macOS shards on three earlier inspected commits), and still carries README/`PLAN.md` text describing removed Parley, `winit`, Taffy, and AccessKit dependencies.
- Source: [docs/ground-truth.md §1.8](ground-truth.md#18-recommended-pin).
- Workaround: pin exact commit `f89a243c4c26616d73d5c2773ac441ced71c4ae3` on Rust `1.99.1`, enforce single-rev consistency in CI with `scripts/check_rune_pins.py`, and smoke-test live Linux and macOS windows on every bump ([ADR 0004](adr/0004-pin-rune-dev-post-rewrite.md)).
- Upstream status: not drafted yet.

## Gap 10: Minor platform and editor caveats

- Tray on GNOME requires a user-installed StatusNotifierItem extension (`crates/rune-shell/src/tray.rs`).
- `TextEdit` uses a contiguous `String` rather than a rope (`PLAN.md` §9); adequate for chat messages, slow only for very large single paragraphs.
- Windows IME uses IMM32 only (no TSF under `crates/rune-window/src/win32/ime/`); Windows is deferred to last.

## Gap 11: M1 headless testing, image equality, and release `--snap` quirks

- `Runtime::click` calls `settle_all`, which re-sticks `ScrollSpec { stick_bottom: true }` containers to the bottom; tests that click elements after scrolling must send pointer events (`pointer_move`, `pointer_down`, `pointer_up`) instead.
- `rune::Pixels` does not implement `PartialEq`, so view state holding `Pixels` (`PiluzViewState`) cannot derive `PartialEq`.
- Release builds omit Rune's `tooling` feature by default, so `--snap` is ignored in release binaries (it works in debug builds).

## Gap 12: `El::key_layer` runs before text input only when focus is outside the layer

- What we needed: intercept `Up`, `Down`, `Tab`, `Enter`, and `Escape` for the composer's autocomplete popup while the composer `TextEdit` keeps focus.
- What is missing or unexpected: at `f89a243c`, `rune-runtime` runs a `key_layer` before text editing and focus traversal only when focus is outside the element that carries the layer, and it runs only the single last mounted `key_layer` (`rune-runtime/src/runtime/input/focus/keys.rs:14-26, 147-152`). Wrapping the composer container prevents intercepting keys before the editor handles them, and attaching a second `key_layer` to the autocomplete popup shadows the window's shortcut `key_layer` whenever focus leaves the composer.
- Workaround: keep a single `.key_layer` on the `"window"` root element and route autocomplete keys (`Up`, `Down`, `Tab`, `Enter`, `Escape`) inside `"window"`'s `on_key_preview`, guarded on `composer.body.focused` and `emoji_picker.is_none()` so `Enter` inside the emoji search field, topic input, or inline edit box is never captured and `Escape` dismisses help, emoji picker, autocomplete, and search in order.
- Upstream status: not drafted yet.

## Gap 13: App-wide unread badge returns `Unsupported` on Linux and Windows

- What we needed: show the summed unread count across Organizations on the dock, launcher, or taskbar badge on Linux and macOS.
- What is missing: `rune_shell::taskbar::set_badge` returns `Err(AppBadgeError::Unsupported)` on Linux and Windows at `f89a243c` (only macOS Dock and `wasm32` implement it). Linux `com.canonical.Unity.LauncherEntry` badges are exposed only on `WindowHandle::set_taskbar` (`crates/rune-host/src/window/handle.rs:564`), which `AppSpec`-launched single windows do not expose to `poll` or `Tx`.
- Workaround: `RuneTrayController` applies the count to the macOS Dock and stops calling the backend after the first `Unsupported` error on Linux, treating it as a quiet no-op.
- Upstream status: not drafted yet.

## Gap 14: `rune_notify::app_focused()` returns `false` on Linux and lacks a main-thread check on macOS; `post` ignores headless mode

- What we needed: suppress notifications while Piluz is focused on the active Conversation, and keep headless runs from posting real desktop notifications.
- What is missing: `rune_notify::app_focused()` always returns `false` on Linux (`crates/rune-notify/src/lib.rs:594-597`) and calls `+[NSApplication sharedApplication]` without a main-thread check on macOS (`mac.rs:521-530`). `rune_notify::post` also ignores `rune::is_headless()`.
- Workaround: track window focus through `El::on_window_focus` in `app::view`, and keep `MemoryNotifier` and `MemoryTrayController` in `AppHost::new_from_env` whenever `rune::is_headless()` is true.
- Upstream status: not drafted yet.

## Gap 15: `El::on_visible_rows_detail` runs after `poll` and skips unchanged ranges

- What we needed: debounced auto-mark-as-read on scroll, on live unread arrival in a focused idle window, and when toggling `Auto-mark read` from off to on.
- What is missing: `deliver_visible_rows` runs after `poll` in Rune's frame loop (`rune-runtime/src/runtime/frame/step.rs`), returning `false` from `on_visible_rows_detail` does not trigger another `poll`, and `virtual_list/window.rs:379` suppresses re-emission when `VisibleRows` matches the previously reported range.
- Workaround: cache `last_visible_rows` tagged by `messages_version` (`PiluzViewState::recheck_visible_rows`) to replay rows when focus returns or `auto_mark_read` turns on, and notify the host via `HasViewState::on_seen_messages_queued` so `AppHost` ingests newly queued IDs and arms its debounce timer inside the callback.
- Upstream status: not drafted yet.
