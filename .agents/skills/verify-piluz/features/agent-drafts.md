# Drafts and messages from an AI agent

An AI agent such as Claude Code starts `piluz --mcp`, finds a Conversation and leaves a Draft in it. The text appears in the message field of the running app, below anything the user typed. A Draft is sent only when the user sends it; `send_message` sends at once.

## Sub-features

- `agent-draft-find` (check `agent-draft`) lists the Conversation by name with its `piluz://` link.
- `agent-draft-save` (check `agent-draft`) puts the text below what the user typed, and the server gets nothing.
- `agent-draft-send` (check `agent-draft`) sends the Draft once, with the send chord.
- `agent-draft-list` (check `agent-draft`) finds a Draft for a Topic that does not exist yet under Drafts in the sidebar and opens it.
- `agent-send` (check `agent-send`) sends a message once with `send_message` and leaves the typed text alone.
- `agent-draft-look` (judge) Criterion: in `check-agent-draft.png` the message field shows the typed text, an empty line and the agent's text, and no message row holds that text.

## How to get to it (user POV)

- Add `piluz --mcp` to an MCP client as the README describes, and ask the agent to draft a message.
- Click the notification, or open the Conversation. The Draft is in the message field.

## Driving it with piluzctl

Preconditions:

- Signed in. `<data>` is the data directory that `piluzctl doctor` prints.

- **Find.** Write one JSON-RPC line, `{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"find_conversations","arguments":{"query":"welcome"}}}`, to `PILUZ_DATA_DIR=<data> target/debug/piluz --mcp`. The answer holds the link.
- **Save.** Call `save_draft` the same way with `conversation` and `text`.
- **Read.** Within about 2 s, `piluzctl find --role textbox --label "Message"` shows the text.
- **Server view.** `piluzctl server-messages agent-draft` does not hold the text until it is sent.

## Gotchas

- Without `PILUZ_DATA_DIR`, `--mcp` reads the Accounts of the person at the computer. Always set it.
- Right after the first sign-in the Topics are not in the cache yet. Ask again for a few seconds.
- The unbundled app posts no notification on macOS. `cargo test --locked -p app --lib incoming_draft` covers it.
