# Let AI agents save Drafts over MCP, and only the user send them

Superseded in part by [ADR 0012](0012-agents-send-messages.md), which lets agents send too.

`piluz --mcp` is a Model Context Protocol server on stdin and stdout. It has two tools: `find_conversations` lists Conversations by name, and `save_draft` leaves a text in one of them. The text becomes a Draft in the running app. No tool sends a message or reads one.

An agent acts on text it did not write, such as a web page or an issue, and that text can tell it what to do. A message that is sent under the user's name cannot be taken back, so a person looks at each one first. Message text is left out of the answers for the same reason: an agent that can read private messages can be talked into repeating them elsewhere.

## A separate process that never writes the databases

The agent starts its own `piluz --mcp`, before the single-instance lock, while the app may or may not be running. It opens each Account's database read-only, so it never migrates one, and has no access to the network or the keychain.

It hands a Draft over as an owner-only JSON file in `<data_dir>/incoming-drafts/`, renamed into place when it is complete. The app looks there at the start and every two seconds, adds the text to the Draft, saves it, and deletes the file. This works while the app is closed, on all three systems, and without a socket that other programs could connect to. An older Piluz ignores the directory, so a rollback is safe.

The app never overwrites what the user typed: the text goes below it, after an empty line. The same text is not added twice in a row, so a crash between saving and deleting, or an agent that tries again, does no harm. A file that is not valid is renamed to `.rejected`. One for an Account that is not open stays until the Account opens or is removed.

## Protocol versions

The server answers the `initialize` handshake of the revisions from 2024-11-05 to 2025-11-25 and the stateless requests of 2026-07-28. The messages are few and small, so they are written with `serde_json` and add no dependency.

## Consequences

- The provider of the agent may receive the names of Organizations, Channels, Topics and people.
- Agents that only connect to an HTTP address cannot use it.
- `find_conversations` knows what Piluz has cached. A Topic that Piluz has not seen is missing, but `save_draft` accepts any Topic name in a known Channel.
- Any program that runs as the user can leave a Draft. It could change the databases as well, so this opens nothing new.
- Piluz has no list of Drafts. With notifications muted, the user finds a Draft through the link the agent shows or by opening the Conversation.
