# Let AI agents send messages, and leave the permission to the agent

Supersedes the part of [ADR 0011](0011-agent-drafts-over-mcp.md) that says only the user sends.

`piluz --mcp` has a third tool, `send_message`. It takes the same arguments as `save_draft` and sends the message at once under the user's name. Piluz does not ask first and has no setting for it. MCP clients such as Claude Code and Codex already ask before a tool runs, and remember what the user allowed. A second question in Piluz would answer nothing new, so whether an agent may send is between the user and the agent.

The two tools stay separate, so the user can allow one and be asked about the other. `send_message` has the hints `destructiveHint` and `openWorldHint`, which clients can use to decide when to ask.

## The running app sends it

The process that the agent starts still has no network and no API key. It leaves the same file as for a Draft, with the time until which it may be sent. The app puts the message in the outbox ([ADR 0010](0010-persistent-send-queue.md)), so it waits while Piluz is offline, is sent once, and is shown if it fails. The user's own Draft is not touched.

Whoever deletes the file owns the message. The app deletes it before it queues the message. If nobody has taken it after 15 seconds, the tool deletes it and tells the agent that nothing was sent. An old message is therefore not sent when Piluz is opened hours later. If the agent was stopped while it waited, the time in the file has passed by then, and the text becomes a Draft.

## Consequences

- An agent that reads a web page or an issue can be talked into sending something. A user who allows `send_message` without being asked accepts that.
- If the app crashes between deleting the file and saving the outbox entry, the message is lost. The other order could send it twice.
- The agent learns that Piluz took the message, not that the server has it.
- 0.11 ignores the time in the file and makes the text a Draft, so a rollback sends nothing by surprise.
