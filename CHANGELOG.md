# Changelog

Changes to Piluz are listed here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Changed

- The Combined Feed shows one row for each Conversation, with its latest message, supports loading older pages with "Load older messages", and never marks messages read until you open their Conversation.

## [0.20.1] - 2027-01-02

### Changed

- In Settings → Appearance, "Choose image" and "Remove image" sit beside the window background styles when the dialog is wide enough, and wrap below them when it is not.

## [0.20.0] - 2027-01-01

### Added

- Three more Channel indicator styles in Settings → Appearance: text only, a color square, and a tinted card. A card has the Channel's color behind its header and a softer tint behind its Topics, and its text keeps WCAG 2.2 AA contrast in every theme and over `Subtle` and `Balanced` window backgrounds.
- A marker for each Channel in "Customize channel": dot, square, diamond, hash, or none, in place of what the indicator style draws. A Channel has a marker shape or an emoji. Shapes are saved per Account and Channel in `settings.json` as `channel_markers`.
- Profile picture preview in the sidebar footer user card (34 pt avatar with corner presence badge) and the OwnStatus dialog header (48 pt avatar preview with display name, availability, and an expandable inline avatar customizer).
- Ten built-in multi-color SVG character avatars (Robot, Cat, Owl, Fox, Ghost, Astronaut, Penguin, Bear, Octopus, and Sprout) with eight curated WCAG-safe background colors and Circle or Rounded square frames, customizable per Account from both Settings → Account and the OwnStatus dialog (saved locally in `settings.json` as `default_avatars`, working offline and when server avatar changes are disabled).

### Changed

- The sidebar shows Channels as text only by default, without the color dot. The dot is still available as "Color dot" in Settings → Appearance. If you had kept the dot as the default, choose it again there.
- "Customize channel" scrolls when the window is too short for it.
- Colored Channel names keep more of their color over the built-in backgrounds of dark themes.

## [0.19.0] - 2027-01-01

### Added

- Choose whether others see you as online or invisible in an Organization, and set, edit, or clear your status with a text and an emoji. Both are in Settings under Account and in a dialog opened from the new last row of the sidebar, which shows your current status. Changes made in other Zulip clients show up at once.
- The Settings dialog can be resized by dragging its edges or its bottom-right corner, within the window and down to 480 × 320. Double-click a handle to go back to the default size. The size is kept until Piluz quits.
- Configurable sidebar section heading font size (`11`–`20` pt, default `13` pt) in Settings → Appearance, saved in `settings.json` as `sidebar_section_font_size`.
- Per-channel color picker in the sidebar Channel menu ("Customize channel"), synced with Zulip via `POST /api/v1/users/me/subscriptions/properties` with optimistic updates and rollback on failure.
- Optional local representative emoji per Channel in the Channel customization popover (persisted per Account and Channel in `settings.json` with a Clear option).
- Channel indicator style setting under Settings → Appearance to choose between the colored dot and colored Channel names (with automatic WCAG 2.2 AA contrast adjustment across themes and window backgrounds).
- Default download directory setting in Settings → Messages (`download_dir` in `settings.json`, falling back to the OS Downloads folder via `user-dirs.dirs` / platform paths) and an upload save flow from the image viewer.

### Changed

- Improved sidebar section heading typography ("Channels", "People") with 13 pt bold text, `text_muted` contrast, and a top hairline separator.
- The first browser sign-in now reads as two steps. Step 1, marked required, asks to allow `zulip://` links, and Step 2 shows that the sign-in methods stay locked until then. Once the links are allowed, focus moves to the first method.
- An info button next to Step 1 explains what allowing `zulip://` links does and where to undo it.
- Enlarged the profile picture preview in Settings -> Account to 72 pt with scaled initials typography and a cleaner side-by-side layout for the display name and picture actions.
- Tightened Settings dialog padding, tab sidebar width, section spacing, and Appearance control rows (wider theme preset cards, inline font-size presets, and compact background strength row) across wide and narrow windows.

## [0.18.2] - 2027-01-01

### Changed

- Updated the pinned Rune revision from `f89a243` to `f4a5ac0210ff6053784247cb00e2e0fb8a9e2c93` (includes upstream scroll rounding phase fix for hover text wiggle) and updated 31 semver-compatible Cargo dependencies.

## [0.18.1] - 2027-01-01

### Fixed

- Kept the update download/preparation pill at a fixed minimum width (`240px`) so percentage updates no longer shift adjacent status bar buttons across supported locales.
- Made message row hover fill and action-row visibility transitions instant to avoid the brief 1 px vertical text shift caused by Rune's scroll rounding phase switching during hover fades.

## [0.18.0] - 2027-01-01

### Added

- MCP status indicator in the bottom status bar showing connected `piluz --mcp` AI agents (from `initialize` `clientInfo` or stateless `2026-07-28` `_meta`), with hover and keyboard-focus details (name, version, connected time, last tool used) and a setup view (`Cmd/Ctrl+Shift+M` or click) with copyable commands using the running binary's path for Claude Code, Codex, opencode, Antigravity, and other stdio MCP clients.
- Owner-only per-process MCP presence records under `<data_dir>/mcp-clients/` guarded by `File::try_lock()` so crashed sessions are detected and cleaned up automatically.

### Changed

- The bottom status bar now remains shown once signed in with a quiet MCP indicator so setup help stays reachable when no agent is connected; connection and update notices still appear only on exception.

## [0.17.0] - 2027-01-01

### Added

- Draggable vertical divider between Topic names and previews in the compact Topic list to resize the name column (double-click restores the default; saved in `settings.json` as `compact_topic_name_width`).
- Compact view in the Combined Feed: the "Compact" toggle now appears in the Combined Feed header and shares the one-line row layout, resizable name column, and setting with Channel Topic lists. Clicking a compact row opens the message's Conversation.

### Changed

- Resize handles on the sidebar, Inbox Direct Message list, Suggested Direct Messages divider, and compact Topic column show a one-way arrow cursor when at their limit and a two-way arrow cursor between limits.
- Built-in color themes (Paper, Grove, Ocean, Ember, and Iris) now have stronger surface, accent, syntax, and avatar separation from Default and from one another in both light and dark modes, plus theme-colored unread badges, a left active-row indicator, a framed composer border, and a 2-point top atmosphere gradient rim while preserving WCAG 2.2 AA contrast.
- Procedural window backgrounds (Dots, Grid, and Mesh) now render distinct theme-specific artwork for each preset, including risograph sun washes, canopy aurora ribbons, underwater caustics, eclipse plumes, and astral spirals.
- Settings → Appearance now previews each theme as a miniature window card over its own Mesh backdrop, and shows live thumbnails next to each background style.

### Fixed

- Display math blocks now use the active theme's code surface, border, and text colors instead of a hardcoded neutral palette.

## [0.16.0] - 2026-12-31

### Added

- Clicking an uploaded image opens it over the window instead of in the browser. Escape closes it, and a button opens the upload in the browser.
- Compact view for a Channel's Topic list: one line per Topic with its name, the sender and start of its first message, when it started, and the unread count. Spoiler text stays hidden. Switch it with "Compact" in the Channel's header or under Settings → Appearance.
- A "Hide spoiler" button at the end of a long open spoiler, and "Hide muted channels" at the end of a long unfolded muted section.

### Changed

- A refused message delete now says why: the message is already gone, the time limit may have passed, or you lack permission.
- "Show fewer" no longer sits only at the far end of an expanded list. In the sidebar's Topics and people it stays where "Show all" or "Show more" was pressed, with a second one at the end of a long list, and in the Inbox it is pinned under the list.

### Fixed

- A link to a Channel, Topic, Direct Message or message of the open Organization now opens in Piluz instead of the browser. A message link loads the messages that lead up to it, and follows a Topic that was renamed or resolved.
- "Delete latest message" is no longer offered on a Direct Message whose preview is older than its latest message, which could ask to delete the other person's message.
- A refused delete in an archived Channel says that the Channel is archived, and one of somebody else's message says you lack permission. A delete that fails for any other reason now says that the delete failed.

## [0.15.0] - 2026-12-31

### Added

- Right-click context menu on Direct Message rows in the Inbox with Pin/Unpin, Mark as read/unread, Mute/Unmute, Archive/Unarchive, and Delete latest message (with confirmation, for the user's own latest message). Pin, archive, and mute are saved locally per Account in `sync_state` without a schema bump; archived DMs appear under an Archived filter in the Inbox header and muted DMs suppress notifications.
- Draggable horizontal divider on the Suggested heading in the Inbox to show more or fewer recent Direct Messages above it.
- Message scheduling from the composer via `POST /scheduled_messages` with preset delivery times and a confirmation banner.

## [0.14.0] - 2026-12-31

### Added

- Light, dark, and system-matched appearance modes under Settings → Appearance, along with six built-in color themes (Default, Paper, Grove, Ocean, Ember, and Iris) that each ship light and dark palettes.
- Built-in window backgrounds (Dots, Grid, Mesh) and custom local background images (PNG, JPEG, GIF, WebP) with adjustable visibility (Subtle, Balanced, Vivid) and tinted frosted panes to preserve text contrast.

## [0.13.1] - 2026-12-31

### Added

- Clicking anywhere on a Topic row in Channel view opens that Topic, not only pressing its title.
- Keyboard shortcuts `l` / `Right` / `Enter` open the selected Topic or Conversation from Channel and feed views, and `h` / `Left` go back from a Topic to its Channel. Returning to the Channel keeps that Topic selected so pressing `l` again re-opens it.

## [0.13.0] - 2026-12-31

### Added

- Pressing a Channel's name in the sidebar shows all of its Topics in the main pane, the most recently active one first, each with the message that started it. A long first message is cut. From there you can open a Topic, start a new one, or mark the Channel read. Scrolling through the list marks nothing as read.
- The Channel's name above an open Topic goes back to that list, at the Topic you came from.

### Changed

- Only the arrow beside a Channel's name now folds and unfolds its Topics in the sidebar. Before, pressing the name did.

## [0.12.2] - 2026-12-31

### Fixed

- Changing the font size now updates open secondary Organization windows as well as the main window.

### Changed

- Reorganized the internals across preferences, window intents, overlays, media caching, sidebar persistence, per-Account RPCs, Account lifecycle, browser sign-in, and update scheduling. On-disk files and behavior stay compatible with 0.12.1.

## [0.12.1] - 2026-12-29

### Fixed

- On Wayland, Piluz stopped while its window was on a workspace you were not looking at. New messages, notifications, queued messages and Drafts from AI agents waited until you went back to it.

## [0.12.0] - 2026-12-29

### Added

- AI agents can send messages over the Model Context Protocol, with the new tool `send_message`. Your agent asks you before it uses a tool, or not, depending on what you allowed there; Piluz does not ask again. Saving a Draft is still a tool of its own.

## [0.11.0] - 2026-12-29

### Added

- The sidebar has "Drafts" with a count while messages you have not sent wait in other Conversations. It lists them with their first words, also those an AI agent left in a Topic that does not exist yet, and pressing one opens it.

## [0.10.0] - 2026-12-29

### Added

- AI agents such as Claude Code and Codex can save Drafts in Piluz over the Model Context Protocol, with `piluz --mcp`. You review a Draft and send it yourself. An agent sees the names of your Conversations, never their messages, and cannot send. The README says how to set it up.

## [0.9.1] - 2026-12-29

### Removed

- The unused code that mirrored the window for right-to-left languages. Nothing changes on screen, and messages in Arabic or Hebrew still read right to left.

## [0.9.0] - 2026-12-29

### Added

- Hovering a reaction shows who reacted, with "You" first. More than 20 names end in a count of the rest.
- Cmd+, on macOS and Ctrl+, elsewhere opens Settings, also from a text field or a dialog. The tooltip of the Settings button and the shortcuts list show it.
- Cmd+K or Ctrl+K opens "Go to a Conversation", which finds a Topic or a person by name.
- `n` opens the next unread Conversation, leaving out muted ones.
- `s`, `e`, `+` and `>` star, edit, react to and quote the message selected with `j` and `k`.
- The up arrow in an empty message field edits your last message.
- Cmd or Ctrl with `=`, `-` and `0` makes the font larger, smaller, and its default size again.
- Pointing at a message's time shows its full date.
- Pressing a sender's name opens a Direct Message with them.
- A "New messages" line marks the first message that was unread when you opened the Conversation, or that came while Piluz was offline.

### Changed

- `j` and `k` keep the selected message in view, and start from the messages on screen instead of the oldest one loaded.

### Removed

- Piluz is now translated into English, Spanish, Italian and Portuguese only. The other 17 translations are gone: those languages show English text and keep their own date and number formats, except Arabic and Hebrew, which use English for everything. If you had picked one of them in Settings, Piluz follows the system's language.

## [0.8.0] - 2026-12-29

### Added

- Each message has a "More actions" button with a menu: five quick reactions, "Forward message", "Mark unread from here", "Remind me", "Follow topic", "Copy link to message", "Copy text", and "Star message". Forwarding puts a quote with a link in the Draft of the Conversation you pick and sends nothing by itself. Reminders need Zulip 11 or later.

### Changed

- Messages you mark as unread stay unread while you scroll past them, until you open another view or mark the Conversation as read.

## [0.7.0] - 2026-12-28

### Added

- Each Channel header has a magnifying glass button (shown on hover, focus, touch, or while active) that opens an inline "Filter topics" field directly under that Channel without hiding other Channels. "Filter topics" in a Channel's menu opens the same field.

### Changed

- The global "Filter channels and topics" field is hidden behind a magnifying glass button beside the collapse-all button in the Channels heading so it no longer takes vertical space when unused.
- CI and release workflows run release builds in parallel with `ci-passed`, use thin LTO with `mold`/`lld-link`, fix `rust-cache` keys, skip the `ui` shard when `zui` is unaffected, and split slow accessibility tests.

## [0.6.0] - 2026-12-28

### Added

- Settings: an Appearance section to adjust font size (80% to 150% in 5% steps, with 85%, Default, 115%, and 130% presets) and choose a system font for the interface. Both apply live and are saved in `settings.json`.

### Changed

- The Inbox lists the 6 newest Direct Messages at first (alongside unread and open ones) with "Show more" and "Show fewer" controls, and names the people section below Direct Messages "Suggested".
- Browser sign-in shows "Allow zulip:// links" as the first step, in a highlighted box with a wide accented button. The sign-in buttons under it are dimmed until you allow the links. It looked like the other buttons before, and they looked ready to use.

## [0.5.0] - 2026-12-28

### Added

- Settings: choose what Enter does while you edit a message. It saves, as before, or it adds a line, as in the message field, and then Ctrl+Enter (Cmd+Enter on macOS) saves.

### Changed

- Settings has a sidebar with Account, Messages, Notifications, Language, and About Piluz, and shows one of them at a time. In a narrow window they are above the settings.
- A profile picture can be as large as the Organization's server allows. The limit was always 5 MiB before, whatever the server said.

### Fixed

- A file attached to the first message of a new Topic, when its upload ends after that message was sent, has its link put in the composer of the Topic. It went to the "New topic" composer of the Channel before, which was no longer on screen.
- On servers older than Zulip 14.0, Piluz checks again when it could not find out whether a message arrived, and says "May have been sent" only after six failed checks in a row. One failed check was enough before, and Retry could then post a message a second time that the server already had.
- A Conversation with a message that waits for the connection, for an answer or for you has a mark in the sidebar and in the Inbox. The first message of a new Topic or of a new Direct Message written offline could not be found again after opening another Conversation, because its Conversation was listed only once the message was sent.
- Switching Organizations, Channels, Topics, Direct Messages or views, and opening or closing Settings and other dialogs, no longer flashes a strip of emoji over the window. The old view no longer shows through the new one either: every switch lands at once instead of fading.
- Custom emoji and profile pictures that were shown before are there as soon as their view opens again. Before, the first frame showed the name of each emoji, such as `:party:`.

## [0.4.0] - 2026-12-28

### Added

- `q` closes the keyboard shortcuts help, as Escape and `?` do, and the help lists it.
- Messages can be written offline. A submitted message shows in the Conversation at once, is sent as soon as the connection is back, in the order written, and survives a crash or a restart. Cancel puts the text of a waiting message back in the composer.
- A message that the server refuses, or that gets no answer, stays in the Conversation with the reason and with Retry and Cancel. Piluz sends a message again by itself only when that cannot post it twice: Zulip 14.0 and newer recognise the repeated request, and on older servers Piluz looks for the message first.
- The search in the Inbox and in "New direct message" finds names with one or two typos (`gacria` finds "García") and with their words in another order. Names that contain the search still come first. Searches of 1 or 2 characters and words with a digit have to match exactly.
- Open an Organization in its own window with the button beside its name in the Organization switcher. The windows stay live next to each other. Pressing the button again, or following a notification or a `piluz://` link to that Organization, brings its window forward. Closing it keeps the Organization connected, and closing the main window quits Piluz.
- "Show more" in the Inbox.
- Drag the edge of the sidebar or of the Inbox's list to resize it. A guide line follows the pointer, the pane takes its new width on release, Escape cancels, and a double click goes back to the default. The widths are saved in `settings.json`.
- Settings shows your profile picture, with buttons to change and remove it. It takes PNG, JPEG, GIF, and WebP files of up to 5 MiB. The file is uploaded without its name.
- A button next to the "Channels" heading collapses all Channels and folds the muted ones. When all are collapsed, it expands them.
- The filter in the sidebar finds Topics of one Channel: `#engineering > deploy`, `engineering / deploy`, or `engineering deploy`. "Filter topics" in a Channel's menu fills in the Channel's name.
- One click on "Install update" downloads the release, shows the percent, and restarts Piluz into it. The download can be cancelled. The restart waits while a message edit, a send, an upload or a sign-in is under way.
- Piluz opens the Account, the view and the message you were at when it last quit. A `piluz://` link opens what it names instead.
- Settings: check for updates automatically or only when asked, every 1, 3 or 7 days, and "Check for updates".
- "All organizations" asks the server of every connected Organization, so it also finds messages that Piluz has not saved. Saved messages show at once and the servers' results join them. If an Organization is offline or its server fails, a badge names it and its saved messages stay.
- Search filters work on saved messages: `channel:`, `topic:`, `sender:`, `dm:`, `is:`, `has:`, and each with a `-` in front, with or without words. This applies to offline searches and to "All organizations". Filters with an email address still need the server.
- Inline math in messages is typeset, in paragraphs, headings, lists, tables, quotes, and spoiler headers. A line whose TeX cannot be passed to Rune safely still shows the TeX.
- On Linux, reply to a message from its notification, on desktops whose notifications can hold a text box (KDE Plasma can). The reply goes to the Topic or Direct Message of the notification, and the open Conversation and its draft stay as they are. If it cannot be sent, a notification says so. The Flatpak build has no reply box.

### Changed

- Enter adds a line in the message field, and Ctrl+Enter (Cmd+Enter on macOS) sends. Before, Enter sent the message. On macOS, Ctrl+Enter does not send. Enter still accepts a suggestion when autocomplete is open, and still saves in the edit box.
- Sending the first message of a new Topic opens that Topic with the message in it, expands its Channel in the sidebar, and leaves the composer ready for a reply. Before, the previous Conversation stayed open. If the send fails, the message stays in the new Topic with Retry and Cancel.
- The composer is empty and ready for the next message as soon as one is submitted. Before, Send was disabled until the server had answered.
- Queued messages are saved in a new file per Account, `<account>.outbox.sqlite3`. The format of the existing files is unchanged, so 0.3.1 still opens them after a rollback.
- A new Topic whose name differs from an existing one in case only goes to the existing Topic, under its name.
- The filter in the sidebar searches all loaded Topics of a Channel instead of the 50 newest. It also finds names with one or two typos, after the other matches, and with their words in another order.
- The Inbox lists the 40 newest Direct Messages at first, and the older ones that are open or have unread messages. A search and the "Unread" filter still go through all of them.
- A start reads message previews from the cache only for the rows the Inbox lists, and the first search in the Inbox reads the rest. The cache format is unchanged.
- Text in the sidebar and the Inbox's list that does not fit ends in an ellipsis instead of wrapping. The question about removing an Organization still wraps.
- Piluz looks for a release once a day by default. 0.3.1 looked at every start.
- The status bar offers an update only once you are signed in. Settings shows it in any case.

### Fixed

- Typeset math again after leaving a view with math and coming back to one. Every formula stayed as TeX from then on, until a restart.
- Piluz notices when the server was upgraded and registers again to pick up the change. Before, it kept the old server's capabilities until the next start.
- Links with a backslash in the query or fragment, such as regex101 links, open again on macOS and Linux.
- Clearing a Topic's Visibility Policy no longer comes undone in the local cache when the Topic name differs in case.
- Direct Message previews that could not be read from the cache are tried again instead of staying empty.
- One invalid value for a pane width or the language in `settings.json` no longer resets every other setting. Only that setting goes back to its default, and the log says which one.
- An image downloaded just before a power loss no longer stays "Image unavailable" after a restart.
- The keyboard shortcuts help fits in short windows and scrolls.
- `q` closes the keyboard shortcuts help with Caps Lock on.
- Settings no longer keeps showing a file picker error after a later change of the profile picture.
- Searching for a person by a Korean, Chinese or Japanese name no longer finds people whose name differs by a character.
- Return in the Direct Message search opens the person whose name matches, not a Direct Message that only mentions the text.

## [0.3.1] - 2026-12-27

### Fixed

- Wake the host after a background `MediaCache::put` finishes so switching back to an Account before a disk write completes still loads the cached image without a full view re-projection.

### Changed

- Faster CI workflows and test suites (`zsync` hardening, `zui` layout and status tests, sharded `cargo-nextest`, thin LTO with fast linkers in CI, `main`-only cache saves, configurable runner variables, and Linux-only PR release builds when packaging is unchanged).

## [0.3.0] - 2026-12-27

### Changed

- Trimmed duplicated boilerplate and dead code across all workspace crates (`-842` net lines) and removed the unused `tokio` dependency from `tools/zfixture`.
- Expanded invariant and regression test coverage across `zmodel`, `zstore`, `zapi`, `zsync`, `zplatform`, `zrender`, `zui`, `app`, and `tests/redaction.rs`.

### Fixed

- Run `MarkFlags` and `MarkFlagsForNarrow` for `"starred"` one at a time in FIFO order in a dedicated star-writes lane so rapid star toggles settle at the last choice without blocking channel operations; `"read"` flag writes remain concurrent.
- Hold back presence pings across planned queue replacements and interrupts when a `Retry-After` window is active.
- Match `user_topics` case-insensitively with Unicode folding in Rust instead of SQLite ASCII-only `lower()`, and sort/deduplicate `dm_conversations` user IDs for coalescing and preview joins.
- Clear `found_oldest` when an older message moves into a resynced conversation, preserve the pre-filter minimum ID in `apply_cached_messages`, ignore no-op `SetTopicVisibility` updates, propagate `UpdateMessageFlags` across every account's `all_org_hits` (including `all: true` unstar), reject partially corrupt `huddles.user_ids_string` entries, filter stale unread-only DM previews by `message_id <= id`, and strip control characters before search operator parsing.
- Reject whitespace and control characters in `is_authorized_media_url`, reject backslashes in external links on both Windows and Unix, redact `zulip://` userinfo and double-encoded (`%2540`) email addresses in logs, require header `[REDACTED]` markers to end at the value or structured field boundary, and redact URLs in `Debug` for `ServerSettings`, `ExternalAuthMethod`, `RealmEmojiDto`, and `CustomEmoji`.
- Clean up `open_foreign_spoilers` in `PiluzViewState::forget_account` and cancel active tasks before re-arming `WakeupTimer`.

## [0.2.0] - 2026-12-27

### Changed

- Lower disk, memory and CPU usage: pruned unused Rune features (keeping `cpu-boot` for cold-cache launch), gated demo scenes behind a `scenes` feature, enabled HTTP/2 and gzip with shared HTTP clients and narrower `/register` payloads, capped Tokio worker threads, scoped the SQLite FTS5 update trigger to `plain_text` changes, lowered SQLite cache and WAL limits, batched channel-topic writes, moved media cache writes off the UI thread, switched rendered messages to `Arc<RenderDoc>` with single-pass HTML parsing, interned `UnreadTracker` keys, decoded per-slot GPU-only media, and skipped no-op poll projections and redundant emoji rebuilds. Linux unpacked size dropped from 46.66 MiB to 37.46 MiB, `.tar.zst` download from 16.38 MiB to 14.58 MiB, connected PSS from 82.12 MiB to 76.88 MiB, and initial launch from 36.8 ms to 26.7 ms.

## [0.1.1] - 2026-12-27

### Added

- An Organization switcher at the top of the sidebar. It lists every signed-in Organization with its unread count and has "Add organization" and "Remove". `Cmd/Ctrl+Shift+O`, or `o` outside a text field, opens it. `Cmd/Ctrl+1` to `9` still switch directly.
- A menu on each channel in the sidebar with "New topic", "Mark read" and "Mute channel". Its button shows when the pointer or keyboard focus is on the channel, and stays visible on touch screens.

### Changed

- The Organization rail is gone. Its buttons are in a single header at the top of the sidebar.
- Message actions are icon buttons that show on hover, on keyboard focus and on the selected message.
- The status bar appears only when the connection is lost or an update is available.
- Headers are one line without message counts. A Direct Message with known presence also shows it under the name.
- Selected messages are marked with a background fill in place of a left bar.
- Buttons, fields, pills and cards have filled backgrounds and fewer borders.
- Task checkboxes are drawn boxes.
- Views without a reply field no longer show a hint in its place.
- The Inbox shows the list and the open Direct Message side by side from 680 pt of width, up from 580 pt.
- Shorter labels in Settings, search, sign-in and the channel browser.

### Removed

- The auto-mark-read switch in conversation headers. It remains in Settings.

### Fixed

- The Linux archive now includes the 128, 256 and 512 px PNG icons under `piluz` as well as `app.piluz.client`, so the launcher entry created by `piluz --install-linux` shows an icon.

## [0.1.0] - 2026-12-26

First public release.

### Added

- Builds for Linux x86_64, macOS on Apple silicon and Windows x86_64.
- Support for Zulip 9.0 and later (feature level 277 and up).
- A SQLite cache per account, so cached messages open without a network connection.
- API keys stored in the Secret Service, Keychain or Credential Manager.
- Sign-in through the browser with the server's single sign-on methods, or with an email address and API key.
- Search across all Organizations over saved messages.
- A Direct Message Inbox and presence.
- A channel browser to join and leave channels.
- An updater on Linux that checks Ed25519 signatures.
- 36 locales, 21 of them translated, including right-to-left Arabic and Hebrew.
- Accessibility audits against WCAG 2.2 AA in the test suite.
