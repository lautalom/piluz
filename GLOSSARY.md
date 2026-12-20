# Zune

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

**Conversation**:
A single thread of messages: either a Channel and Topic pair, or a Direct Message recipient set (one-to-one or group).
_Avoid_: Thread, chat, room
