# Give Direct Messages their own Inbox, rename the old one Unread, and show presence

Direct Messages have a split view, modelled on the message screen of X: a list of Conversations and people on the left, the open Conversation on the right. The view is called Inbox. The list of unread Conversations that had this name is now called Unread. The left sidebar has a People section with everyone's presence in place of its Direct Messages section.

## The design

`ActiveView::Inbox { selected }` is the Direct Message list with the `selected` Conversation open, or a "Start Conversation" pane when nothing is selected. A Direct Message opens there from every place that can open one: the sidebar, the DM picker, a notification, a `piluz://` link, a search result and the saved Conversation of the last run. A Topic still opens in `ActiveView::Conversation`.

The list is 260 pt wide. It sits beside the thread when the main area is at least 580 pt, which is the case in a 941x508 window with the sidebar open. In a narrower window the list and the thread take turns, and the thread's header has a Back button. Each row shows an avatar, a presence dot, the name, the start of the newest message, its age and the unread count. A search over names and previews and an "Unread" filter apply to the list only and are not saved.

Under the recent Conversations the Inbox lists up to 30 other people, and the sidebar up to 50: online first, then idle, then offline. In the sidebar, offline people with a recent Direct Message come before the others. Bots are left out, but the Inbox search finds them. The caps bound what is drawn and fetched in an Organization with thousands of users. "More people" in the sidebar opens the Inbox, whose search finds everyone.

Presence comes from `POST /users/me/presence`, which each supervisor sends every 60 seconds or at the interval the server names. Piluz reports `active` only after input in a focused window. Someone whose client stops reporting goes offline without an event, so `app` looks once a minute while an Account is connected, and redraws only if a status on screen changed.

Avatars and Organization logos on the Organization's own server are fetched with the Account's credentials. Those on another host are fetched without credentials, and only if the server named the URL as a user's avatar or as its logo. An avatar loads when an Inbox row shows it, and initials stand in for a missing one. The logo URL is saved in `accounts.json` and the image in the Account's image cache, so the rail shows logos offline.

## Options not taken

1. Turn the left sidebar into the Direct Message list while the Inbox is open. This leaves the thread 260 pt wider. It also takes Channels off the screen whenever a Direct Message is open, so going back to a Topic needs two steps, and the sidebar changes its meaning with the view. Revisit if people with small windows close the sidebar to read Direct Messages.
2. Add avatars and previews to the sidebar's Direct Messages section and build no split view. This was the smallest change. Two-line rows in a 252 pt column that also holds Channels and Topics would push most Channels below the fold, and search, filter and an empty state would have no room. Revisit if the Inbox turns out to be used mainly as a launcher.
3. Show people in the sidebar only. The Inbox would then hold nothing but existing Conversations, and a new user's Inbox would be empty with the People section beside it. In a narrow window, where the sidebar covers the main area, people and Conversations would never be on screen together. Revisit if the two lists confuse people.
4. Show people in the Inbox only. This saves the sidebar's rows for Channels, but who is online would then be hidden while reading a Topic, which is when one decides to write to someone directly. Revisit together with option 3.
5. Add a right sidebar for people, as Zulip Web has. It would show presence beside any view. With the rail (64 pt) and the left sidebar (252 pt), a third column of about 220 pt leaves 405 pt for messages in a 941 pt window, so it would be closed by default at the sizes Piluz is made for. Revisit for windows above 1,400 pt, or when Piluz shows the members of a Channel.
6. Ship v0.1.0 from `b38baa2` and do this in v0.2.0. The release would have come sooner and with less untested code. Its users would have learned an Inbox and an `i` shortcut that mean something else one version later. Revisit if a release blocker turns up in this work, which `b38baa2` does not contain.
7. Raise `SCHEMA_VERSION` to 5 for `avatar_url` and `dm_preview` columns. Avatars would then load offline, and no query would be needed for previews. The version stays 4: the preview is the newest cached message of its Conversation, which the `messages_by_conversation` index finds, and a second copy would have to follow every edit, move and deletion. The price is that offline rows show initials, because avatar URLs arrive with `/register`. Revisit when another change needs a migration anyway.
8. Send `client_gravatar: false`, so that the server returns a Gravatar URL for users without an uploaded avatar. More rows would have a picture. Each request would tell Gravatar the user's IP address and a hash of a colleague's email address, and in most cases bring back a generated pattern that says less than initials. Revisit as a setting that is off by default.

## Consequences

- `i` opens the Inbox and `u` opens Unread. In the Inbox, `/` moves to its own search field.
- Saved Conversations from before this change open as they did. A Direct Message among them now opens in the Inbox.
- The Inbox needs one more request after each registration, for the newest 100 Direct Messages. When it fails, the list has no previews for Conversations that are not cached, and the request is sent again after the next connection.
