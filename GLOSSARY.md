# Piluz

A native desktop client for Zulip organizations.

## Language

**Organization**:
A Zulip deployment identified by its canonical server URL.
_Avoid_: Org, realm, workspace, server

**Account**:
One authenticated user login to an Organization, uniquely identified by the Organization and user identity so one person can hold multiple logins on the same Organization.
_Avoid_: Session, profile, login

**Channel**:
A named group messaging space inside an Organization, organized into topics.
_Avoid_: Stream, room

**Topic**:
A named subject thread inside a Channel; on servers supporting empty topics, messages without a subject belong to the Channel's empty topic.
_Avoid_: Subject, sub-channel

**Direct Message**:
A private message sent to oneself, to one other user, or to a fixed set of users.
_Avoid_: PM, DM group, huddle, private message

**Conversation**:
A single thread of messages: either a Channel and Topic pair, or a Direct Message recipient set (one-to-one or group).
_Avoid_: Thread, chat, room

**Narrow**:
A structured filter expression (such as a Channel, Topic, sender, Direct Message set, or search query) that selects a set of messages.
_Avoid_: Query, filter, search view

**Visibility Policy**:
A user's per-Topic override (none, muted, unmuted, or followed) that controls whether messages in that Topic count toward unread totals and notifications, taking precedence over the Channel's mute state.
_Avoid_: Mute state, topic status

**Submessage**:
An incremental update attached to a parent message that carries interactive widget state (such as poll votes or todo list items) replayed in order.
_Avoid_: Widget HTML, child message

**Draft**:
An unsent message composition bound to a specific Account and Conversation (or to a new Topic in a Channel), preserved locally across crashes and restarts.
_Avoid_: Unsent buffer, outbox item
