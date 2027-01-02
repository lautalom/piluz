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
- Workaround: use `rune-notify` behind `zplatform::Notifier` for click-to-focus on Linux and bundled `.app` notifications on macOS. For the reply box on Linux, `crates/zplatform/src/notify/linux.rs` calls `org.freedesktop.Notifications` itself through `rune-dbus`, while the server lists `inline-reply` in `GetCapabilities`. `rune-notify` still shows the notification on every other server, in Flatpak (the portal has no reply box), and without a session bus. A reply arrives only while Piluz runs.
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
- Workaround: run search through `zstore` FTS5 and Zulip narrow APIs instead of element-tree find. M5 accessibility tests (`a11y_tests::mounted_virtual_rows_cover_every_message` and `keyboard_opens_a_message_image`) confirmed Tab and `a11y_audit_with` reach only mounted rows, so tests scroll through the list to audit every message row.
- Upstream status: not drafted yet.

## Gap 6: Math is typeset only through `Markdown` and pulls in `wasmi`

- What we needed: render Zulip KaTeX inline and display math from server HTML.
- What is missing: Rune has no KaTeX HTML renderer. `rune-kit-core`'s optional `math` feature runs sandboxed RaTeX inside `wasmi` with OFL-1.1 KaTeX fonts, and draws math only from Markdown: closed `latex`/`math` fences for display math, and `$...$`, `\(...\)`, `$$...$$`, and `\[...\]` in a line of text. `math::poll_inline` and `math::poll_or_enqueue`, which return the typeset bitmap, are `pub(crate)`, so a `rich` text element cannot ask for one.
- Source: `crates/rune-kit-core/Cargo.toml` and `crates/rune-kit-core/src/math/mod.rs` (`poll_inline`, line 622; `poll_or_enqueue`, line 657) at `f89a243c` ([docs/ground-truth.md §1.6](ground-truth.md#16-rich-content), [§1.9](ground-truth.md#19-early-gaps-for-docsrune-gapsmd)).
- Workaround: extract `<annotation encoding="application/x-tex">` in `zrender` and render styled TeX text in M1. M4 enabled `rune-kit` (`default-features = false, features = ["markdown", "math"]`) for `Block::MathDisplay` via dynamic backtick-fenced `rune_kit::Markdown` (since `rune-kit-core`'s `poll_or_enqueue` and `poll_inline` are `pub(crate)`), driven by `MathClient::set_waker` and `MathClient::changed()` in `app`'s `setup`/`poll` (`--snap` needs `--at 3` so typesetting completes before capture). Enabling `rune-kit` math and `rune-notify` grew the stripped Linux x86_64 release binary from 42,997,240 bytes (M3) to 47,057,528 bytes (+4,060,288 bytes, +9.44%); the stripped macOS arm64 release binary grew from 38,194,160 bytes (M3) to 42,258,704 bytes (+4,064,544 bytes, +10.64%). M5 (adding `rune-update`, `rune-i18n` with 36 locales, SSO, and hardening) measured:
  - Linux x86_64 stripped binary: 47,576,312 bytes (45.4 MiB; +518,784 bytes, +1.10% vs M4). Packaged: `piluz-0.0.0-linux-x86_64.tar.zst` 16,789,070 bytes (16.0 MiB), `.tar.gz` 21,403,934 bytes (20.4 MiB). Reference official Zulip Desktop `v5.14.3` (2026-11-25): `Zulip-5.14.3-x86_64.AppImage` 120,529,203 bytes (114.9 MiB), `Zulip-5.14.3-amd64.deb` 103,263,264 bytes (98.5 MiB).
  - macOS arm64 stripped binary: 42,814,432 bytes (40.8 MiB; +555,728 bytes, +1.32% vs M4). Packaged: `Piluz-0.0.0-macos-arm64.dmg` 20,925,217 bytes (20.0 MiB), `.app.tar.zst` 15,271,557 bytes (14.6 MiB), `.app.tar.gz` 19,568,851 bytes (18.7 MiB). Reference official Zulip Desktop `v5.14.3` (2026-11-25): `Zulip-5.14.3-arm64.dmg` 123,486,500 bytes (117.8 MiB), `Zulip-5.14.3-arm64.zip` 118,781,014 bytes (113.3 MiB).
- Workaround for inline math: a line of text with `Inline::MathInline` in it (paragraph, heading, list item, table cell, quote, or spoiler header) is written as one line of Markdown and drawn by `rune_kit::Markdown`. Lines without inline math still use `rich`.
  - The Markdown carries the text, the TeX between `$` signs, strikethroughs, and links (`crates/zui/src/inline_math.rs`). Every ASCII character of the text and of link targets, apart from letters, digits, and single spaces inside a run, is a numeric character reference, so message text is never read as Markdown. TeX has to go in unchanged. `MathLine::new` therefore parses the result with `rune_kit::markdown::parse_cached_with`, the parser and cache the renderer uses, and accepts it only if it is one paragraph with exactly the intended text, math, strikethroughs, and link targets.
  - Bold, italic, inline code, colors, and the backgrounds of mentions and timestamps are laid over the text as spans through `Markdown::on_inline_text`. Custom emoji and inline images are `InlineBoxItem::replace` boxes. Mentions, timestamps, Channel, Topic, and message links, custom emoji, and inline images can thus share a line with typeset math. Links go through `queue_url` as before, including the `foreign` check for other Accounts.
  - Fallback: the whole line is drawn by `rich` with its math as styled TeX when a formula is only spaces, has a control character (a line break included), or has a `$` without a backslash, when a formula ends in a backslash that escapes the closing `$`, when Rune's parser reads part of the TeX as something else (`f[x](y)` is read as a link, and backticks in two formulas pair up as code), or when links and strikethroughs overlap without nesting. An empty formula, or one that RaTeX cannot typeset, does not affect the rest of its line; the second keeps showing its TeX.
  - Rune does not see `\(...\)` at the start of a paragraph, which is why the delimiter is `$` with `math_allow_suffix(true)`. The two `$` signs are drawn at size 0, but they are part of the element's text, so copied text and the accessibility tree have `$E=mc^2$`.
  - `MathClient::rest()` stops all typesetting until `hold()` or a new client. `AppHost::poll_once` calls them as `PiluzViewState::has_math()` changes.
  - Upstream request: make `poll_inline` public, or let `rich` take inline math ranges. Either one removes the Markdown step and the fallback.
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
- Workaround: M5 evaluated `rune-update` (`runtime`, `ed25519`, `tar-zst`, `delta`, `in-app`) behind `zplatform::Updater` using an injected `ReqwestUpdateTransport` (`rustls`, no redirects except to the GitHub release hosts, no `rune-http`). Signed `schema: 1` manifest verification, monotonic `sequence`, and streaming `VerifiedBodyReader` SHA-256 checks work without duplicate TLS roots. Caveats found: `release.notes` is not covered by the Ed25519 target signature (`RuneUpdater` filters it to `manifest_url`'s origin), `allow_loopback_http` is rejected in release builds, and Linux unpacked/AppImage installs need suffixed target keys (`linux-x86_64-zst` / `linux-x86_64-appimage`, tracked in [ADR 0007](adr/0007-auto-updater-rune-update.md)).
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
- Release builds omit Rune's `tooling` feature by default, so Rune ignores `--snap` and `--scene` in release binaries (they work in debug builds). Piluz's release builds print an error for either flag and exit with code 2.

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

## Gap 16: `A11yAuditOptions` skips `a11y_hidden` button text and placeholder contrast

- What we needed: verify WCAG 2.2 AA label-in-name and contrast across every control and text input with `Runtime::a11y_audit_with(&A11yAuditOptions::all())`.
- What is missing: at `f89a243c`, `LabelInNameMismatch` and `LowTextContrast` skip controls whose drawn text carries `a11y_hidden()` (used on button labels so screen readers do not read them twice), and placeholder text contrast is not audited.
- Workaround: `crates/zui/src/theme.rs` unit-tests every palette foreground/background pair directly (`palette_text_meets_wcag_aa`), and `crates/zui/src/a11y_tests.rs` adds custom first-word label-in-name and nested-control checks alongside `A11yAuditOptions::all()`.
- Upstream status: not drafted yet.

## Gap 17: `rune-i18n` and RTL layout caveats

- What we needed: per-view locale isolation across the CLDR locales, pseudo-locale filtering on OS preferred languages, mirrored directional glyphs, and per-span bidi direction in rich text.
- What is missing: `I18n::format_args` reads the global locale rather than an explicit locale argument; `rune_i18n::negotiate` filters `en-XA`/`ar-XB` pseudo-locales only from the supported list (not the preferred list); Rune does not mirror text glyphs automatically under `Direction::Rtl`; rich text spans have no per-span `dir` attribute.
- Workaround: `crates/zui/src/i18n.rs` formats per-view ICU strings through cached `OnceLock<LocaleFormats>` and strips pseudo-locale tags before calling `negotiate` (stopping at BCP 47 singletons like `-x-`). `zui` has had no RTL locale since 0.9.0, so its window is never mirrored; before that it picked chevrons by direction and wrapped inline code, bare URLs, and inline math in Unicode LRI/PDI isolates.
- Upstream status: not drafted yet.

## Gap 18: Desktop URL opening and app-ID metadata

- What we needed: open SSO login URLs and release-notes links from host code without a `Tx`, register `piluz://` and opt-in `zulip://` under Piluz's display name, and keep window identity consistent.
- What is missing: there is no free `rune::open_url` function on desktop (only `Tx::open_url*`); `App::app_id` applies only to the window, while URL-scheme registration reads process-wide `rune::set_app_id`; the `.desktop` file Rune generates on Linux uses the app ID (`app.piluz.client`) as its `Name` instead of `Piluz`.
- Workaround: `crates/app` opens external URLs through an injectable OS opener (`xdg-open`/`open`, stdio redirected to null) and calls `rune::set_app_id("app.piluz.client")` and `rune::url_schemes(["piluz", "zulip"])` before `rune::single_instance`. Packaged Linux builds ship `packaging/linux/app.piluz.client.desktop` with `Name=Piluz`. Note that passing the SSO login URL as an argument to `xdg-open`/`open` exposes `mobile_flow_otp` briefly in that process's argv.
- Upstream status: not drafted yet.

## Gap 19: `rune-jpeg` refuses an empty Huffman table segment

- What we needed: show the thumbnails and uploads a Zulip server returns, including JPEGs with a DHT segment that holds no table: `FF C4 00 02`, a marker and a length that counts only itself. libjpeg-turbo, the decoder in Chrome and Firefox, skips such a segment.
- What is missing: at `f89a243c`, `parse_dht` returns `JpegError::InvalidHuffmanTable` for an empty segment before it reads any table (`crates/rune-jpeg/src/markers.rs:400`), so the whole image fails to decode. One empty segment is enough, in a baseline file or between the scans of a progressive one.
- Workaround: `sanitize_jpeg_empty_dht` in `crates/app/src/host/jpeg.rs` removes these segments, with any fill bytes in front of them, before `AppHost` hands the file to `ImageCache::load_scaled_with_limits`. It walks the markers up to the end of the image, so scan data, restart markers, and what follows the image stay as they are. A file that is not a JPEG, has no empty segment, or is malformed is passed on without a copy. The image cache on disk keeps the original bytes.
- Upstream status: not drafted yet.

## Gap 20: Scroll state belongs to an element path

- What we needed: two behaviours of the message list. "Load older messages" must leave the message being read where it is, and a short Conversation opened from a long feed must start at the top.
- What is missing: at `f89a243c`, a virtual list keeps the first visible row in place when rows are put above it, even at offset 0. When that row is the "Load older" button, the button stays and the message under it moves down by the height of the new page. The list also keeps its offset and the height it grew to under its element path. A view that shows other content under the same key starts from there and glides to its own position: with 40 messages replaced by 3, the first one started 381 pt down and took 39 frames to arrive.
- Workaround: row 0 of the list has `.no_scroll_anchor()`, so the first visible message is held. `message_list` puts the list in a container keyed `list-<n>`, where `n` changes with every other view or Account. The keys inside, `"messages"` and `"message-rows"`, stay the same.
- Upstream status: not drafted yet.

## Gap 21: The update hand-off leaves its variables in the environment without `unsafe`

- What we needed: a Piluz that has just updated itself must start a browser without the variables its update helper set.
- What is missing: the helper sets `RUNE_RELAUNCH_AFTER` and `RUNE_UPDATE_*` for the version it starts, and a supervisor can set `RUNE_READY_DIR`. `rune_core::handoff::enter_main` removes `RUNE_READY_DIR` and the `RUNE_UPDATE_*` ones, but it is an `unsafe fn`, which a crate with `#![forbid(unsafe_code)]` cannot call. `rune::single_instance` uses the safe `enter_if_not_yet`, which leaves them. A browser started by Piluz passes them on to `piluz <link>`, and that process waits for a helper that does not exist and exits with status 0 without delivering the link.
- Source: `crates/rune-core/src/handoff.rs` at `f89a243c`.
- Workaround: `scrub_update_handoff_env` in `crates/app/src/host.rs` removes them from the `xdg-open` or `open` command, the only program that `app` and `zplatform` start themselves. Any new `std::process::Command` in those crates needs the same call. Programs that Rune starts still inherit them.
- Upstream status: not drafted yet.

## Gap 22: An update restarts the app with its first arguments

- What we needed: a link that Piluz was started with must be opened once, and not again after an update.
- What is missing: `rune-update` passes the old process's arguments to the new version and removes only `--window-script`, `--inspect-socket` and `--inspect-background` (`rune_core::handoff::without_relaunch_drops`). `LinuxUpdateConfig` and `ApplyHostConfig` have no field for other arguments to drop.
- Source: `crates/rune-update/src/linux/mod.rs:468`, `crates/rune-update/src/macos/mod.rs:395` and `crates/rune-core/src/handoff.rs` at `f89a243c`.
- Workaround: none. A `piluz://` link from the first start can open its Conversation a second time ([ADR 0007](adr/0007-auto-updater-rune-update.md)).
- Upstream status: not drafted yet.

## Gap 23: The PNG decoder refuses bytes after the image

- What we needed: show a PNG that has something after its `IEND` chunk. One upload on a real server, `44igtc13qn6c1.png`, has 55,250 bytes there. Browsers ignore them.
- What is missing: at `f89a243c`, `rune-codecs` returns `CodecError::TrailingData` ("unexpected trailing bytes after compressed data") when anything follows `IEND` (`crates/rune-codecs/src/png/chunks.rs`), so the whole image fails to decode.
- Workaround: `trim_png_trailing_bytes` in `crates/app/src/host/png.rs` walks the chunks and cuts the file off after a zero-length `IEND`, in place, before `AppHost` hands it to `ImageCache::load_scaled_with_limits`. A file that is not a PNG, ends with `IEND`, or is malformed is passed on as it is. The image cache on disk keeps the original bytes.
- Upstream status: not drafted yet.

## Gap 24: A virtual list holds its first visible row, not its first fully visible one

- What we needed: an image that is decoded while the reader is below it must not move what is being read.
- What works: at `f89a243c`, `virtual_list` holds the top of its first visible row when rows change size. A row that is entirely above the view can grow without moving anything in it.
- What is missing: the first visible row can start above the view. Its top is held all the same, so when an image in it grows, everything under the image moves down. Holding the first fully visible row would prevent that. An image of unknown size goes from a 320x180 placeholder to at most 320 pt high, which is 140 pt.
- What we tried: `.scroll_anchor()` on the viewport does not help. The text under the image starts 2 pt from its place, glides down by 140 pt within half a second, and stays there.
- Source: `crates/rune-runtime/src/runtime/scroll/anchor.rs` and `crates/rune-runtime/src/runtime/commit/apply/growth.rs`, and `Tx::keep_on_screen` in `crates/rune-el/src/el/tx/scroll.rs`, at `f89a243c`.
- Workaround, in two parts:
  - The placeholder gets its final size before the image is decoded. `PiluzViewState::media_dimensions` keeps sizes by URL, taken from the file header as soon as the bytes are read and from the decoded image.
  - When that size, or the decoded image, changes the size of an image in the row across the top edge, `PiluzViewState::take_scroll_anchor` returns the key of the row below. `poll` in `crates/app/src/main.rs` passes it to `Tx::keep_on_screen` and calls `Tx::instant`. The text then moves 0 pt. Without `Tx::instant` the row grows over several frames, and a scroll of 30 pt in that time moves the text by 138 to 168 pt.
- Limits: a wheel event that arrives between the poll and the next frame is lost. `Tx::instant` covers the whole commit, so a message that arrives in the same poll appears without its growth animation. When no other row is in view below the image, nothing is held.
- `crates/zui/src/scroll_tests.rs` covers both parts, and a test in `crates/app/src/main.rs` covers `poll`.
- Upstream status: not drafted yet.

## Gap 25: Bringing a second window forward depends on the platform

- What we needed: follow a notification or a `piluz://` link to an Organization that is open in its own window.
- What works: at `f89a243c`, `SharedWindowSpec`, `Tx::open_shared_window`, `Tx::focus_window`, and `App::turn_scope_with_key` cover several windows on one state, natively and in `App::headless_runtime`.
- What is missing: `rune_notify::bring_to_front` takes no window. It raises the main window on macOS and the frontmost one on Windows, and does nothing on Linux. `Tx::focus_window` picks the window, but on Wayland it goes through `xdg_activation_v1` with the serial of the seat's last input. Without a serial or the protocol, Rune asks for the user's attention instead: in a headless Sway session without input devices, the window was marked urgent and focus stayed where it was.
- Source: `crates/rune-notify/src/lib.rs` and `crates/rune-notify/src/windows.rs`, `Host::focus` and `wayland_activate` in `crates/rune-host/src/window/host/lifecycle/show.rs`, at `f89a243c`.
- Workaround: `AppHost::focuses_secondary_window` makes `main` and the notification click skip `bring_to_front` when an Organization's own window is the target, and `Tx::focus_window` runs alone. Windows can refuse focus to a process in the background, and its taskbar button may flash then.
- Upstream status: not drafted yet.

## Gap 26: Without `layer-effects`, a fading group draws the image atlas

- What we needed: a build without the Rune features Piluz does not use, and views that change without artifacts.
- What happened: from 0.2.0 on, `Cargo.toml` turned off the default features of `rune` and did not list `layer-effects`. Every switch of Organization, view or dialog then drew the emoji atlas over the window for about 0.3 s, at full opacity, with the old and the new view on top of each other.
- What is missing: at `f89a243c`, the runtime wraps each group of paints that has an opacity below 1 in `Kind::Layer` and `Kind::LayerEnd` instances (`open_isolating_layer_cold` in `crates/rune-runtime-paint/src/runtime/paint/build/layers/cold.rs`), whether or not the build can blend them. Without `layer-effects` there is no offscreen compositor, and `draw_layer_range` in `crates/rune-render-core/src/layers_core/fx_hooks/defaults.rs` passes the range to `draw_plain`. The marker is drawn as a quad, and the `kind == 8` branch of `fs` in `crates/rune-render-core/src/shaders/shader.wgsl` reads the texture bound at `images`. That is a page of the image atlas, copied 1:1 from the corner of the group. The opacity of the group is lost too. Nothing warns about it.
- Why it showed everywhere: Rune fades every element in and out by default (`Transition::opacity()`) in a commit that input caused.
- Workaround, in two parts:
  - `Cargo.toml` lists `layer-effects`. Opacity is one reason for such a group. A rounded clip that cuts through text, a soft scroll fade and a blend mode open one too, so a later change to a view could bring the atlas back without it.
  - The root of `view` in `crates/zui/src/view.rs` has `.instant_changes()`, so what the window gains or loses lands at once. With `layer-effects` alone, the old and the new view showed through each other during a switch.
- `crates/zui/src/view_switch_tests.rs` covers both. Its pixel test needs a GPU adapter, which can be a software one, and is skipped without one.
- On Windows without a GPU, the first frames draw such a group wrong even with `layer-effects`. Rune draws them with one large shader, and with a small one per kind of paint once a thread has built those (`start_pinned` in `crates/rune-render-core/src/variant/pinned.rs`). WARP, the software adapter of D3D12, miscompiles the `kind == 8` branch of the large one, `uber.fs.dxbc`. On the CI runner a faded group on black read `[128, 128, 128, 255]` where nothing is drawn. The small one, `uber.fs-k8.dxbc`, is right.
  - Reported as [#10715](https://github.com/anomalyco/rune/issues/10715) and fixed by [#10784](https://github.com/anomalyco/rune/pull/10784) (`27b38252`, 2026-12-20), which is newer than the pinned commit.
  - A Piluz window does not get there by default: Rune keeps a window on its CPU painter when WARP is the only adapter, and no view opens such a group while it changes. `RUNE_CPU_FIRST=off` puts a window on WARP.
  - The pixel test checks both shaders, and only the small ones on WARP. Take that exception out after a pin bump past `27b38252`.
- Upstream status: fixed by [#10431](https://github.com/anomalyco/rune/pull/10431) (`d48b4569`, 2026-12-20), which draws the contents of such a group with its opacity and clip when `layer-effects` is off. The pinned commit is older. After a pin bump past it, the feature only decides whether overlapping paints in a fading group blend as one.

## Gap 27: A Wayland window that is not shown never polls

- What happened: up to 0.12.0, Piluz stopped while its window was on a hidden workspace. Network events, notifications, queued messages and Drafts from AI agents waited until the window was shown again.
- What is missing: at `f89a243c`, the `Waker` that `setup` gets asks for a redraw, and `AppSpec::poll` runs with the next frame. On Wayland a redraw waits for `wl_callback.done` (`FrameCallbackState::can_redraw` in `crates/rune-window/src/unix/wayland/window/state.rs`), and a compositor does not send it to a window that it does not show.
- Workaround: the network runtime gets `waker_that_polls_without_a_frame` (`crates/app/src/main.rs`) in place of Rune's waker. It runs `poll` through `AppHandle::update_if`, which Rune handles with the wake event itself. Wakes that arrive before that poll share it.
- Two tests in `crates/app/src/main.rs` cover the waker without a window. CI has no Wayland compositor. To check the real thing, run Piluz in `sway` with `WLR_BACKENDS=headless`, go to another workspace with `swaymsg workspace 2`, and save a Draft with `piluz --mcp`: its file has to leave `incoming-drafts` within a few seconds.

## Gap 28: A formula that misses Rune's 250 ms deadline is never typeset

- What we needed: every valid formula typeset, also when the machine is busy.
- What happened: `host::tests::inline_math_that_comes_back_after_a_rest_is_typeset` failed now and then under load. The formula stayed as its TeX until the test's own 30 s deadline, which looked like a hang.
- What is missing, at `f4a5ac0`:
  - `WALL_DEADLINE` (`crates/rune-kit-core/src/math/sandbox.rs`, line 36) gives each formula 250 ms of wall-clock time. Time the `rune-math` thread waits for a CPU counts, and so does what only the first formula needs: the wasm instance and the KaTeX fonts.
  - A missed deadline gives `None`, as invalid TeX does. `finish_job` (`crates/rune-kit-core/src/math/mod.rs`, line 433) caches both as `CacheEntry::Failed`, which native code never tries again.
  - `take_bitmaps` (`crates/rune-kit-core/src/math/cache.rs`, line 363), which `Client::rest()` calls, drops only `Ready` entries. A failed formula is still failed after `rest()` and `hold()`.
- Effect: a formula first drawn while the CPU is starved stays as TeX until the entry is evicted, Piluz restarts, or a new text size, text color or scale changes the cache key. This follows from the code and was not reproduced in a release build. Display math uses the same code.
- Evidence, from copies of the test binary started together on Linux:
  - 16 copies on 2 CPUs: all 16 failed. With an `LD_PRELOAD` shim that ran the monotonic clock of the `rune-math` thread, and no other, at 1/100 speed, all 16 passed. With the shim at normal speed, 11 of 16 failed.
  - 6 copies on 6 CPUs passed, and all 6 failed with that clock 50 times as fast.
  - `had_math`, `rest()` and `hold()` in Piluz are not the cause: a formula failed the same way in a client that never rested. Once the CPUs were free, that formula still failed after `rest()` and `hold()`, and a different one was typeset.
- Workaround: none in the app, because `MathClient` neither reports the failure nor clears it. `.config/nextest.toml` runs the tests that typeset math alone, so other tests do not starve them. That does not cover `cargo test`, which `scripts/ci-local.sh` and the `zui` shard in CI use.
- Upstream request: report a missed deadline separately from invalid TeX and retry it up to a cap, as `MAX_RELOAD_RETRIES` does for reloads. Measuring the thread's CPU time would also do, since the fuel limit already bounds the work in wasm.
- Upstream status: not drafted yet.
