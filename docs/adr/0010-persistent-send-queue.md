# Queue messages on disk and show them before the server has them

Supersedes [ADR 0003](0003-online-only-sends-for-m3.md).

A submitted message leaves its Draft at once, online or not, and becomes an entry in the Account's outbox. The Conversation shows the entry after its newest messages until the server's copy replaces it. One message per Account is sent at a time, in the order of submission. A message the server refused, or one that needs a decision from the user, does not hold up those after it.

Until the server has the message, its Conversation is listed in the sidebar or the Inbox, also when the server does not know it yet. The row has a "not sent" mark unless the message is just being sent. A collapsed Channel and the folded muted Channels show the mark of the Topics they hide.

## When a request gets no answer

`queue_id` and `local_id` only tag the message's event, so they cannot make a repeated request safe. What Piluz does with a request that may have arrived depends on the server:

- From feature level 529 (Zulip 14.0) it sends the request again with the same `Idempotency-Key`, and Zulip answers with the first message. Zulip keeps a key for at least 24 hours. Piluz trusts it for 23.
- Below that, or with an older key, it fetches the user's messages in that Conversation that are newer than the request and compares their Markdown source. A match settles the entry. Without one the entry fails with "May have been sent", and the user picks Retry or Cancel. Piluz never repeats such a request by itself. A fetch that fails says nothing about the message, so Piluz repeats the fetch after 2 s, then 4 s and so on up to a minute. The entry fails only after six failed fetches in a row on one connection.

An event with the entry's `local_id` settles it in every state, also after it failed.

A request counts as not sent only if no connection was made, or if the answer was a 401, a 429, or a redirect. Any other 4xx except 408 is a refusal: the entry fails, and Retry uses a new key, because Zulip may answer an old key with the stored refusal. Everything else, such as a timeout, a broken connection, or a 5xx, counts as possibly sent.

## Storage

The outbox is a file of its own, `accounts/<account_id>.outbox.sqlite3`, created with the first entry. The Account's database stays at schema version 4, so the previous release still opens it after a rollback ([ADR 0007](0007-auto-updater-rune-update.md)). That release ignores the outbox file. Messages queued before a rollback wait there until a newer version runs again.

Entries are saved before their request leaves, with `synchronous = FULL`. After a crash or a power failure, an entry that was being sent is therefore treated like a request without an answer.

## Consequences

- Text with Markdown shows as typed until the server has rendered it.
- The first message of a new Topic opens the Topic when it is submitted, which may be before the server knows the Topic.
- A release up to 0.3.1 that removes an Account after a rollback leaves that Account's outbox file behind. Signing in to the same Account with a newer version brings its messages back.
- On servers below feature level 529, two messages with the same text are told apart by the newest message ID known when the request was sent. The same text sent from another device in that moment can settle an entry whose own request was lost.
