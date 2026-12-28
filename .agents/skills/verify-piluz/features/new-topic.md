# Start a new Topic

A user starts a Topic in a Channel by naming it and sending its first message. Once the message is sent, Piluz opens the new Topic: the heading names it, the message is in it, the sidebar lists it under the Channel, and the composer is a normal reply composer again.

## Sub-features

- `topic-compose` (check `new-topic`) opens the new-Topic composer with a `Topic name` field.
- `topic-first-send` (check `new-topic`) sends the first message to the named Topic.
- `topic-opens` (check `new-topic`) opens the Topic after the send and lists it in the sidebar.
- `topic-look` (judge) Criterion: in `check-new-topic-after.png` the new Topic is selected under an expanded `#general`, and the composer has no `Topic name` field.

## How to get to it (user POV)

- Open a Channel's menu in the sidebar (`Channel actions, #general`) and choose `New topic`.

## Driving it with piluzctl

Preconditions:

- Signed in.
- `<topic>` is a Topic name `#general` does not have, such as `verify topic 1052`.

- **Open the menu.** Run `piluzctl tap --role button --label "Channel actions, #general"`, then `piluzctl wait --role menuitem --label "New topic, #general"`.
- **Choose New topic.** Run `piluzctl tap --role menuitem --label "New topic, #general"`, then `piluzctl wait --role textbox --label "Topic name"`. The field has focus.
- **Name it and write.** Run `piluzctl fill --role textbox --label "Topic name" "<topic>"` and `piluzctl fill --role textbox --label "Message" "first message of <topic>"`, then `piluzctl snap topic-first-send-before`.
- **Send.** Run `piluzctl tap --role button --label "Send"`.
- **Topic opened.** Run `piluzctl wait --key heading --within conversation-header --label "<topic>"`. The heading's label is `#general › <topic>`.
- **Message in it.** Run `piluzctl wait --within messages --text "first message of <topic>"`.
- **Sidebar lists it.** Run `piluzctl wait --within sidebar-lists --role button --label "<topic>"`. It is the first Topic under `#general`.
- **Reply composer.** Run `piluzctl find --role textbox --label "Topic name"`. `matched` is `false`.
- **Server view.** Run `piluzctl server-messages topic-first-send`. The last entry has `"topic": "<topic>"`.
- **Proof.** Run `piluzctl snap topic-opens-after` and `piluzctl tree topic-opens-after`.

## Gotchas

- The heading's name is its accessible label, not its text. `--text` never matches it; use `--label`.
- zmock answers a send at once. The case where the message event arrives before the send result, and text typed while the send is in flight, are covered by `cargo test --locked -p zmodel --test recovery new_topic`, not by this recipe.
- The new Topic stays in zmock until `piluzctl down`. A second run with the same name sends to an existing Topic and does not prove `topic-opens`.
