# Changelog

Changes to Piluz are listed here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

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
