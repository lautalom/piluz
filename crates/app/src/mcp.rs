use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use zmodel::{ChannelId, ConversationKey, DraftText, UserId};
use zstore::{
    AccountIndex, AccountIndexEntry, AccountStore, IncomingDraft, McpPresenceGuard,
    SidebarSnapshot, account_db_path,
};

use crate::host::{EMPTY_TOPIC_LABEL, conversation_link, conversation_of_link, current_epoch_ms};

const STATELESS_VERSION: &str = "2026-07-28";
const HANDSHAKE_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
const SERVER_INFO_KEY: &str = "io.modelcontextprotocol/serverInfo";
const CLIENT_INFO_KEY: &str = "io.modelcontextprotocol/clientInfo";
const TOOL_LIST_LIFETIME_MS: u64 = 3_600_000;

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const UNSUPPORTED_PROTOCOL_VERSION: i64 = -32022;

const FOUND_PER_ORGANIZATION: usize = 50;
const ZULIP_DEFAULT_MAX_MESSAGE_CHARS: usize = 10_000;
const ZULIP_MAX_TOPIC_CHARS: usize = 60;

const WAIT_FOR_PILUZ_TO_TAKE_A_MESSAGE: Duration = Duration::from_secs(15);
const TAKEN_CHECK_INTERVAL: Duration = Duration::from_millis(100);
const SEND_LIMIT_OUTLASTS_THE_WAIT_BY: Duration = Duration::from_secs(5);

const INSTRUCTIONS: &str = "Piluz is a desktop client for the Zulip chat service. Use it to \
    write messages for the user: find the conversation with find_conversations, then send the text \
    with send_message, or leave it with save_draft for the user to review and send in Piluz. Send \
    only what the user asked you to send; when in doubt, save a Draft.";

struct RpcError {
    code: i64,
    message: String,
    data: Option<Value>,
}

impl RpcError {
    fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }
}

pub fn serve(data_dir: &Path, requests: impl BufRead, mut replies: impl Write) -> io::Result<()> {
    let mut presence = match McpPresenceGuard::enter(data_dir, current_epoch_ms()) {
        Ok(guard) => Some(guard),
        Err(err) => {
            tracing::debug!(error = %err, "could not record MCP presence");
            None
        }
    };
    for line in requests.split(b'\n') {
        let line = line?;
        if line.trim_ascii().is_empty() {
            continue;
        }
        if let Some(reply) = answer_line(data_dir, &line, presence.as_mut()) {
            writeln!(replies, "{reply}")?;
            replies.flush()?;
        }
    }
    Ok(())
}

fn answer_line(
    data_dir: &Path,
    line: &[u8],
    mut presence: Option<&mut McpPresenceGuard>,
) -> Option<Value> {
    match serde_json::from_slice::<Value>(line) {
        Ok(Value::Array(batch)) if !batch.is_empty() => {
            let replies: Vec<Value> = batch
                .iter()
                .filter_map(|m| answer(data_dir, m, presence.as_deref_mut()))
                .collect();
            (!replies.is_empty()).then_some(Value::Array(replies))
        }
        Ok(message) => answer(data_dir, &message, presence),
        Err(_) => Some(error_reply(
            &Value::Null,
            RpcError::new(PARSE_ERROR, "The message is not valid JSON."),
        )),
    }
}

fn answer(
    data_dir: &Path,
    message: &Value,
    presence: Option<&mut McpPresenceGuard>,
) -> Option<Value> {
    let is_response = message.get("result").is_some() || message.get("error").is_some();
    let method = message.get("method").and_then(Value::as_str);
    let id = match (message.get("id"), method) {
        (None, Some(_)) => return None,
        (_, None) if is_response => return None,
        (Some(id), Some(_)) if id.is_string() || id.is_number() => id,
        _ => {
            return Some(error_reply(
                &Value::Null,
                RpcError::new(INVALID_REQUEST, "The message is not a JSON-RPC request."),
            ));
        }
    };
    let params = message.get("params").unwrap_or(&Value::Null);
    Some(
        match call_method(data_dir, method.unwrap_or_default(), params, presence) {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err(err) => error_reply(id, err),
        },
    )
}

fn error_reply(id: &Value, err: RpcError) -> Value {
    let mut error = json!({"code": err.code, "message": err.message});
    if let Some(data) = err.data {
        error["data"] = data;
    }
    json!({"jsonrpc": "2.0", "id": id, "error": error})
}

fn server_info() -> Value {
    json!({"name": "piluz", "title": "Piluz", "version": env!("CARGO_PKG_VERSION")})
}

fn record_client_info(
    presence: Option<&mut McpPresenceGuard>,
    client_info: Option<&Value>,
    protocol_version: Option<&str>,
) {
    let Some(presence) = presence else {
        return;
    };
    let name = client_info
        .and_then(|c| c.get("name"))
        .and_then(Value::as_str);
    let title = client_info
        .and_then(|c| c.get("title"))
        .and_then(Value::as_str);
    let version = client_info
        .and_then(|c| c.get("version"))
        .and_then(Value::as_str);
    if (name.is_some() || title.is_some() || version.is_some() || protocol_version.is_some())
        && let Err(err) = presence.set_client_info(name, title, version, protocol_version)
    {
        tracing::debug!(error = %err, "could not update MCP client presence");
    }
}

fn call_method(
    data_dir: &Path,
    method: &str,
    params: &Value,
    mut presence: Option<&mut McpPresenceGuard>,
) -> Result<Value, RpcError> {
    let meta = params.get("_meta");
    let stateless_version = meta.and_then(|meta| meta.get(VERSION_KEY));
    if let Some(requested) = stateless_version
        && requested != STATELESS_VERSION
    {
        return Err(RpcError {
            code: UNSUPPORTED_PROTOCOL_VERSION,
            message: "Unsupported protocol version".to_owned(),
            data: Some(json!({"supported": [STATELESS_VERSION], "requested": requested})),
        });
    }
    let meta_client = meta
        .and_then(|m| m.get(CLIENT_INFO_KEY).or_else(|| m.get("clientInfo")))
        .filter(|v| v.is_object());
    if meta_client.is_some() || stateless_version.and_then(Value::as_str).is_some() {
        record_client_info(
            presence.as_deref_mut(),
            meta_client,
            stateless_version.and_then(Value::as_str),
        );
    }
    let (mut result, cacheable) = match method {
        "initialize" => (initialize(params, presence), false),
        "server/discover" => (
            json!({
                "supportedVersions": [STATELESS_VERSION],
                "capabilities": {"tools": {}},
                "instructions": INSTRUCTIONS,
            }),
            true,
        ),
        "ping" => (json!({}), false),
        "tools/list" => (json!({"tools": tools()}), true),
        "tools/call" => (call_tool(data_dir, params, presence)?, false),
        _ => {
            return Err(RpcError::new(
                METHOD_NOT_FOUND,
                "Piluz does not have this method.",
            ));
        }
    };
    if stateless_version.is_some() || method == "server/discover" {
        result["resultType"] = json!("complete");
        result["_meta"] = json!({SERVER_INFO_KEY: server_info()});
        if cacheable {
            result["ttlMs"] = json!(TOOL_LIST_LIFETIME_MS);
            result["cacheScope"] = json!("public");
        }
    }
    Ok(result)
}

fn initialize(params: &Value, presence: Option<&mut McpPresenceGuard>) -> Value {
    let requested = params.get("protocolVersion").and_then(Value::as_str);
    let version = HANDSHAKE_VERSIONS
        .into_iter()
        .find(|version| Some(*version) == requested)
        .unwrap_or(HANDSHAKE_VERSIONS[0]);
    record_client_info(presence, params.get("clientInfo"), Some(version));
    json!({
        "protocolVersion": version,
        "capabilities": {"tools": {}},
        "serverInfo": server_info(),
        "instructions": INSTRUCTIONS,
    })
}

fn tools() -> Value {
    json!([
        {
            "name": "find_conversations",
            "title": "Find Zulip conversations",
            "description": "Lists the user's Zulip conversations from Piluz's local cache: Topics, \
                Direct Messages, people and Channels, most recent first. Returns names and the \
                `conversation` link that send_message and save_draft need, never message text.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Words that must all appear in the name of the \
                            conversation, its Channel or its Organization. Leave it out for the \
                            most recent conversations.",
                    },
                },
                "additionalProperties": false,
            },
            "annotations": {"readOnlyHint": true, "openWorldHint": false},
        },
        {
            "name": "save_draft",
            "title": "Save a Zulip Draft",
            "description": "Saves a message as a Draft in one of the user's Zulip conversations. \
                It does not send anything: the user reviews the Draft in Piluz and sends it. If \
                the conversation already has a Draft, the text is added below it. Tell the user \
                that the Draft is waiting, and give them the link.",
            "inputSchema": message_schema(),
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": false,
                "openWorldHint": false,
            },
        },
        {
            "name": "send_message",
            "title": "Send a Zulip message",
            "description": "Sends a message in one of the user's Zulip conversations at once, \
                under the user's name. Other people see it. Piluz has to be running. Use \
                save_draft instead if the user wants to review the text in Piluz first.",
            "inputSchema": message_schema(),
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": true,
                "idempotentHint": false,
                "openWorldHint": true,
            },
        },
    ])
}

fn message_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "conversation": {
                "type": "string",
                "description": "A piluz:// link from find_conversations.",
            },
            "text": {
                "type": "string",
                "description": "The message in Zulip's Markdown, at most 10,000 characters.",
            },
            "topic": {
                "type": "string",
                "description": "Only for a Channel: the Topic to write in, new or existing, at \
                    most 60 characters. Replaces the Topic of the link.",
            },
        },
        "required": ["conversation", "text"],
        "additionalProperties": false,
    })
}

fn call_tool(
    data_dir: &Path,
    params: &Value,
    presence: Option<&mut McpPresenceGuard>,
) -> Result<Value, RpcError> {
    let arguments = params.get("arguments").unwrap_or(&Value::Null);
    let tool_name = params.get("name").and_then(Value::as_str);
    if let (Some(presence), Some(name)) = (
        presence,
        tool_name
            .filter(|name| matches!(*name, "find_conversations" | "save_draft" | "send_message")),
    ) && let Err(err) = presence.set_last_tool(name, current_epoch_ms())
    {
        tracing::debug!(error = %err, "could not record MCP tool call");
    }
    let outcome = match tool_name {
        Some("find_conversations") => find_conversations(data_dir, arguments),
        Some("save_draft") => save_draft(data_dir, arguments),
        Some("send_message") => send_message(data_dir, arguments, WAIT_FOR_PILUZ_TO_TAKE_A_MESSAGE),
        _ => {
            return Err(RpcError::new(
                INVALID_PARAMS,
                "Piluz does not have this tool.",
            ));
        }
    };
    let is_error = outcome.is_err();
    let text = outcome.unwrap_or_else(|problem| problem);
    Ok(json!({"content": [{"type": "text", "text": text}], "isError": is_error}))
}

fn text_argument<'a>(arguments: &'a Value, name: &str) -> Result<Option<&'a str>, String> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(format!("`{name}` has to be a string.")),
    }
}

struct Organization {
    entry: AccountIndexEntry,
    cache: SidebarSnapshot,
    people: BTreeMap<UserId, usize>,
}

struct Found {
    kind: &'static str,
    name: String,
    conversation: ConversationKey,
}

impl Organization {
    fn open(data_dir: &Path, entry: &AccountIndexEntry) -> Result<Self, String> {
        let cache = account_db_path(data_dir, &entry.account_id)
            .and_then(|path| AccountStore::load_sidebar_snapshot_read_only(&path))
            .map_err(|err| {
                tracing::warn!(account = %entry.account_id, error = %err, "could not read the sidebar cache");
                format!(
                    "Piluz could not read the conversations of {}. Ask the user to open Piluz \
                     once and try again.",
                    entry.display_name
                )
            })?;
        let people = cache.users.iter().enumerate();
        Ok(Self {
            entry: entry.clone(),
            people: people.map(|(at, user)| (user.id, at)).collect(),
            cache,
        })
    }

    fn name(&self) -> &str {
        if self.cache.realm_name.is_empty() {
            &self.entry.display_name
        } else {
            &self.cache.realm_name
        }
    }

    fn channel(&self, id: ChannelId) -> Option<&str> {
        let mut channels = self.cache.channels.iter();
        channels.find(|c| c.id == id).map(|c| c.name.as_str())
    }

    fn topics(&self, id: ChannelId) -> impl Iterator<Item = &str> {
        let of_channel = self.cache.topics.iter().filter(move |(c, _)| *c == id);
        of_channel.flat_map(|(_, topics)| topics.iter().map(|t| t.name.as_str()))
    }

    fn person(&self, id: UserId) -> Option<&str> {
        let at = *self.people.get(&id)?;
        Some(&self.cache.users.get(at)?.full_name)
    }

    fn name_of(&self, conversation: &ConversationKey) -> Option<String> {
        match conversation {
            ConversationKey::ChannelTopic { channel_id, topic } => {
                let topic = if topic.is_empty() {
                    EMPTY_TOPIC_LABEL
                } else {
                    topic
                };
                Some(format!("#{} > {topic}", self.channel(*channel_id)?))
            }
            ConversationKey::DirectMessage(users) => {
                let me = self.entry.user_id;
                let others = users.iter().filter(|user| **user != me || users.len() == 1);
                let names: Option<Vec<&str>> = others.map(|user| self.person(*user)).collect();
                names.map(|names| names.join(", "))
            }
        }
    }

    fn direct_message(&self, users: impl IntoIterator<Item = UserId>) -> ConversationKey {
        ConversationKey::direct_message(users.into_iter().chain([self.entry.user_id]))
    }

    fn conversations(&self) -> Vec<Found> {
        let subscribed = || self.cache.channels.iter().filter(|c| c.subscribed);
        let topics = subscribed().flat_map(|channel| {
            let of_channel = self.cache.topics.iter().filter(|(id, _)| *id == channel.id);
            of_channel.flat_map(|(id, topics)| {
                topics.iter().map(|topic| {
                    let key = ConversationKey::channel_topic(*id, topic.name.clone());
                    (topic.max_message_id, "topic", key)
                })
            })
        });
        let direct = self.cache.dm_conversations.iter().map(|dm| {
            let key = self.direct_message(dm.user_ids.iter().copied());
            (dm.max_message_id, "direct_message", key)
        });
        let mut recent: Vec<_> = topics.chain(direct).collect();
        recent.sort_by_key(|(newest_message, _, _)| std::cmp::Reverse(*newest_message));
        let mut found: Vec<Found> = recent
            .into_iter()
            .filter_map(|(_, kind, conversation)| {
                Some(Found {
                    kind,
                    name: self.name_of(&conversation)?,
                    conversation,
                })
            })
            .collect();

        let listed: BTreeSet<&ConversationKey> = found.iter().map(|f| &f.conversation).collect();
        let mut people: Vec<Found> = self
            .cache
            .users
            .iter()
            .filter(|user| user.is_active)
            .map(|user| (user, self.direct_message([user.id])))
            .filter(|(_, key)| !listed.contains(key))
            .map(|(user, conversation)| Found {
                kind: "person",
                name: user.full_name.clone(),
                conversation,
            })
            .collect();
        people.sort_by_cached_key(|person| person.name.to_lowercase());
        found.extend(people);
        found.extend(subscribed().map(|channel| Found {
            kind: "channel_needs_topic",
            name: format!("#{}", channel.name),
            conversation: ConversationKey::channel_topic(channel.id, ""),
        }));
        found
    }
}

fn load_index(data_dir: &Path) -> Result<AccountIndex, String> {
    let index = AccountIndex::load(data_dir).map_err(|err| {
        tracing::warn!(error = %err, "could not read the account list");
        "Piluz could not read its list of Organizations.".to_owned()
    })?;
    if index.entries().is_empty() {
        return Err("Nobody is signed in. Ask the user to sign in to Zulip in Piluz.".to_owned());
    }
    Ok(index)
}

fn find_conversations(data_dir: &Path, arguments: &Value) -> Result<String, String> {
    let query = text_argument(arguments, "query")?.unwrap_or_default();
    let query = query.to_lowercase();
    let words: Vec<&str> = query.split_whitespace().collect();
    let (mut conversations, mut notes) = (Vec::new(), Vec::new());
    for entry in load_index(data_dir)?.entries() {
        let organization = match Organization::open(data_dir, entry) {
            Ok(organization) => organization,
            Err(problem) => {
                notes.push(problem);
                continue;
            }
        };
        let name = organization.name();
        let matches = |found: &Found| {
            let searched = format!("{name} {}", found.name).to_lowercase();
            words.iter().all(|word| searched.contains(word))
        };
        let mut found = organization.conversations();
        found.retain(matches);
        if found.len() > FOUND_PER_ORGANIZATION {
            notes.push(format!(
                "{name} has {} matches and only the first {FOUND_PER_ORGANIZATION} are listed. \
                 Use a more specific `query` for the others.",
                found.len()
            ));
        }
        conversations.extend(found.iter().take(FOUND_PER_ORGANIZATION).map(|found| {
            json!({
                "kind": found.kind,
                "name": found.name,
                "organization": name,
                "conversation": conversation_link(&entry.account_id, &found.conversation),
            })
        }));
    }
    Ok(json!({"conversations": conversations, "notes": notes}).to_string())
}

struct Addressed {
    message: IncomingDraft,
    conversation_name: String,
    organization_name: String,
    link: String,
}

fn address(data_dir: &Path, arguments: &Value) -> Result<Addressed, String> {
    const UNKNOWN: &str =
        "Piluz does not know this conversation. Use a link from find_conversations.";
    let link = text_argument(arguments, "conversation")?.ok_or("`conversation` is missing.")?;
    let text = text_argument(arguments, "text")?.unwrap_or_default().trim();
    if text.is_empty() {
        return Err("`text` is empty.".to_owned());
    }
    let length = text.chars().count();
    if length > ZULIP_DEFAULT_MAX_MESSAGE_CHARS {
        return Err(format!(
            "`text` has {length} characters and Zulip accepts {ZULIP_DEFAULT_MAX_MESSAGE_CHARS}. \
             Shorten it."
        ));
    }
    let new_topic = text_argument(arguments, "topic")?.map(str::trim);
    if let Some(topic) = new_topic {
        if topic.is_empty() || topic.contains(char::is_control) {
            return Err("`topic` has to be one line of text.".to_owned());
        }
        if topic.chars().count() > ZULIP_MAX_TOPIC_CHARS {
            return Err(format!(
                "`topic` can have at most {ZULIP_MAX_TOPIC_CHARS} characters."
            ));
        }
    }

    let (account, conversation) =
        conversation_of_link(zplatform::parse_deep_link(link).ok_or(UNKNOWN)?);
    let index = load_index(data_dir)?;
    let entry = index.entries().iter().find(|e| e.account_id == account);
    let organization = Organization::open(data_dir, entry.ok_or(UNKNOWN)?)?;
    let conversation = match (conversation, new_topic) {
        (ConversationKey::ChannelTopic { channel_id, topic }, new_topic) => {
            let wanted = new_topic.unwrap_or(&topic);
            let lowercase = wanted.to_lowercase();
            let listed = organization
                .topics(channel_id)
                .find(|listed| listed.to_lowercase() == lowercase);
            if wanted.is_empty() && listed.is_none() {
                return Err("This link names a Channel. Give the Topic in `topic`.".to_owned());
            }
            ConversationKey::channel_topic(channel_id, listed.unwrap_or(wanted))
        }
        (ConversationKey::DirectMessage(_), Some(_)) => {
            return Err("A Direct Message has no Topic. Leave `topic` out.".to_owned());
        }
        (ConversationKey::DirectMessage(users), None) => organization.direct_message(users),
    };
    let name = organization.name_of(&conversation).ok_or(UNKNOWN)?;
    let link = conversation_link(&account, &conversation);
    Ok(Addressed {
        message: IncomingDraft {
            account,
            conversation,
            text: DraftText(text.to_owned()),
            send_before_unix_ms: None,
        },
        conversation_name: name,
        organization_name: organization.name().to_owned(),
        link,
    })
}

fn save_draft(data_dir: &Path, arguments: &Value) -> Result<String, String> {
    let to = address(data_dir, arguments)?;
    zstore::leave_incoming_draft(data_dir, &to.message).map_err(|err| {
        tracing::warn!(error = %err, "could not hand over a draft");
        "The Draft could not be saved.".to_owned()
    })?;
    Ok(format!(
        "Saved as a Draft in {} ({}). It has not been sent: the user reviews and sends it in \
         Piluz. If Piluz is closed, the Draft appears when it is opened. Link: {}",
        to.conversation_name, to.organization_name, to.link
    ))
}

fn send_message(data_dir: &Path, arguments: &Value, wait: Duration) -> Result<String, String> {
    let mut to = address(data_dir, arguments)?;
    let limit = i64::try_from((wait + SEND_LIMIT_OUTLASTS_THE_WAIT_BY).as_millis());
    to.message.send_before_unix_ms = Some(current_epoch_ms() + limit.unwrap_or_default());
    let file = zstore::leave_incoming_draft(data_dir, &to.message).map_err(|err| {
        tracing::warn!(error = %err, "could not hand over a message");
        "The message could not be handed to Piluz. Nothing was sent.".to_owned()
    })?;
    let deadline = Instant::now() + wait;
    while file.exists() && Instant::now() < deadline {
        std::thread::sleep(TAKEN_CHECK_INTERVAL);
    }
    let withdrawn = zstore::claim_incoming_draft(&file).map_err(|err| {
        tracing::warn!(error = %err, "could not withdraw a message");
        "Piluz did not answer, and the message could not be withdrawn. It may still be sent or \
         appear as a Draft. Ask the user to look in Piluz, and do not send it again."
            .to_owned()
    })?;
    if withdrawn {
        return Err(format!(
            "Nothing was sent: Piluz is not running, or {} is not open in it. Ask the user to \
             open Piluz and try again, or use save_draft.",
            to.organization_name
        ));
    }
    Ok(format!(
        "Piluz is sending the message to {} ({}). If it is offline, the message goes out when it \
         is connected again. Do not send it again: Piluz shows the user a message that could not \
         be sent. Link: {}",
        to.conversation_name, to.organization_name, to.link
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use zmodel::{AccountId, ChannelSummary, MessageId, TopicSummary, UserSummary};
    use zstore::CachedDmConversation;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const ME: UserId = UserId(10);

    fn channel(id: u64, name: &str, subscribed: bool) -> ChannelSummary {
        ChannelSummary {
            id: ChannelId(id),
            name: name.to_owned(),
            subscribed,
            muted: false,
            pinned: false,
            color: None,
            description: String::new(),
            invite_only: false,
        }
    }

    fn user(id: u64, name: &str, is_active: bool) -> UserSummary {
        UserSummary {
            id: UserId(id),
            full_name: name.to_owned(),
            is_bot: false,
            is_active,
            avatar_url: None,
        }
    }

    fn topic(name: &str, newest: u64) -> TopicSummary {
        TopicSummary {
            name: name.to_owned(),
            max_message_id: MessageId(newest),
        }
    }

    fn entry(id: &str) -> AccountIndexEntry {
        AccountIndexEntry {
            account_id: AccountId(id.to_owned()),
            realm_url: format!("https://{id}.zune.test/"),
            display_name: format!("Name of {id}"),
            user_id: ME,
            realm_icon_url: None,
        }
    }

    fn signed_in() -> Result<tempfile::TempDir, Box<dyn std::error::Error>> {
        let data = tempfile::tempdir()?;
        let mut index = AccountIndex::load(data.path())?;
        index.upsert(entry("acct-a"))?;
        index.save()?;
        let path = account_db_path(data.path(), &AccountId("acct-a".to_owned()))?;
        AccountStore::open(path)?.save_sidebar_snapshot(&SidebarSnapshot {
            realm_name: "Zune".to_owned(),
            user_id: Some(ME),
            feature_level: 500,
            users: vec![
                user(10, "Me Myself", true),
                user(11, "Ann Lee", true),
                user(12, "Bo Diaz", true),
                user(13, "Gone Person", false),
            ],
            channels: vec![channel(5, "general", true), channel(6, "hidden", false)],
            topics: vec![
                (ChannelId(5), vec![topic("Welcome", 30), topic("", 10)]),
                (ChannelId(6), vec![topic("secret plans", 40)]),
            ],
            user_topics: Vec::new(),
            dm_conversations: vec![CachedDmConversation {
                user_ids: vec![ME, UserId(11)],
                max_message_id: MessageId(20),
            }],
            custom_emoji: Vec::new(),
        })?;
        Ok(data)
    }

    fn ask(data_dir: &Path, request: &Value) -> Result<Value, Box<dyn std::error::Error>> {
        let mut replies = Vec::new();
        serve(data_dir, format!("{request}\n").as_bytes(), &mut replies)?;
        assert_eq!(replies.iter().filter(|b| **b == b'\n').count(), 1);
        Ok(serde_json::from_slice(&replies)?)
    }

    fn call(
        data_dir: &Path,
        tool: &str,
        arguments: Value,
    ) -> Result<(bool, String), Box<dyn std::error::Error>> {
        let params = json!({"name": tool, "arguments": arguments});
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params});
        let result = ask(data_dir, &request)?["result"].take();
        let text = result["content"][0]["text"].as_str().unwrap_or_default();
        Ok((result["isError"] == true, text.to_owned()))
    }

    fn found(data_dir: &Path, arguments: Value) -> Result<Value, Box<dyn std::error::Error>> {
        let (is_error, text) = call(data_dir, "find_conversations", arguments)?;
        assert!(!is_error, "{text}");
        Ok(serde_json::from_str(&text)?)
    }

    fn names(found: &Value) -> Vec<&str> {
        let conversations = found["conversations"].as_array().into_iter().flatten();
        conversations.filter_map(|c| c["name"].as_str()).collect()
    }

    fn waiting(data_dir: &Path) -> Result<Vec<IncomingDraft>, zstore::StoreError> {
        let files = zstore::incoming_draft_files(data_dir)?;
        files
            .iter()
            .map(|f| zstore::read_incoming_draft(f))
            .collect()
    }

    #[test]
    fn a_handshake_client_gets_its_version_or_the_newest_one() -> TestResult {
        let data = tempfile::tempdir()?;
        for (asked, answered) in HANDSHAKE_VERSIONS
            .map(|version| (version, version))
            .into_iter()
            .chain([("2099-01-01", HANDSHAKE_VERSIONS[0])])
        {
            let params = json!({"protocolVersion": asked, "capabilities": {}});
            let request =
                json!({"jsonrpc": "2.0", "id": "a", "method": "initialize", "params": params});
            let reply = ask(data.path(), &request)?;
            assert_eq!(reply["id"], "a");
            assert_eq!(reply["result"]["protocolVersion"], answered);
            assert_eq!(reply["result"]["serverInfo"]["name"], "piluz");
        }
        let list = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"});
        let result = &ask(data.path(), &list)?["result"];
        assert_eq!(result["tools"].as_array().map(Vec::len), Some(3));
        assert!(result.get("resultType").is_none());
        Ok(())
    }

    #[test]
    fn a_stateless_client_needs_no_handshake() -> TestResult {
        let data = tempfile::tempdir()?;
        let request = |method: &str, version: &str| {
            let params = json!({"_meta": {VERSION_KEY: version}});
            json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params})
        };
        for method in ["server/discover", "tools/list"] {
            let result = &ask(data.path(), &request(method, STATELESS_VERSION))?["result"];
            assert_eq!(result["resultType"], "complete");
            assert_eq!(result["cacheScope"], "public");
            assert!(result["ttlMs"].is_u64());
            assert_eq!(result["_meta"][SERVER_INFO_KEY]["name"], "piluz");
        }
        let error = &ask(data.path(), &request("tools/list", "1900-01-01"))?["error"];
        assert_eq!(error["code"], UNSUPPORTED_PROTOCOL_VERSION);
        assert_eq!(error["data"]["requested"], "1900-01-01");
        assert_eq!(error["data"]["supported"], json!([STATELESS_VERSION]));
        Ok(())
    }

    #[test]
    fn only_requests_are_answered_and_a_bad_line_does_not_end_the_session() -> TestResult {
        let data = tempfile::tempdir()?;
        let lines = [
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "",
            "not json",
            r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#,
            r#"{"jsonrpc":"2.0","id":4,"result":{}}"#,
            r#"{"jsonrpc":"2.0","id":5,"method":"resources/list"}"#,
            r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"send"}}"#,
            r#"[{"jsonrpc":"2.0","id":7,"method":"ping"},{"jsonrpc":"2.0","method":"x"}]"#,
        ];
        let mut replies = Vec::new();
        serve(data.path(), lines.join("\n").as_bytes(), &mut replies)?;
        let replies: Vec<Value> = String::from_utf8(replies)?
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?;
        let errors: Vec<_> = replies[..4]
            .iter()
            .map(|r| (r["id"].clone(), r["error"]["code"].as_i64()))
            .collect();
        assert_eq!(
            errors,
            [
                (Value::Null, Some(PARSE_ERROR)),
                (Value::Null, Some(INVALID_REQUEST)),
                (json!(5), Some(METHOD_NOT_FOUND)),
                (json!(6), Some(INVALID_PARAMS)),
            ]
        );
        let pong = json!([{"jsonrpc": "2.0", "id": 7, "result": {}}]);
        assert_eq!(replies[4..], [pong]);
        Ok(())
    }

    #[test]
    fn conversations_are_listed_by_newest_message_then_people_then_channels() -> TestResult {
        let data = signed_in()?;
        let all = found(data.path(), json!({}))?;
        assert_eq!(
            names(&all),
            [
                "#general > Welcome",
                "Ann Lee",
                "#general > general chat",
                "Bo Diaz",
                "Me Myself",
                "#general",
            ]
        );
        assert_eq!(all["notes"], json!([]));
        let first = &all["conversations"][0];
        assert_eq!(first["organization"], "Zune");
        assert_eq!(
            first["conversation"],
            "piluz://conversation/acct-a/channel/5/topic/Welcome"
        );
        let query = |words: &str| found(data.path(), json!({"query": words}));
        assert_eq!(names(&query("ZUNE welc gen")?), ["#general > Welcome"]);
        assert_eq!(names(&query("ann")?), ["Ann Lee"]);
        assert!(names(&query("secret")?).is_empty());
        assert!(call(data.path(), "find_conversations", json!({"query": 3}))?.0);
        Ok(())
    }

    #[test]
    fn a_long_list_is_cut_and_says_so() -> TestResult {
        for (topics, listed, notes) in [(49, 50, 0), (50, 50, 1)] {
            let data = signed_in()?;
            let path = account_db_path(data.path(), &AccountId("acct-a".to_owned()))?;
            let mut store = AccountStore::open(path)?;
            let mut cache = store.load_sidebar_snapshot()?;
            cache.channels = vec![channel(5, "busy", true)];
            let many = (1..=topics).map(|n| topic(&format!("t{n}"), n)).collect();
            cache.topics = vec![(ChannelId(5), many)];
            store.save_sidebar_snapshot(&cache)?;
            drop(store);
            let busy = found(data.path(), json!({"query": "busy"}))?;
            assert_eq!(names(&busy).len(), listed, "{topics}");
            assert_eq!(busy["notes"].as_array().map(Vec::len), Some(notes));
        }
        Ok(())
    }

    #[test]
    fn an_organization_that_cannot_be_read_does_not_hide_the_others() -> TestResult {
        let data = signed_in()?;
        let mut index = AccountIndex::load(data.path())?;
        index.upsert(entry("acct-b"))?;
        index.save()?;
        let all = found(data.path(), json!({"query": "welcome"}))?;
        assert_eq!(names(&all), ["#general > Welcome"]);
        let note = all["notes"][0].as_str().unwrap_or_default();
        assert!(note.contains("Name of acct-b"), "{note}");
        assert!(!account_db_path(data.path(), &AccountId("acct-b".to_owned()))?.exists());
        Ok(())
    }

    #[test]
    fn drafts_go_to_the_conversation_the_link_and_topic_name() -> TestResult {
        let data = signed_in()?;
        let link = |rest: &str| format!("piluz://conversation/acct-a/{rest}");
        let in_topic = |name: &str| ConversationKey::channel_topic(ChannelId(5), name);
        let sixty = "x".repeat(ZULIP_MAX_TOPIC_CHARS);
        let with_ann = ConversationKey::direct_message([ME, UserId(11)]);
        let cases = [
            (link("channel/5/topic/Welcome"), None, in_topic("Welcome")),
            (link("channel/5/topic/"), None, in_topic("")),
            (
                link("channel/5/topic/"),
                Some("wELCOME"),
                in_topic("Welcome"),
            ),
            (
                link("channel/5/topic/Welcome"),
                Some(" New one "),
                in_topic("New one"),
            ),
            (
                link("channel/5/topic/"),
                Some(sixty.as_str()),
                in_topic(&sixty),
            ),
            (link("dm/10,11"), None, with_ann.clone()),
            (link("dm/11"), None, with_ann),
            (link("dm/10"), None, ConversationKey::direct_message([ME])),
        ];
        for (at, (conversation, topic, _)) in cases.iter().enumerate() {
            let mut arguments = json!({"conversation": conversation, "text": format!(" {at}\n")});
            if let Some(topic) = topic {
                arguments["topic"] = json!(topic);
            }
            let (is_error, text) = call(data.path(), "save_draft", arguments)?;
            assert!(!is_error && text.contains("not been sent"), "{text}");
        }
        let saved = waiting(data.path())?;
        assert_eq!(saved.len(), cases.len());
        for (at, (draft, (_, _, expected))) in saved.iter().zip(&cases).enumerate() {
            assert_eq!(draft.conversation, *expected);
            assert_eq!(draft.text.0, at.to_string());
        }
        Ok(())
    }

    #[test]
    fn a_draft_that_cannot_be_placed_or_sent_is_refused() -> TestResult {
        let data = signed_in()?;
        let link = |rest: &str| format!("piluz://conversation/{rest}");
        let welcome = link("acct-a/channel/5/topic/Welcome");
        let at_limit = "é".repeat(ZULIP_DEFAULT_MAX_MESSAGE_CHARS);
        let long_topic = "x".repeat(ZULIP_MAX_TOPIC_CHARS + 1);
        let refused = [
            json!({}),
            json!({"conversation": welcome}),
            json!({"conversation": welcome, "text": " \n"}),
            json!({"conversation": welcome, "text": 5}),
            json!({"conversation": welcome, "text": format!("{at_limit}x")}),
            json!({"conversation": welcome, "text": "x", "topic": " "}),
            json!({"conversation": welcome, "text": "x", "topic": "a\nb"}),
            json!({"conversation": welcome, "text": "x", "topic": long_topic}),
            json!({"conversation": "https://example.com", "text": "x"}),
            json!({"conversation": link("acct-z/dm/11"), "text": "x"}),
            json!({"conversation": link("acct-a/dm/99"), "text": "x"}),
            json!({"conversation": link("acct-a/dm/11"), "text": "x", "topic": "t"}),
            json!({"conversation": link("acct-a/channel/9/topic/t"), "text": "x"}),
            json!({"conversation": link("acct-a/channel/6/topic/"), "text": "x"}),
        ];
        for arguments in refused {
            let (is_error, text) = call(data.path(), "save_draft", arguments)?;
            assert!(is_error, "{text}");
        }
        assert!(waiting(data.path())?.is_empty());
        let nowhere = json!({"conversation": link("acct-z/dm/11"), "text": "x"});
        assert!(call(data.path(), "send_message", nowhere)?.0);
        let longest = json!({"conversation": welcome, "text": at_limit});
        assert!(!call(data.path(), "save_draft", longest)?.0);
        Ok(())
    }

    #[test]
    fn a_message_that_nobody_takes_is_withdrawn_and_reported_as_not_sent() -> TestResult {
        let data = signed_in()?;
        let to_ann = json!({"conversation": "piluz://conversation/acct-a/dm/11", "text": "hi"});
        let Err(problem) = send_message(data.path(), &to_ann, Duration::from_millis(1)) else {
            return Err("nobody could take it".into());
        };
        assert!(problem.contains("Nothing was sent"), "{problem}");
        assert!(waiting(data.path())?.is_empty());
        Ok(())
    }

    #[test]
    fn sending_is_marked_as_an_action_others_see_and_saving_a_draft_is_not() {
        let tools = tools();
        let hints = |name: &str| {
            let mut tools = tools.as_array().into_iter().flatten();
            tools.find(|t| t["name"] == name).map(|t| {
                let hints = &t["annotations"];
                [
                    &hints["readOnlyHint"],
                    &hints["destructiveHint"],
                    &hints["openWorldHint"],
                ]
                .map(Value::as_bool)
            })
        };
        let marked = |values: [bool; 3]| Some(values.map(Some));
        assert_eq!(hints("send_message"), marked([false, true, true]));
        assert_eq!(hints("save_draft"), marked([false, false, false]));
    }

    #[test]
    fn without_an_account_the_agent_is_told_to_ask_for_a_sign_in() -> TestResult {
        let data = tempfile::tempdir()?;
        let (is_error, text) = call(data.path(), "find_conversations", json!({}))?;
        assert!(is_error && text.contains("sign in"), "{text}");
        Ok(())
    }

    #[test]
    fn presence_tracks_handshake_stateless_and_last_tool_without_message_leaks() -> TestResult {
        let data = signed_in()?;
        let mut guard = McpPresenceGuard::enter(data.path(), 1_700_000_000_000)?;

        let init = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": {
                    "name": "claude-code",
                    "title": "Claude Code",
                    "version": "1.2.3"
                }
            }
        });
        let reply = answer_line(data.path(), init.to_string().as_bytes(), Some(&mut guard));
        assert!(reply.is_some());

        let draft = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "save_draft",
                "arguments": {
                    "conversation": "piluz://conversation/acct-a/channel/5/topic/Welcome",
                    "text": "Secret draft message body"
                }
            }
        });
        let _ = answer_line(data.path(), draft.to_string().as_bytes(), Some(&mut guard));

        let active = zstore::list_active_mcp_clients(data.path())?;
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].display_name(), Some("Claude Code"));
        assert_eq!(active[0].client_name.as_deref(), Some("claude-code"));
        assert_eq!(active[0].client_version.as_deref(), Some("1.2.3"));
        assert_eq!(active[0].protocol_version.as_deref(), Some("2025-11-25"));
        assert_eq!(active[0].last_tool.as_deref(), Some("save_draft"));
        let json_on_disk = std::fs::read_to_string(
            data.path()
                .join("mcp-clients")
                .join(format!("{}.json", active[0].session_id)),
        )?;
        assert!(!json_on_disk.contains("Secret draft"), "{json_on_disk}");
        assert!(!json_on_disk.contains("Welcome"), "{json_on_disk}");
        drop(guard);
        assert!(zstore::list_active_mcp_clients(data.path())?.is_empty());

        let mut stateless = McpPresenceGuard::enter(data.path(), 1_700_000_000_001)?;
        let list = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/list",
            "params": {
                "_meta": {
                    VERSION_KEY: STATELESS_VERSION,
                    CLIENT_INFO_KEY: {
                        "name": "codex",
                        "version": "0.9.0"
                    }
                }
            }
        });
        let _ = answer_line(
            data.path(),
            list.to_string().as_bytes(),
            Some(&mut stateless),
        );
        let active = zstore::list_active_mcp_clients(data.path())?;
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].client_name.as_deref(), Some("codex"));
        assert_eq!(active[0].client_version.as_deref(), Some("0.9.0"));
        assert_eq!(
            active[0].protocol_version.as_deref(),
            Some(STATELESS_VERSION)
        );
        drop(stateless);
        assert!(zstore::list_active_mcp_clients(data.path())?.is_empty());
        Ok(())
    }
}
