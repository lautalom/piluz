# Use online-only message sends with crash-safe drafts in M3

Superseded by [ADR 0010](0010-persistent-send-queue.md), which adds the send queue.

M3 submits new messages only while connected, keeping unsent text in crash-safe local drafts with a Retry action on failure rather than persisting an offline send outbox with optimistic local echo. Zulip's `queue_id` and `local_id` parameters only tag local echo and do not deduplicate retries (server-side `Idempotency-Key` is unreleased feature level 529), so an offline send queue introduces ghost-message and duplicate-send reconciliation edge cases whenever `BAD_EVENT_QUEUE_ID` fires mid-send. `zmodel` keeps a `SendState` seam so optimistic local echo and a persistent send queue can be added later without redesigning the composer or reducer loop.
