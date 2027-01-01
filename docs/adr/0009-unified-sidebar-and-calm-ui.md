# Merge the Organization rail into the sidebar and hide controls until they are needed

The window has two columns: a 252 pt sidebar and the main area. The 64 pt Organization rail is gone. The sidebar's header holds an Organization switcher, the notification mute, Settings and the sidebar toggle. This is Option B, the unified sidebar.

## The design

The switcher button shows the active Organization and a dot when another one has unread messages. It opens a popover with one row per Organization, "Add organization" and "Remove". `Cmd/Ctrl+1` to `9` switch without opening it, and `Cmd/Ctrl+Shift+O` or `o` open it. The chord also works from a text field or a dialog. The first nine rows show their number.

Controls that act on one row are hidden until the pointer or keyboard focus reaches it. A message has its actions on the sender's line, and they also show while the message is selected. A channel has one button that opens a menu with "New topic", "Mark read" and "Mute channel". On a device without hover both are always visible.

The status bar is drawn only for a lost connection or, once signed in, an available update. A connected window has none, and the version is in Settings. ([ADR 0013](0013-mcp-client-presence-and-status-bar.md) later adds a quiet MCP indicator in the status bar once signed in so setup help remains reachable without an active session.)

## Options not taken

1. Option A, a quieter rail: keep the 64 pt column and remove borders and labels around it. Switching Organizations would stay one click. The column would still take 64 pt from a 461 pt or 941 pt window to show one or two logos. Revisit if people with several Organizations say the popover slows them down.
2. Option C, a mode-switched sidebar: show one section at a time (channels, Direct Messages or Organizations) behind tabs. It frees height for each list, but unread counts in the hidden sections would need their own markers and reaching a channel from a Direct Message would take two steps. Revisit if the sidebar's sections no longer fit together.
3. Keep the message actions always visible. They need no hover and are easier to discover, but they repeat six controls on every message. Revisit if users do not find them.
4. Keep the status bar with "Connected" and the unread total. The sidebar already shows unread counts.

## Consequences

- The main area is 64 pt wider with the sidebar open.
- Switching Organizations with the pointer takes two clicks.
- Unread messages in another Organization show as a dot. The count is in the switcher.
- With the sidebar hidden, its toggle is in the Conversation header, the Inbox list header or the thread header, and the switcher opens at the top left of the window.
- The Inbox needs 680 pt to show the list and the thread side by side, so that a message's sender, time and actions fit on one line. This replaces the 580 pt in [ADR 0008](0008-dm-inbox-unread-and-presence.md), whose width estimate for a right sidebar also counted the rail.
- `OrgRailItem` keeps its name, because it is part of the public API of `zui`.
