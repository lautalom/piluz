# Workspace contracts

Lead-engineer contract for Project Piluz's Cargo workspace. Crates may only change their public API or dependency edges through the lead engineer. Domain terminology matches [GLOSSARY.md](../GLOSSARY.md).

## Dependency DAG

```text
zplatform        (logging, OS traits; zero z* deps)
zapi             (typed Zulip REST/events; no UI, no SQL)
zrender          (pure HTML -> RenderDoc; no IO, no UI, no SQL)
zmodel           (pure state + reducers; depends on zapi DTOs + zrender)
zstore           (per-Account SQLite WAL + media LRU; depends on zmodel)
zsync            (event-queue supervisor; depends on zapi + zmodel)
zui              (Rune views; depends on rune, rune-kit, zmodel, zrender)
app (bin: piluz)  (wiring only; depends on all crates above)
tools/zfixture   (records/scrubs docker-zulip traffic; depends on zapi)
tools/zmock      (mock Zulip server with fault injection; depends on zapi)
```

| Crate | Path | Allowed internal deps | Forbidden deps |
|---|---|---|---|
| `zapi` | `crates/zapi` | none (`client` default feature gates `reqwest`/`tokio`; DTOs have no HTTP/async deps) | `rune*`, `rusqlite`, `zui`, `zstore`, `zmodel`, `zsync`, `zplatform` |
| `zrender` | `crates/zrender` | none | `reqwest`, `tokio`, `rusqlite`, `rune*`, filesystem/network/OS IO |
| `zmodel` | `crates/zmodel` | `zapi` (`default-features = false`, DTOs only), `zrender` | `reqwest`, `tokio`, `rusqlite`, `rune*`, filesystem/OS IO, wall-clock calls |
| `zstore` | `crates/zstore` | `zmodel` | `reqwest`, `rune*`, `zui`, `zsync` |
| `zsync` | `crates/zsync` | `zapi`, `zmodel` | `rune*`, `zui`, `rusqlite`, `zstore` |
| `zplatform` | `crates/zplatform` | none (`rune-shell`, `rune-notify`, `rune-update` allowed at matching rev) | `zapi`, `zstore`, `zsync`, `zrender`, `zui` |
| `zui` | `crates/zui` | `zmodel`, `zrender` (`rune`, `rune-kit` at matching rev) | `reqwest`, `tokio`, `rusqlite`, `zsync`, `zstore` (`zapi` enters only transitively via `zmodel` with `default-features = false`) |
| `app` | `crates/app` | all `crates/*` | direct SQL or direct HTTP calls (wiring only) |
| `zfixture` | `tools/zfixture` | `zapi` | `rune*`, `zui`, `zstore` |
| `zmock` | `tools/zmock` | `zapi` | `rune*`, `zui`, `zstore` |

All Rune crate dependencies must share the exact same git URL and commit `rev` (`f89a243c4c26616d73d5c2773ac441ced71c4ae3`, [ADR 0004](adr/0004-pin-rune-dev-post-rewrite.md)).

## Public API skeletons

These signatures define the initial M0 contract. Workers implement bodies inside their assigned crate without altering other crates' signatures.

### `zplatform`

- `pub mod logging`:
  - `pub fn redact_str(input: &str) -> String`: strips API keys, HTTP `Authorization` headers (Basic/Bearer), `otp_encrypted_api_key`, `mobile_flow_otp`, `?api_key=` query params, email addresses, and registered message-body fields (or structured `body`/`content` field values).
  - `pub fn init_redacting_tracing() -> Result<(), PlatformError>`: installs a global `tracing` subscriber whose formatter passes all rendered events and fields through `redact_str`.
  - `pub fn make_redacting_writer<W: std::io::Write>(writer: W) -> RedactingWriter<W>`: exposed for tests (`tests/redaction.rs`).
- `pub trait SecretStore: Send + Sync`:
  - `fn get(&self, account_id: &str) -> Result<Option<String>, PlatformError>`
  - `fn set(&self, account_id: &str, secret: &str) -> Result<(), PlatformError>`
  - `fn delete(&self, account_id: &str) -> Result<(), PlatformError>`
  - All real OS calls run off the UI thread (Rune's `credentials` backends block).
- `pub trait Notifier: Send + Sync`: `fn is_available(&self) -> bool`, `fn notify(&self, req: NotificationRequest) -> Result<(), PlatformError>`.
- `pub trait TrayController: Send`: `fn set_badge_count(&mut self, count: u32) -> Result<(), PlatformError>`.
- `pub trait DeepLinkHandler: Send + Sync`: `fn register_piluz_scheme(&self) -> Result<(), PlatformError>`, `fn register_zulip_sso_scheme_opt_in(&self) -> Result<(), PlatformError>`.
- `pub enum DeepLinkTarget`: `ChannelTopic { account_id, channel_id, topic }`, `DirectMessage { account_id, user_ids }`, with `format_deep_link(&DeepLinkTarget) -> String` and `parse_deep_link(&str) -> Option<DeepLinkTarget>` (supporting FL 334+ empty topics `.../topic/`).
- `pub struct RuneNotifier`, `pub struct MemoryNotifier`, `pub fn default_notifier() -> Box<dyn Notifier>`, `pub fn install_click_handler(...)`, `pub fn app_focused() -> bool`, `pub fn bring_to_front()`.
- `pub struct RuneTrayController`, `pub struct MemoryTrayController`, `pub fn default_tray_controller() -> Box<dyn TrayController>`.
- `pub trait Updater: Send + Sync`: `fn check_for_updates(&self) -> Result<Option<UpdateInfo>, PlatformError>`.
- `pub enum PlatformError` (`thiserror::Error`).

### `zapi`

- `pub const MIN_FEATURE_LEVEL: u32 = 277;` (Zulip 9.0, [ADR 0001](adr/0001-zulip-9-minimum-feature-level.md)).
- `pub struct SecretString(String)`: `ZeroizeOnDrop`; `Debug` and `Display` always output `"[REDACTED]"`.
- `pub struct Credentials { pub realm_url: Url, pub username: String, pub api_key: SecretString }` (custom `Debug` redacting `username` and `api_key`).
- `pub struct ServerSettings { pub zulip_feature_level: u32, pub zulip_version: String, pub realm_url: Url, pub realm_name: String, pub require_email_format_usernames: bool, pub email_auth_enabled: bool, pub external_authentication_methods: Vec<ExternalAuthMethod> }`.
- `pub struct RegisterRequest`, `pub struct RegisterResponse { pub queue_id: String, pub last_event_id: i64, pub zulip_feature_level: u32, pub event_queue_longpoll_timeout_secs: u64, pub unread_msgs: Option<UnreadMsgsDto>, pub starred_messages: Option<Vec<u64>>, pub realm_emoji: Option<BTreeMap<String, RealmEmojiDto>>, pub realm_allow_message_editing: Option<bool>, ... }`.
- `pub struct RealmEmojiDto`, `pub struct RawMessageResponse`, `pub struct UploadResponse` (`Debug` omits raw message content, filenames, and upload URLs).
- `pub struct EventsResponse { pub events: Vec<ZulipEventEnvelope> }`.
- `pub struct ZulipEventEnvelope { pub id: i64, pub event: ZulipEvent }`.
- `pub enum ZulipEvent`: typed variants for Zulip events in [docs/ground-truth.md §2.2](ground-truth.md#22-real-time-events), plus `#[serde(other)] Unknown` so unknown future events never break deserialization.
- `pub struct GetMessagesQuery`, `pub struct SendMessageRequest`, `pub struct NarrowTerm` (constructors with redacted `Debug` for search and email operands).
- `pub struct ZulipClient`: async HTTP client (`reqwest` + rustls, `Policy::none()` on both API and media clients, loopback-only plain `http://`) implementing `server_settings`, `fetch_api_key`, `register`, `get_events`, `delete_queue`, `get_messages`, `get_raw_message`, `get_channel_topics`, `send_message`, `update_message`, `delete_message`, `add_reaction`, `remove_reaction`, `upload_file`, `fetch_authorized_bytes` (guarded by `ZulipClient::is_authorized_media_url`, for realm-prefixed `/user_uploads/...` and `/user_avatars/...` without userinfo or encoded separators), `set_typing`, `update_message_flags`, `update_message_flags_for_narrow`, `update_user_topic`, `post_submessage`.
- `pub enum ApiError`: `UnsupportedFeatureLevel { found: u32, minimum: u32 }`, `BadEventQueueId { queue_id: String }`, `RateLimited { retry_after_secs: Option<u64> }`, `Unauthorized`, `Http { status: u16, code: Option<String>, message: String }`, `Transport(String)`, `InvalidUrl(String)`.
- Invariant: `ApiError` and `tracing` spans in `zapi` never include API keys, `Authorization` headers, email addresses, or message bodies; server error codes and queue IDs are restricted to safe identifiers.

### `zrender`

- `pub struct RenderDoc { pub blocks: Vec<Block> }`.
- `pub enum Block`: `Paragraph(Vec<Inline>)`, `Heading { level: u8, inlines: Vec<Inline> }`, `CodeBlock { language: Option<String>, spans: Vec<CodeSpan> }`, `Quote(Vec<Block>)`, `List { ordered: bool, start: u64, items: Vec<Vec<Block>> }`, `Table { headers: Vec<Vec<Inline>>, rows: Vec<Vec<Vec<Inline>>> }`, `Spoiler { header: Vec<Inline>, content: Vec<Block> }`, `Image { src: String, href: Option<String>, alt: String, dimensions: Option<(u32, u32)>, placeholder: bool }`, `Video { src: String, href: Option<String> }`, `Audio { src: String, original_url: Option<String> }`, `LinkEmbed { href: String, title: String, description: String, image_url: Option<String> }`, `MathDisplay { tex: String }`, `Rule`.
- `pub enum Inline`: `Text(String)`, `Bold(Vec<Inline>)`, `Italic(Vec<Inline>)`, `Strike(Vec<Inline>)`, `Code(String)`, `Link { href: String, title: Option<String>, content: Vec<Inline> }`, `Mention { kind: MentionKind, user_id: Option<u64>, group_id: Option<u64>, silent: bool, label: String }`, `ChannelLink { channel_id: Option<u64>, href: String, label: String }`, `TopicLink { channel_id: Option<u64>, href: String, label: String }`, `MessageLink { href: String, label: String }`, `UnicodeEmoji { codepoints: String, name: String, fallback: String }`, `CustomEmoji { name: String, src: String }`, `InlineImage { src: String, alt: String }`, `Timestamp { iso: String, display: String }`, `MathInline { tex: String }`, `LineBreak`.
- `pub fn parse_zulip_html(html: &str, realm_url: &str) -> RenderDoc`.
- Invariants: total function (never panics on arbitrary bytes/UTF-8); validates `realm_url` (`http`/`https`, no userinfo, trailing `/`); drops legacy `div.message_inline_ref`, `div.message_inline_image_title`, `desc.message_inline_image_desc`, and rawtext/non-content elements (`script`, `style`, `template`, `svg`, `iframe`, `xmp`, `noembed`, `noframes`, `noframe`, `plaintext`) including inside `list`/`table` and past `MAX_DEPTH`; never renders provider HTML from `a[data-id]` inside YouTube/oEmbed embeds; rejects `javascript:`, `data:`, and userinfo-bearing link targets; strips bidi overrides/isolates (`U+202A`-`U+202E`, `U+2066`-`U+2069`) from all output and directional marks (`U+200E`, `U+200F`, `U+061C`) from structured tokens.

### `zmodel`

- Newtypes: `AccountId(String)`, `UserId(u64)`, `ChannelId(u64)`, `MessageId(u64)`.
- `pub enum ConversationKey { ChannelTopic { channel_id: ChannelId, topic: String }, DirectMessage(Vec<UserId>) }` (sorted deduplicated `UserId` list).
- `pub enum VisibilityPolicy { None, Muted, Unmuted, Followed }`.
- `pub enum SendState { Idle, Sending, Failed { reason: String } }` (seam kept for future optimistic local echo and offline outbox per [ADR 0003](adr/0003-online-only-sends-for-m3.md)).
- `pub enum DraftKey { Conversation(ConversationKey), NewTopic { channel_id: ChannelId } }`.
- `pub struct CustomEmoji { pub id: String, pub name: String, pub source_url: String }`.
- `pub struct EditMessageState { pub message_id: MessageId, pub loading: bool, pub saving: bool, pub content: DraftText, pub error: Option<String> }` (`Debug` redacts `content` and `error`).
- `pub enum UploadState { Idle, Uploading, Failed { reason: String } }`.
- `pub struct OutgoingTypingState { pub conversation: ConversationKey, pub last_sent_ms: u64, pub last_edited_ms: u64 }`.
- `pub enum ActiveView { Conversation(ConversationKey), CombinedFeed, Inbox, Starred, Mentions, Search { query: String } }`.
- `pub mod narrow`: `parse_search_query(input, acct) -> ParsedSearch` (Zulip search operators to `NarrowTerm`s and escaped SQLite FTS5 `MATCH` expressions).
- `pub struct AccountState`: Organization metadata, feature level, sidebar metadata (users, Channels, Topic summaries, subscriptions, `user_topic` visibility policies), `UnreadTracker`, `active_view`, bounded active `ConversationKey` message window, `starred_ids`, `auto_mark_read`, `feed_messages`, `feed_loading`, `search_is_local`, `drafts` map, `new_topic_names`, `draft_revision` (bumped only on `DraftLoaded`, `SendFinished(Ok)`, and `FileUploaded(Ok)`, never on `EditDraft`), `editing`, `upload_state`, `write_error`, `custom_emoji`, `max_file_upload_size_mib`, `typing_started_wait_ms`, `typing_stopped_wait_ms`, `outgoing_typing`, `SendState`.
- `pub struct AppState { pub accounts: Vec<AccountState>, pub active_account: Option<AccountId>, ... }`.
- `pub enum ConnectionState`: defined in `zmodel` and re-exported by `zsync`.
- `pub enum UiAction`: defined in `zmodel` (since `ModelInput::Ui` carries it) and re-exported by `zui`. Includes `SelectAccount`, `OpenConversation`, `EditDraft`, `SendDraft`, `RetrySend`, `MarkConversationRead`, `LoadOlderMessages`, `SetTopicVisibility`, `SetNewTopicName`, `BeginEditMessage`, `UpdateEditContent`, `SaveEditMessage`, `CancelEditMessage`, `DeleteMessage`, `ToggleReaction`, `DismissWriteError`, `OpenView`, `Search`, `ClearSearch`, `ToggleStar`, `MarkMessagesRead`, `MarkChannelRead`, `SetAutoMarkRead`, `PollVote`, `PollAddOption`, `TodoToggleTask`, `TodoAddTask`.
- `pub enum ModelInput`: `Server(AccountId, ZulipEventEnvelope)`, `HistoryLoaded(...)`, `QueueReset(...)`, `TopicsLoaded(...)`, `CachedMessagesLoaded(...)`, `ConnectionChanged(...)`, `Ui(UiAction)`, `DraftLoaded(...)`, `SendFinished(...)`, `Tick { now_ms: u64 }`, `RawMessageLoaded { ... }`, `EditMessageFinished { ... }`, `DeleteMessageFinished { ... }`, `ReactionFinished { ... }`, `UploadStarted { ... }`, `FileUploaded { ... }`, `FeedLoaded { ... }`, `LocalSearchLoaded { ... }`, `AutoMarkReadLoaded { ... }`, `SubmessagePosted { ... }`, `FlagsUpdated { ... }` (`Debug` redacts raw message content, filenames, upload URLs, and search queries).
- `pub enum Effect`: commands executed by `app` (`FetchHistory`, `FetchFeed`, `SearchLocal`, `FetchChannelTopics`, `SendMessage`, `PersistDraft`, `ClearDraft`, `PersistMessages`, `MarkFlags`, `MarkFlagsForNarrow`, `UpdateUserTopic`, `PostSubmessage`, `PersistAutoMarkRead`, `FetchMedia`, `Notify`, `SetTrayBadge`, `*Local` cache effects, `FetchRawMessage`, `EditMessage`, `DeleteMessage`, `ToggleReaction`, `SetTyping`).
- `pub fn reduce(state: &mut AppState, input: ModelInput) -> Vec<Effect>`.
- `pub struct UnreadTracker`: implements Zulip's exact mute/unmute/follow precedence from [docs/ground-truth.md §2.6](ground-truth.md#26-unread-count-rules), plus inbox, channel, and mention query helpers (`channel_unread_ids`, `channel_all_unread_ids`, `inbox_entries`, `topic_has_mention`, `dm_has_mention`).

### `zstore`

- `pub struct AccountIndex`: reads/writes non-secret `<data_dir>/accounts.json` (`AccountId`, canonical `realm_url`, display name, user ID). Never stores API keys or passwords.
- `pub struct AccountStore`: owns `<data_dir>/accounts/<account_id>.sqlite3` opened in WAL mode with `PRAGMA synchronous = NORMAL` and bounded `PRAGMA cache_size` (schema v3: `last_edit_timestamp`, `reactions`, `submessages`).
  - Methods: `open(path)`, `apply_migrations()`, `upsert_messages(...)`, `load_recent_messages(conv, limit)`, `load_messages_before(conv, before_id, limit)`, `delete_messages(ids)`, `update_message_content(...)`, `move_messages(ids, conv)`, `update_message_flags(...)`, `update_message_reaction(...)`, `append_submessage(sub)`, `reconcile_conversation_messages(...)`, `save_sidebar_snapshot(...)`, `load_sidebar_snapshot()`, `save_draft_debounced(key, text)` (async background worker, 50 ms debounce), `load_drafts()`, `clear_draft(key)`, `search_fts(query, limit)`, `search_messages_fts(fts_expr, limit)` (single join across `messages_fts` and `messages`), `stats() -> StoreStats`.
- `pub struct StoredSubmessage`: typed, redacted `Debug` representation of persisted widget submessages (keeps `zstore` free of a direct `zapi` dependency).
- `pub struct MediaCache`: 256 MB default per-Account LRU disk cache under `<data_dir>/media/<account_id>/`, deleted when an Account is removed. Never logs URLs or auth material.
- `pub enum StoreError` (`thiserror::Error`).

### `zsync`

- `pub struct SyncConfig { pub min_backoff: Duration, pub max_backoff: Duration, pub longpoll_padding: Duration }`.
- `pub enum SyncCommand`: `FetchHistory { conversation, query }`, `FetchFeed { view, query }`, `FetchChannelTopics { channel_id, allow_empty_topic_name }`, `FetchMedia { url }`, `Send { key, request }`, `FetchRawMessage { message_id }`, `EditMessage { message_id, request }`, `DeleteMessage { message_id }`, `ToggleReaction { message_id, add, request }`, `UploadFile { key, filename, bytes }`, `SetTyping { request }`, `MarkFlags { message_ids, op, flag }`, `MarkFlagsForNarrow { request }`, `UpdateUserTopic { channel_id, topic, policy }`, `PostSubmessage { message_id, msg_type, content }`, `Shutdown` (`Debug` omits message bodies, raw content, filenames, bytes, media URLs, search queries, narrow operands, and Topic names on `FetchFeed`, `MarkFlagsForNarrow`, and `UpdateUserTopic`).
- `pub enum SyncSignal`: `Registered(Box<RegisterResponse>)`, `Event(ZulipEventEnvelope)`, `HistoryLoaded { conversation, response }`, `FeedLoaded { view, response }`, `TopicsLoaded { channel_id, topics }`, `MediaFetched { url, result }`, `SendFinished { key, result }`, `RawMessageLoaded { message_id, result }`, `EditMessageFinished { message_id, result }`, `DeleteMessageFinished { message_id, result }`, `ReactionFinished { message_id, result }`, `FileUploaded { key, filename, result }`, `FlagsUpdated { result }`, `UserTopicUpdated { result }`, `SubmessagePosted { message_id, result }`, `QueueExpired`, `Error(String)`, `ConnectionState(ConnectionState)` (`Debug` omits raw content, filenames, bytes, URLs, and search queries).
- `pub fn safe_write_error(err: &ApiError) -> String`: drops server message text, `Transport`, `InvalidUrl`, and `queue_id` payloads from write error strings; keeps error kind, HTTP status, validated error code, feature levels, and `retry_after_secs`.
- `pub struct AccountSupervisor`: spawns one supervisor loop per Account managing `register`, long-poll `get_events`, jittered exponential backoff, and `BAD_EVENT_QUEUE_ID` re-registration. Runs read fetches (`FetchHistory`, `FetchFeed`, `FetchChannelTopics`, `FetchMedia`) and user writes (`Send`, `FetchRawMessage`, `EditMessage`, `DeleteMessage`, `ToggleReaction`, `UploadFile`, `SetTyping`, `MarkFlags`, `MarkFlagsForNarrow`, `UpdateUserTopic`, `PostSubmessage`) in separate `JoinSet`s: `BAD_EVENT_QUEUE_ID` aborts fetches only so in-flight writes still finish and report their result; `Shutdown`, channel close, and `stop_with_queue` abort both sets.

### `zui`

- `pub use rune_kit::math::Client as MathClient;`.
- `pub trait HasViewState`: `view_state`, `view_state_mut`, and default no-op `on_seen_messages_queued` (called when `on_visible_rows_detail` queues new unread rows during a frame).
- `pub struct PiluzViewState`: UI projection derived from `AppState` (never holds network clients, SQL handles, or `SecretString`). Methods include `sync_from_app_state(&mut self, app)`, `sync_composer_from_app_state(&mut self, app)` (updates composer, draft, edit box, upload, write-error, and status fields without cloning sidebar or messages and without bumping `messages_version`), `collect_composer_edits(&mut self)`, `drain_uploads(&mut self) -> Vec<PendingUpload>`, `drain_seen_messages(&mut self) -> Vec<MessageId>`, `recheck_visible_rows(&mut self)`, `PiluzViewState::demo_write()`, and `PiluzViewState::demo_daily_driver()`.
- `pub struct PendingUpload { pub key: DraftKey, pub path: PathBuf }` (`Debug` prints `path_len`, never the path).
- `pub fn demo_write_app_state() -> AppState`, `pub fn demo_daily_driver_app_state() -> AppState`.
- `pub enum UiAction`: re-exported from `zmodel`; typed user intents dispatched back to `zmodel`.
- `pub fn view<S: HasViewState>(state: &S, cx: &mut Cx<S>) -> El`.

## Non-negotiable invariants

1. One-way data flow: network -> `zsync` -> `zmodel` -> `zstore` + `zui`. `zui` never performs HTTP or SQL.
2. Offline-first startup: `app` paints cached state from `zstore` before reconciling with `zsync`.
3. Per-Account isolation: one `AccountState` and one SQLite WAL file per Account.
4. Zero secret leakage: API keys, `Authorization` headers, `mobile_flow_otp`, `otp_encrypted_api_key`, email addresses, and message bodies never appear in logs. `tests/redaction.rs` must pass in CI.
5. Secrets live only in `zplatform::SecretStore` (OS keychain).
6. No telemetry.
7. No tests against real Zulip organizations; use `ghcr.io/zulip/zulip-server:13.5-0` or `tools/zmock`.
