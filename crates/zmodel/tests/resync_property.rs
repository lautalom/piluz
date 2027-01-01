//! Seeded property test: an Account kept current by live events must equal an Account rebuilt
//! from scratch (`/register`, Topic lists, and the newest history page) after every step.
//!
//! An in-memory `ReferenceServer` holds the truth. Each trial runs random operations against
//! it, delivers the matching events to the event-driven client (sometimes twice), and answers
//! the client's fetch effects from the server's current state. Outages drop events while the
//! server keeps changing, then end with `QueueReset`, Topic fetches, and a history page that is
//! computed before (and delivered after) a few more live changes of any kind. Now and then the
//! queue is replaced as planned, with no event missing. The client also pages back, and those
//! pages can arrive late and out of order.
//!
//! Most Conversations fit in one page, so the window has to hold all of the open one. The
//! deep-window test adds a Topic with more messages than the window can hold. There the window has
//! to be an unbroken run of the Topic, up to its newest message unless it is detached.
//!
//! A failure prints the seed and the operation log; rerun one seed with
//! `RESYNC_SEED=<seed> cargo test -p zmodel --test resync_property`. `RESYNC_TRIALS=<n>` changes
//! how many trials each test runs.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write as _;

use serde_json::{Map, Value};
use zapi::{
    Anchor, DisplayRecipient, FlagMessageDetail, FlagOp, MessageDto, RawEvent, ReactionDto,
    RecipientUser, RegisterResponse, SubmessageDto, SubscriptionDto, TypingUserDto,
    UnreadChannelDto, UnreadDmDto, UnreadGroupDmDto, UnreadMsgsDto, UserDto, UserSettingsDto,
    UserTopicDto, ZulipEvent, ZulipEventEnvelope,
};
use zmodel::{
    AccountId, AccountRequest, AccountResponse, AccountState, AppState, ChannelId, ConversationKey,
    Effect, HISTORY_PAGE, MESSAGE_WINDOW_CAPACITY, MessageId, MessageView, ModelInput, QueueReset,
    TopicSummary, UiAction, UserId, reduce,
};

const TRIALS: u64 = 500;
const DEEP_TRIALS: u64 = 50;
const OPS: usize = 60;
const ME: u64 = 1;
const USERS: [u64; 4] = [1, 2, 3, 4];
const REALM: &str = "https://chat.zune.test";
const TOPICS: [&str; 4] = ["alpha", "beta", "gamma", "delta"];
const DM_SETS: [&[u64]; 5] = [&[1], &[1, 2], &[1, 3], &[1, 2, 3], &[1, 2, 4]];
const EMOJI: [(&str, &str, &str); 4] = [
    ("unicode_emoji", "1f44d", "+1"),
    ("unicode_emoji", "1f389", "tada"),
    ("realm_emoji", "42", "zulip"),
    ("zulip_extra_emoji", "zulip", "zulip"),
];
/// Keeps every Conversation inside one history page so a fresh fetch sees all of it.
const MAX_PER_CONVERSATION: usize = 40;
/// The Topic that outgrows the window in deep trials.
const DEEP: (u64, &str) = (10, "alpha");

/// SplitMix64: small, fast, and identical on every platform.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next() % n }
    }

    fn index(&mut self, len: usize) -> usize {
        usize::try_from(self.below(len as u64)).unwrap_or(0)
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> Option<&'a T> {
        if items.is_empty() {
            None
        } else {
            items.get(self.index(items.len()))
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Place {
    Channel {
        stream_id: u64,
        topic: String,
    },
    /// Every participant including the current user, sorted.
    Direct(Vec<u64>),
}

impl Place {
    fn conversation(&self) -> ConversationKey {
        match self {
            Place::Channel { stream_id, topic } => {
                ConversationKey::channel_topic(ChannelId(*stream_id), topic.clone())
            }
            Place::Direct(users) => {
                ConversationKey::direct_message(users.iter().copied().map(UserId))
            }
        }
    }

    fn is_deep(&self) -> bool {
        matches!(self, Place::Channel { stream_id, topic } if (*stream_id, topic.as_str()) == DEEP)
    }

    fn stream_id(&self) -> Option<u64> {
        match self {
            Place::Channel { stream_id, .. } => Some(*stream_id),
            Place::Direct(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WidgetKind {
    Poll,
    Todo,
}

#[derive(Clone, Debug)]
struct SrvChannel {
    name: String,
    subscribed: bool,
    muted: bool,
    pinned: bool,
    color: String,
}

#[derive(Clone, Debug)]
struct SrvMessage {
    id: u64,
    sender_id: u64,
    place: Place,
    html: String,
    timestamp: i64,
    last_edit: Option<i64>,
    flags: BTreeSet<String>,
    /// `(reaction_type, emoji_code, emoji_name, user_id)`.
    reactions: BTreeSet<(String, String, String, u64)>,
    submessages: Vec<SubmessageDto>,
    widget: Option<WidgetKind>,
    /// Poll option keys or todo task keys.
    widget_keys: Vec<String>,
    /// Poll votes as `(key, voter)`.
    votes: BTreeSet<(String, u64)>,
    widget_counter: u64,
}

impl SrvMessage {
    fn has(&self, flag: &str) -> bool {
        self.flags.contains(flag)
    }
}

struct ReferenceServer {
    channels: BTreeMap<u64, SrvChannel>,
    user_topics: BTreeMap<(u64, String), u8>,
    messages: BTreeMap<u64, SrvMessage>,
    next_message: u64,
    next_submessage: u64,
    next_channel: u64,
    next_event: i64,
    clock_s: i64,
    typing_expiry: Option<u64>,
    /// `user_settings.presence_enabled`. A server that leaves it out of `/register` has it on.
    presence_enabled: Option<bool>,
}

fn user_name(id: u64) -> String {
    format!("User {id}")
}

impl ReferenceServer {
    fn visible(&self, m: &SrvMessage) -> bool {
        match &m.place {
            Place::Channel { stream_id, .. } => {
                self.channels.get(stream_id).is_some_and(|c| c.subscribed)
            }
            Place::Direct(_) => true,
        }
    }

    fn subscribed(&self) -> Vec<u64> {
        self.channels
            .iter()
            .filter(|(_, c)| c.subscribed)
            .map(|(id, _)| *id)
            .collect()
    }

    fn visible_ids(&self) -> Vec<u64> {
        self.messages
            .values()
            .filter(|m| self.visible(m))
            .map(|m| m.id)
            .collect()
    }

    fn count_in(&self, place: &Place) -> usize {
        self.messages.values().filter(|m| &m.place == place).count()
    }

    fn dto(&self, m: &SrvMessage, with_flags: bool) -> MessageDto {
        let (message_type, stream_id, subject, display_recipient) = match &m.place {
            Place::Channel { stream_id, topic } => (
                "stream",
                Some(*stream_id),
                topic.clone(),
                DisplayRecipient::Channel(
                    self.channels
                        .get(stream_id)
                        .map(|c| c.name.clone())
                        .unwrap_or_default(),
                ),
            ),
            Place::Direct(users) => (
                "private",
                None,
                String::new(),
                DisplayRecipient::Users(
                    users
                        .iter()
                        .map(|u| RecipientUser {
                            id: *u,
                            email: String::new(),
                            full_name: user_name(*u),
                        })
                        .collect(),
                ),
            ),
        };
        MessageDto {
            id: m.id,
            sender_id: m.sender_id,
            sender_full_name: user_name(m.sender_id),
            sender_email: String::new(),
            message_type: message_type.to_owned(),
            stream_id,
            subject,
            display_recipient,
            content: m.html.clone(),
            timestamp: m.timestamp,
            flags: if with_flags {
                m.flags.iter().cloned().collect()
            } else {
                Vec::new()
            },
            reactions: m
                .reactions
                .iter()
                .map(|(t, c, n, u)| ReactionDto {
                    emoji_name: n.clone(),
                    emoji_code: c.clone(),
                    reaction_type: t.clone(),
                    user_id: *u,
                })
                .collect(),
            submessages: m.submessages.clone(),
            last_edit_timestamp: m.last_edit,
            avatar_url: None,
        }
    }

    fn register(&self) -> RegisterResponse {
        let mut streams: BTreeMap<(u64, String), Vec<u64>> = BTreeMap::new();
        let mut pms: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
        let mut huddles: BTreeMap<Vec<u64>, Vec<u64>> = BTreeMap::new();
        let mut mentions = Vec::new();
        for m in self.messages.values() {
            if m.has("read") || !self.visible(m) {
                continue;
            }
            if m.has("mentioned") {
                mentions.push(m.id);
            }
            match &m.place {
                Place::Channel { stream_id, topic } => streams
                    .entry((*stream_id, topic.clone()))
                    .or_default()
                    .push(m.id),
                Place::Direct(users) => {
                    let others: Vec<u64> = users.iter().copied().filter(|u| *u != ME).collect();
                    match others.as_slice() {
                        [] => pms.entry(ME).or_default().push(m.id),
                        [other] => pms.entry(*other).or_default().push(m.id),
                        _ => huddles.entry(users.clone()).or_default().push(m.id),
                    }
                }
            }
        }
        let unread = UnreadMsgsDto {
            count: 0,
            pms: pms
                .into_iter()
                .map(|(other_user_id, unread_message_ids)| UnreadDmDto {
                    other_user_id,
                    unread_message_ids,
                })
                .collect(),
            streams: streams
                .into_iter()
                .map(
                    |((stream_id, topic), unread_message_ids)| UnreadChannelDto {
                        stream_id,
                        topic,
                        unread_message_ids,
                    },
                )
                .collect(),
            huddles: huddles
                .into_iter()
                .map(|(users, unread_message_ids)| UnreadGroupDmDto {
                    user_ids_string: users
                        .iter()
                        .map(u64::to_string)
                        .collect::<Vec<_>>()
                        .join(","),
                    unread_message_ids,
                })
                .collect(),
            mentions,
            old_unreads_missing: false,
        };
        RegisterResponse {
            queue_id: "q".to_owned(),
            last_event_id: self.next_event,
            zulip_feature_level: 517,
            zulip_version: Some("13.5".to_owned()),
            event_queue_longpoll_timeout_secs: 90,
            idle_queue_timeout_secs: None,
            unread_msgs: Some(unread),
            server_presence_offline_threshold_seconds: None,
            server_presence_ping_interval_seconds: None,
            realm_presence_disabled: None,
            realm_avatar_changes_disabled: None,
            presences: None,
            user_status: None,
            presence_last_update_id: None,
            server_timestamp: None,
            realm_icon_url: None,
            realm_icon_source: None,
            user_settings: self.presence_enabled.map(|on| UserSettingsDto {
                presence_enabled: Some(on),
            }),
            avatar_source: None,
            subscriptions: Some(
                self.channels
                    .iter()
                    .filter(|(_, c)| c.subscribed)
                    .map(|(id, c)| self.subscription_dto(*id, c))
                    .collect(),
            ),
            unsubscribed: Some(
                self.channels
                    .iter()
                    .filter(|(_, c)| !c.subscribed)
                    .map(|(id, c)| self.subscription_dto(*id, c))
                    .collect(),
            ),
            never_subscribed: Some(Vec::new()),
            user_topics: Some(
                self.user_topics
                    .iter()
                    .map(|((stream_id, topic), policy)| UserTopicDto {
                        stream_id: *stream_id,
                        topic_name: topic.clone(),
                        last_updated: 0,
                        visibility_policy: *policy,
                    })
                    .collect(),
            ),
            realm_users: Some(
                USERS
                    .iter()
                    .map(|u| UserDto {
                        user_id: *u,
                        full_name: user_name(*u),
                        is_bot: false,
                        avatar_url: None,
                    })
                    .collect(),
            ),
            realm_non_active_users: Some(Vec::new()),
            cross_realm_bots: Some(Vec::new()),
            realm_name: Some("Piluz test".to_owned()),
            user_id: Some(ME),
            max_file_upload_size_mib: None,
            max_avatar_file_size_mib: None,
            recent_private_conversations: None,
            server_typing_started_expiry_period_milliseconds: self.typing_expiry,
            server_typing_stopped_wait_period_milliseconds: Some(5_000),
            server_typing_started_wait_period_milliseconds: Some(10_000),
            realm_emoji: None,
            realm_allow_message_editing: None,
            realm_message_content_delete_limit_seconds: None,
            starred_messages: None,
        }
    }

    fn subscription_dto(&self, id: u64, c: &SrvChannel) -> SubscriptionDto {
        SubscriptionDto {
            stream_id: id,
            name: c.name.clone(),
            is_muted: c.muted,
            pin_to_top: c.pinned,
            color: Some(c.color.clone()),
            is_archived: false,
            description: String::new(),
            invite_only: false,
        }
    }

    fn topics(&self, channel: u64) -> Vec<TopicSummary> {
        let mut max: BTreeMap<&str, u64> = BTreeMap::new();
        for m in self.messages.values() {
            if let Place::Channel { stream_id, topic } = &m.place
                && *stream_id == channel
            {
                let e = max.entry(topic.as_str()).or_default();
                *e = (*e).max(m.id);
            }
        }
        max.into_iter()
            .map(|(name, id)| TopicSummary {
                name: name.to_owned(),
                max_message_id: MessageId(id),
            })
            .collect()
    }

    fn in_conversation(&self, conv: &ConversationKey) -> impl Iterator<Item = &SrvMessage> {
        self.messages
            .values()
            .filter(move |m| &m.place.conversation() == conv)
    }

    fn history(
        &self,
        account: &AccountId,
        conv: &ConversationKey,
        before_id: Option<MessageId>,
    ) -> HeldHistory {
        let all: Vec<&SrvMessage> = self
            .in_conversation(conv)
            .filter(|m| before_id.is_none_or(|before| m.id < before.0))
            .collect();
        let page = usize::try_from(HISTORY_PAGE).unwrap_or(50);
        let skip = all.len().saturating_sub(page);
        HeldHistory {
            account: account.clone(),
            conversation: conv.clone(),
            messages: all[skip..].iter().map(|m| self.dto(m, true)).collect(),
            before_id,
            found_oldest: skip == 0,
            found_newest: before_id.is_none(),
        }
    }

    fn typing_expiry_ms(&self) -> u64 {
        self.typing_expiry.filter(|ms| *ms > 0).unwrap_or(15_000)
    }
}

struct HeldHistory {
    account: AccountId,
    conversation: ConversationKey,
    messages: Vec<MessageDto>,
    before_id: Option<MessageId>,
    found_oldest: bool,
    found_newest: bool,
}

impl HeldHistory {
    fn into_input(self) -> ModelInput {
        ModelInput::Response {
            account: self.account,
            response: AccountResponse::HistoryLoaded {
                conversation: self.conversation,
                messages: self.messages,
                before_id: self.before_id,
                found_oldest: self.found_oldest,
                found_newest: self.found_newest,
            },
        }
    }
}

/// Answers the fetch effects of `fx` from `server`, feeding results back into `state`. With
/// `held`, history fetches are captured there instead of being delivered.
fn service(
    server: &ReferenceServer,
    state: &mut AppState,
    fx: Vec<Effect>,
    mut held: Option<&mut Vec<HeldHistory>>,
) {
    let mut queue: VecDeque<Effect> = fx.into();
    while let Some(effect) = queue.pop_front() {
        let input = match effect {
            Effect::Request {
                account,
                request: AccountRequest::FetchChannelTopics { channel_id, .. },
            } => ModelInput::Response {
                account,
                response: AccountResponse::TopicsLoaded {
                    channel_id,
                    topics: server.topics(channel_id.0),
                },
            },
            Effect::Request {
                account,
                request:
                    AccountRequest::FetchHistory {
                        conversation,
                        query,
                    },
            } => {
                let before = match query.anchor {
                    Anchor::Message(id) => Some(MessageId(id)),
                    _ => None,
                };
                let h = server.history(&account, &conversation, before);
                if let Some(held) = held.as_deref_mut() {
                    held.push(h);
                    continue;
                }
                h.into_input()
            }
            _ => continue,
        };
        queue.extend(reduce(state, input));
    }
}

fn new_client(account: &AccountId) -> AppState {
    AppState {
        accounts: vec![AccountState::new(account.clone(), REALM)],
        active_account: Some(account.clone()),
        now_ms: 0,
        unix_secs: 0,
    }
}

/// Builds an Account the way a cold start does: register, fetch Topic lists, open the
/// Conversation and fetch its newest page.
fn fresh_client(
    server: &ReferenceServer,
    account: &AccountId,
    open: Option<&ConversationKey>,
) -> AppState {
    let mut state = new_client(account);
    let fx = reduce(
        &mut state,
        ModelInput::QueueReset(QueueReset {
            account: account.clone(),
            register: Box::new(server.register()),
            planned_replacement: false,
        }),
    );
    service(server, &mut state, fx, None);
    if let Some(conv) = open {
        let fx = reduce(
            &mut state,
            ModelInput::Ui(UiAction::OpenConversation(conv.clone())),
        );
        service(server, &mut state, fx, None);
    }
    state
}

fn first(state: &AppState) -> &AccountState {
    match state.accounts.first() {
        Some(a) => a,
        None => panic!("test client has no Account"),
    }
}

/// Checks the window of a deep trial against the server. `bodies` compares every message in it
/// as well, which takes most of the time.
fn compare_window(ev: &AccountState, server: &ReferenceServer, bodies: bool) -> Result<(), String> {
    let Some(conv) = &ev.messages.conversation else {
        return Ok(());
    };
    let shown: Vec<u64> = ev.messages.iter().map(|v| v.id.0).collect();
    let (Some(&from), Some(&last)) = (shown.first(), shown.last()) else {
        // Everything shown was deleted. Older messages can remain on the server.
        return if ev.detached_from_live {
            Err("an empty window is detached".to_owned())
        } else {
            Ok(())
        };
    };
    if shown.len() > MESSAGE_WINDOW_CAPACITY {
        return Err(format!("{} messages in the window", shown.len()));
    }
    let to = if ev.detached_from_live {
        last
    } else {
        u64::MAX
    };
    let expected: Vec<&SrvMessage> = server
        .in_conversation(conv)
        .filter(|m| (from..=to).contains(&m.id))
        .collect();
    let expected_ids: Vec<u64> = expected.iter().map(|m| m.id).collect();
    if shown != expected_ids {
        let missing: Vec<_> = expected_ids.iter().filter(|i| !shown.contains(i)).collect();
        let extra: Vec<_> = shown.iter().filter(|i| !expected_ids.contains(i)).collect();
        return Err(format!(
            "window {from}..={last}, detached {}: missing {missing:?}, not on the server {extra:?}",
            ev.detached_from_live
        ));
    }
    if bodies {
        for (view, m) in ev.messages.iter().zip(expected) {
            if Some(view) != MessageView::from_dto(&server.dto(m, true), REALM).as_ref() {
                return Err(format!("message view {} differs", m.id));
            }
        }
    }
    Ok(())
}

fn compare(
    ev: &AccountState,
    fresh: &AccountState,
    server: &ReferenceServer,
    deep: bool,
) -> Result<(), String> {
    macro_rules! same {
        ($what:literal, $a:expr, $b:expr) => {
            if $a != $b {
                return Err(format!(
                    "{} differ\n  events: {:?}\n  fresh:  {:?}",
                    $what, $a, $b
                ));
            }
        };
    }
    same!("user ids", ev.user_id, fresh.user_id);
    same!("users", &ev.users, &fresh.users);
    same!(
        "user presence settings",
        ev.user_presence_enabled,
        fresh.user_presence_enabled
    );
    same!(
        "user presence setting and the server's",
        ev.user_presence_enabled,
        server.presence_enabled.unwrap_or(true)
    );
    same!("channels", &ev.channels, &fresh.channels);
    same!("topics", &ev.topics, &fresh.topics);
    same!("typing expiry", ev.typing_expiry_ms, fresh.typing_expiry_ms);
    same!(
        "unread ids",
        ev.unread.unread_message_ids(),
        fresh.unread.unread_message_ids()
    );
    for id in ev.unread.unread_message_ids() {
        same!(
            "unread location",
            ev.unread.conversation_of(id),
            fresh.unread.conversation_of(id)
        );
    }
    same!(
        "unread mentions",
        ev.unread.mention_ids(),
        fresh.unread.mention_ids()
    );
    same!(
        "mention count",
        ev.unread.mention_count(),
        fresh.unread.mention_count()
    );
    same!(
        "muted channels",
        ev.unread.muted_channels(),
        fresh.unread.muted_channels()
    );
    same!(
        "topic policies",
        ev.unread.topic_policies(),
        fresh.unread.topic_policies()
    );
    same!(
        "total unread",
        ev.unread.total_unread_count(),
        fresh.unread.total_unread_count()
    );
    for id in server.subscribed() {
        same!(
            "channel unread count",
            ev.unread.channel_unread_count(ChannelId(id)),
            fresh.unread.channel_unread_count(ChannelId(id))
        );
    }
    same!(
        "active conversation",
        &ev.active_conversation,
        &fresh.active_conversation
    );
    same!(
        "window conversation",
        &ev.messages.conversation,
        &fresh.messages.conversation
    );
    if ev.messages.is_awaiting_resync() || fresh.messages.is_awaiting_resync() {
        return Err("a window is still awaiting its resync".to_owned());
    }
    if deep {
        return Ok(());
    }
    if ev.detached_from_live {
        return Err("detached, although everything fits in the window".to_owned());
    }
    let ev_views: Vec<_> = ev.messages.iter().collect();
    let fresh_views: Vec<_> = fresh.messages.iter().collect();
    let ids: Vec<u64> = ev_views.iter().map(|v| v.id.0).collect();
    if ids.windows(2).any(|w| w[0] >= w[1]) {
        return Err(format!("window IDs not strictly ascending: {ids:?}"));
    }
    for v in &ev_views {
        match server.messages.get(&v.id.0) {
            None => return Err(format!("deleted message {} still in the window", v.id.0)),
            Some(m) if Some(&m.place.conversation()) != ev.messages.conversation.as_ref() => {
                return Err(format!("moved message {} still in the window", v.id.0));
            }
            Some(_) => {}
        }
    }
    same!(
        "window IDs",
        ids,
        fresh_views.iter().map(|v| v.id.0).collect::<Vec<_>>()
    );
    for (a, b) in ev_views.iter().zip(&fresh_views) {
        same!("message body", &a.body, &b.body);
        same!("message flags", &a.flags, &b.flags);
        same!("message reactions", &a.reactions, &b.reactions);
        same!("message submessages", &a.submessages, &b.submessages);
        same!(
            "message edit time",
            a.last_edit_timestamp,
            b.last_edit_timestamp
        );
        same!("message widget", &a.widget, &b.widget);
        if a != b {
            return Err(format!("message view {} differs in another field", a.id.0));
        }
    }
    Ok(())
}

struct Trial {
    seed: u64,
    rng: Rng,
    server: ReferenceServer,
    account: AccountId,
    state: AppState,
    online: bool,
    /// Whether [`DEEP`] has more messages than fit in the window.
    deep: bool,
    /// History pages the server has built and not sent yet, while pages arrive late.
    late: Option<Vec<HeldHistory>>,
    /// Expected typing indicators: Conversation to user to expiry.
    typing: BTreeMap<ConversationKey, BTreeMap<u64, u64>>,
    log: Vec<String>,
}

impl Trial {
    fn new(seed: u64, deep: bool) -> Self {
        let mut rng = Rng(seed);
        let mut channels = BTreeMap::new();
        for id in 10..14u64 {
            channels.insert(
                id,
                SrvChannel {
                    name: format!("channel-{id}"),
                    subscribed: id != 13,
                    muted: rng.chance(25),
                    pinned: rng.chance(25),
                    color: format!("#{:06x}", rng.below(0xff_ffff)),
                },
            );
        }
        let expiries = [None, Some(0), Some(15_000), Some(45_000), Some(3_000)];
        let typing_expiry = rng.pick(&expiries).copied().flatten();
        let settings = [None, Some(true), Some(false)];
        let presence_enabled = rng.pick(&settings).copied().flatten();
        let server = ReferenceServer {
            channels,
            user_topics: BTreeMap::new(),
            messages: BTreeMap::new(),
            next_message: 100,
            next_submessage: 1,
            next_channel: 20,
            next_event: 0,
            clock_s: 1_700_000_000,
            typing_expiry,
            presence_enabled,
        };
        let account = AccountId("acct".to_owned());
        let state = new_client(&account);
        let mut trial = Self {
            seed,
            rng,
            server,
            account,
            state,
            online: false,
            deep,
            late: None,
            typing: BTreeMap::new(),
            log: Vec::new(),
        };
        // History that exists before the client first registers, including messages in the
        // unsubscribed Channel 13.
        let initial = 3 + trial.rng.below(8);
        for _ in 0..initial {
            trial.new_message(None);
        }
        let unseen = Place::Channel {
            stream_id: 13,
            topic: "alpha".to_owned(),
        };
        trial.new_message(Some(unseen));
        if deep {
            let place = trial.deep_place();
            for _ in 0..500 + trial.rng.below(300) {
                trial.new_message(Some(place.clone()));
            }
            for m in trial.server.messages.values_mut() {
                if trial.rng.chance(90) {
                    m.flags.insert("read".to_owned());
                }
            }
            trial.log.clear();
        }
        trial.online = true;
        trial.queue_reset(false, false);
        let open = trial.random_conversation();
        trial.open(open);
        for _ in 0..if deep { trial.rng.below(11) } else { 0 } {
            trial.page_back(false);
        }
        trial
    }

    fn deep_place(&self) -> Place {
        Place::Channel {
            stream_id: DEEP.0,
            topic: DEEP.1.to_owned(),
        }
    }

    fn acct(&self) -> &AccountState {
        first(&self.state)
    }

    fn note(&mut self, line: String) {
        self.log.push(line);
    }

    fn fail(&self, step: usize, why: &str) -> ! {
        let mut log = String::new();
        let from = self.log.len().saturating_sub(40);
        for (i, line) in self.log.iter().enumerate().skip(from) {
            let _ = writeln!(log, "  {i:3}: {line}");
        }
        panic!(
            "resync property failed: seed {} step {step}: {why}\nlast operations:\n{log}",
            self.seed
        );
    }

    fn tick_clock(&mut self) {
        self.server.clock_s += 1 + i64::try_from(self.rng.below(10)).unwrap_or(0);
    }

    fn input(&mut self, input: ModelInput) {
        let fx = reduce(&mut self.state, input);
        service(&self.server, &mut self.state, fx, self.late.as_mut());
    }

    /// Delivers `event` to the client if online, sometimes twice in a row.
    fn deliver(&mut self, event: ZulipEvent) {
        if !self.online {
            return;
        }
        self.server.next_event += 1;
        let envelope = ZulipEventEnvelope {
            id: self.server.next_event,
            event,
        };
        self.track_typing(&envelope.event);
        let repeat = self.rng.chance(10);
        if repeat {
            self.note("  (delivered twice)".to_owned());
            self.input(ModelInput::Server(self.account.clone(), envelope.clone()));
        }
        self.input(ModelInput::Server(self.account.clone(), envelope));
    }

    fn track_typing(&mut self, event: &ZulipEvent) {
        let now = self.state.now_ms;
        let expiry = self.server.typing_expiry_ms();
        match event {
            ZulipEvent::Message { message, .. } => {
                let conv = match &message.display_recipient {
                    DisplayRecipient::Users(users) => {
                        ConversationKey::direct_message(users.iter().map(|u| UserId(u.id)))
                    }
                    DisplayRecipient::Channel(_) => ConversationKey::channel_topic(
                        ChannelId(message.stream_id.unwrap_or_default()),
                        message.subject.clone(),
                    ),
                };
                if let Some(users) = self.typing.get_mut(&conv) {
                    users.remove(&message.sender_id);
                    if users.is_empty() {
                        self.typing.remove(&conv);
                    }
                }
            }
            ZulipEvent::Typing {
                op,
                stream_id,
                topic,
                sender: Some(sender),
                recipients,
                ..
            } if sender.user_id != ME => {
                let conv = match (stream_id, topic) {
                    (Some(id), Some(t)) => {
                        ConversationKey::channel_topic(ChannelId(*id), t.clone())
                    }
                    _ => ConversationKey::direct_message(
                        recipients
                            .iter()
                            .map(|r| UserId(r.user_id))
                            .chain([UserId(sender.user_id), UserId(ME)]),
                    ),
                };
                if op == "start" {
                    self.typing
                        .entry(conv)
                        .or_default()
                        .insert(sender.user_id, now.saturating_add(expiry));
                } else if let Some(users) = self.typing.get_mut(&conv) {
                    users.remove(&sender.user_id);
                    if users.is_empty() {
                        self.typing.remove(&conv);
                    }
                }
            }
            _ => {}
        }
    }

    fn queue_reset(&mut self, planned: bool, hold_history: bool) -> Vec<HeldHistory> {
        self.note(format!("QueueReset, planned {planned}"));
        self.typing.clear();
        let fx = reduce(
            &mut self.state,
            ModelInput::QueueReset(QueueReset {
                account: self.account.clone(),
                register: Box::new(self.server.register()),
                planned_replacement: planned,
            }),
        );
        let mut held = Vec::new();
        service(
            &self.server,
            &mut self.state,
            fx,
            hold_history.then_some(&mut held),
        );
        held
    }

    fn open(&mut self, conv: ConversationKey) {
        self.note(format!("open {conv:?}"));
        self.input(ModelInput::Ui(UiAction::OpenConversation(conv)));
    }

    fn random_place(&mut self) -> Option<Place> {
        if self.rng.chance(70) {
            let channels = self.server.subscribed();
            let stream_id = *self.rng.pick(&channels)?;
            let topic = (*self.rng.pick(&TOPICS)?).to_owned();
            Some(Place::Channel { stream_id, topic })
        } else {
            let users = self.rng.pick(&DM_SETS)?.to_vec();
            Some(Place::Direct(users))
        }
    }

    /// Asks for the page before the window. When it is `late`, more changes happen while it and
    /// any other page are on their way, and the pages then arrive in any order.
    fn page_back(&mut self, late: bool) {
        let window = &self.acct().messages;
        let (Some(conv), Some((oldest, _))) = (window.conversation.clone(), window.id_range())
        else {
            return;
        };
        self.note(format!("load older than {}, late {late}", oldest.0));
        self.late = late.then(Vec::new);
        self.input(ModelInput::Ui(UiAction::LoadOlderMessages {
            conversation: conv.clone(),
            before_id: oldest,
        }));
        let live = if late { self.rng.below(6) } else { 0 };
        for _ in 0..live {
            match self.rng.below(10) {
                0..4 => self.new_message(Some(place_of(&conv))),
                4..6 => self.delete(Some(&conv)),
                6 => self.move_into(&conv),
                7 if self.rng.chance(30) => {
                    self.note("jump to latest".to_owned());
                    self.input(ModelInput::Ui(UiAction::JumpToLatest));
                }
                _ => self.server_op(),
            }
        }
        let mut pages = self.late.take().unwrap_or_default();
        while !pages.is_empty() {
            let h = pages.remove(self.rng.index(pages.len()));
            self.note(format!("page before {:?} arrives", h.before_id));
            self.input(h.into_input());
        }
    }

    /// Moves one of the newest messages of another Topic of the Channel into `conv`.
    fn move_into(&mut self, conv: &ConversationKey) {
        let target = place_of(conv);
        let Place::Channel { stream_id, .. } = &target else {
            return;
        };
        let candidates: Vec<u64> = self
            .server
            .messages
            .values()
            .filter(|m| m.place.stream_id() == Some(*stream_id) && m.place != target)
            .map(|m| m.id)
            .collect();
        if let Some(&id) = self.rng.pick(&candidates) {
            self.move_ids(vec![id], id, target);
        }
    }

    fn random_conversation(&mut self) -> ConversationKey {
        if self.deep && self.rng.chance(75) {
            return self.deep_place().conversation();
        }
        match self.random_place() {
            Some(place) => place.conversation(),
            None => ConversationKey::direct_message([UserId(ME)]),
        }
    }

    fn random_visible(&mut self) -> Option<u64> {
        let ids = self.server.visible_ids();
        self.rng.pick(&ids).copied()
    }

    fn widget_content(kind: WidgetKind, id: u64) -> String {
        match kind {
            WidgetKind::Poll => format!(
                r#"{{"widget_type":"poll","extra_data":{{"question":"Q{id}","options":["a{id}","b{id}"]}}}}"#
            ),
            WidgetKind::Todo => format!(
                r#"{{"widget_type":"todo","extra_data":{{"task_list_title":"T{id}","tasks":[{{"task":"t{id}","desc":""}}]}}}}"#
            ),
        }
    }

    fn new_message(&mut self, place: Option<Place>) {
        let Some(place) = place.or_else(|| self.random_place()) else {
            return;
        };
        if !(self.deep && place.is_deep()) && self.server.count_in(&place) >= MAX_PER_CONVERSATION {
            return;
        }
        let sender = match &place {
            Place::Direct(users) => *self.rng.pick(users).unwrap_or(&ME),
            Place::Channel { .. } => *self.rng.pick(&USERS).unwrap_or(&ME),
        };
        self.tick_clock();
        let id = self.server.next_message;
        self.server.next_message += 1;
        let mut flags = BTreeSet::new();
        if sender == ME {
            flags.insert("read".to_owned());
        } else if self.rng.chance(25) {
            flags.insert("mentioned".to_owned());
        }
        let widget = match self.rng.below(100) {
            0..15 => Some(WidgetKind::Poll),
            15..25 => Some(WidgetKind::Todo),
            _ => None,
        };
        let mut submessages = Vec::new();
        let widget_keys = match widget {
            Some(kind) => {
                submessages.push(SubmessageDto {
                    id: self.server.next_submessage,
                    message_id: id,
                    sender_id: sender,
                    msg_type: "widget".to_owned(),
                    content: Self::widget_content(kind, id),
                });
                self.server.next_submessage += 1;
                match kind {
                    WidgetKind::Poll => vec!["canned,0".to_owned(), "canned,1".to_owned()],
                    WidgetKind::Todo => vec!["0,canned".to_owned()],
                }
            }
            None => Vec::new(),
        };
        let html = match widget {
            Some(WidgetKind::Poll) => format!("<p>/poll Q{id}</p>"),
            Some(WidgetKind::Todo) => format!("<p>/todo T{id}</p>"),
            None => format!("<p>message <strong>{id}</strong> v0</p>"),
        };
        let m = SrvMessage {
            id,
            sender_id: sender,
            place: place.clone(),
            html,
            timestamp: self.server.clock_s,
            last_edit: None,
            flags,
            reactions: BTreeSet::new(),
            submessages,
            widget,
            widget_keys,
            votes: BTreeSet::new(),
            widget_counter: 0,
        };
        let event = ZulipEvent::Message {
            message: self.server.dto(&m, false),
            flags: m.flags.iter().cloned().collect(),
            local_message_id: None,
        };
        self.note(format!(
            "message {id} from {sender} in {place:?} flags {:?} widget {widget:?}",
            m.flags
        ));
        self.server.messages.insert(id, m);
        self.deliver(event);
    }

    fn edit(&mut self) {
        let Some(id) = self.random_visible() else {
            return;
        };
        self.tick_clock();
        let rendering_only = self.rng.chance(33);
        let mention = self.rng.chance(30);
        let now = self.server.clock_s;
        let Some(m) = self.server.messages.get_mut(&id) else {
            return;
        };
        m.html = if rendering_only {
            format!("{}<p>re-rendered</p>", m.html)
        } else {
            format!("<p>message {id} edited at <em>{now}</em></p>")
        };
        if !rendering_only {
            m.last_edit = Some(now);
        }
        if mention && m.sender_id != ME {
            m.flags.insert("mentioned".to_owned());
        }
        let event = ZulipEvent::UpdateMessage {
            message_id: Some(id),
            message_ids: vec![id],
            rendering_only,
            stream_id: m.place.stream_id(),
            new_stream_id: None,
            orig_subject: None,
            subject: None,
            rendered_content: Some(m.html.clone()),
            flags: Some(m.flags.iter().cloned().collect()),
            edit_timestamp: Some(now),
        };
        self.note(format!(
            "edit {id} rendering_only {rendering_only} mention {mention}"
        ));
        self.deliver(event);
    }

    /// Moves one message, it and later ones, or its whole Topic, to another Topic and maybe
    /// another Channel.
    fn move_messages(&mut self, change_channel: bool) {
        let channel_msgs: Vec<u64> = self
            .server
            .visible_ids()
            .into_iter()
            .filter(|id| {
                self.server
                    .messages
                    .get(id)
                    .is_some_and(|m| m.place.stream_id().is_some())
            })
            .collect();
        let Some(&anchor) = self.rng.pick(&channel_msgs) else {
            return;
        };
        let Some(Place::Channel { stream_id, topic }) =
            self.server.messages.get(&anchor).map(|m| m.place.clone())
        else {
            return;
        };
        let mode = self.rng.below(3);
        let ids: Vec<u64> = self
            .server
            .messages
            .values()
            .filter(|m| {
                matches!(&m.place, Place::Channel { stream_id: s, topic: t } if *s == stream_id && *t == topic)
            })
            .map(|m| m.id)
            .filter(|id| match mode {
                0 => *id == anchor,
                1 => *id >= anchor,
                _ => true,
            })
            .collect();
        let new_stream = if change_channel {
            let others: Vec<u64> = self
                .server
                .subscribed()
                .into_iter()
                .filter(|c| *c != stream_id)
                .collect();
            let Some(&c) = self.rng.pick(&others) else {
                return;
            };
            Some(c)
        } else {
            None
        };
        let rename = !change_channel || self.rng.chance(50);
        let new_topic = if rename {
            let others: Vec<&str> = TOPICS.iter().copied().filter(|t| *t != topic).collect();
            let Some(t) = self.rng.pick(&others) else {
                return;
            };
            Some((*t).to_owned())
        } else {
            None
        };
        let target = Place::Channel {
            stream_id: new_stream.unwrap_or(stream_id),
            topic: new_topic.clone().unwrap_or_else(|| topic.clone()),
        };
        self.move_ids(ids, anchor, target);
    }

    /// Moves `ids`, which share a Topic, to `target`. The event names `anchor`.
    fn move_ids(&mut self, ids: Vec<u64>, anchor: u64, target: Place) {
        let Some(Place::Channel { stream_id, topic }) =
            self.server.messages.get(&anchor).map(|m| m.place.clone())
        else {
            return;
        };
        let Place::Channel {
            stream_id: to_stream,
            topic: to_topic,
        } = target.clone()
        else {
            return;
        };
        let new_stream = (to_stream != stream_id).then_some(to_stream);
        let new_topic = (to_topic != topic).then_some(to_topic);
        if self.deep && target.is_deep() {
            // The client fetches the newest page after a move. It cannot learn that an older
            // message has joined the part of the Topic it shows.
            let conv = target.conversation();
            let recent: Vec<u64> = self.server.in_conversation(&conv).map(|m| m.id).collect();
            let oldest = recent.len().saturating_sub(MAX_PER_CONVERSATION);
            if recent
                .get(oldest)
                .is_some_and(|min| ids.iter().any(|id| id < min))
            {
                return;
            }
        } else if self.server.count_in(&target) + ids.len() > MAX_PER_CONVERSATION {
            return;
        }
        self.tick_clock();
        for id in &ids {
            if let Some(m) = self.server.messages.get_mut(id) {
                m.place = target.clone();
            }
        }
        let flags = self
            .server
            .messages
            .get(&anchor)
            .map(|m| m.flags.iter().cloned().collect());
        let event = ZulipEvent::UpdateMessage {
            message_id: Some(anchor),
            message_ids: ids.clone(),
            rendering_only: false,
            stream_id: Some(stream_id),
            new_stream_id: new_stream,
            orig_subject: Some(topic),
            subject: new_topic,
            rendered_content: None,
            flags,
            edit_timestamp: Some(self.server.clock_s),
        };
        self.note(format!("move {ids:?} to {target:?}"));
        self.deliver(event);
    }

    fn delete(&mut self, prefer: Option<&ConversationKey>) {
        let candidates: Vec<u64> = match prefer {
            Some(conv) => self
                .server
                .messages
                .values()
                .filter(|m| &m.place.conversation() == conv)
                .map(|m| m.id)
                .collect(),
            None => Vec::new(),
        };
        let Some(id) = self
            .rng
            .pick(&candidates)
            .copied()
            .or_else(|| self.random_visible())
        else {
            return;
        };
        let Some(place) = self.server.messages.get(&id).map(|m| m.place.clone()) else {
            return;
        };
        let bulk = matches!(place, Place::Channel { .. }) && self.rng.chance(30);
        let ids: Vec<u64> = if bulk {
            self.server
                .messages
                .values()
                .filter(|m| m.place == place && m.id >= id)
                .map(|m| m.id)
                .take(3)
                .collect()
        } else {
            vec![id]
        };
        for id in &ids {
            self.server.messages.remove(id);
        }
        let (message_type, stream_id, topic) = match &place {
            Place::Channel { stream_id, topic } => {
                ("stream", Some(*stream_id), Some(topic.clone()))
            }
            Place::Direct(_) => ("private", None, None),
        };
        self.note(format!("delete {ids:?} in {place:?}"));
        self.deliver(ZulipEvent::DeleteMessage {
            message_ids: ids,
            message_id: None,
            message_type: Some(message_type.to_owned()),
            stream_id,
            topic,
        });
    }

    fn reaction(&mut self) {
        let Some(id) = self.random_visible() else {
            return;
        };
        let Some(&(kind, code, name)) = self.rng.pick(&EMOJI) else {
            return;
        };
        let user = *self.rng.pick(&USERS).unwrap_or(&ME);
        let key = (kind.to_owned(), code.to_owned(), name.to_owned(), user);
        let Some(m) = self.server.messages.get_mut(&id) else {
            return;
        };
        let op = if m.reactions.contains(&key) {
            m.reactions.remove(&key);
            "remove"
        } else {
            m.reactions.insert(key);
            "add"
        };
        self.note(format!("reaction {op} {code} by {user} on {id}"));
        self.deliver(ZulipEvent::Reaction {
            op: op.to_owned(),
            message_id: id,
            user_id: user,
            emoji_name: name.to_owned(),
            emoji_code: code.to_owned(),
            reaction_type: kind.to_owned(),
        });
    }

    fn submessage(&mut self) {
        let widgets: Vec<u64> = self
            .server
            .visible_ids()
            .into_iter()
            .filter(|id| {
                self.server
                    .messages
                    .get(id)
                    .is_some_and(|m| m.widget.is_some())
            })
            .collect();
        let Some(&id) = self.rng.pick(&widgets) else {
            return;
        };
        let sender = *self.rng.pick(&USERS).unwrap_or(&ME);
        let add_new = self.rng.chance(35);
        let pick = self.rng.next();
        let sub_id = self.server.next_submessage;
        let Some(m) = self.server.messages.get_mut(&id) else {
            return;
        };
        let content = match (m.widget, add_new) {
            (Some(WidgetKind::Poll), true) => {
                m.widget_counter += 1;
                let idx = m.widget_counter;
                m.widget_keys.push(format!("{sender},{idx}"));
                format!(r#"{{"type":"new_option","idx":{idx},"option":"o{id}-{sub_id}"}}"#)
            }
            (Some(WidgetKind::Poll), false) => {
                let len = m.widget_keys.len() as u64;
                let Some(key) = m
                    .widget_keys
                    .get(usize::try_from(pick % len.max(1)).unwrap_or(0))
                    .cloned()
                else {
                    return;
                };
                let vote = if m.votes.remove(&(key.clone(), sender)) {
                    -1
                } else {
                    m.votes.insert((key.clone(), sender));
                    1
                };
                format!(r#"{{"type":"vote","key":"{key}","vote":{vote}}}"#)
            }
            (Some(WidgetKind::Todo), true) => {
                m.widget_counter += 1;
                let idx = m.widget_counter;
                m.widget_keys.push(format!("{idx},{sender}"));
                format!(r#"{{"type":"new_task","key":{idx},"task":"t{id}-{sub_id}","desc":"d"}}"#)
            }
            (Some(WidgetKind::Todo), false) => {
                let len = m.widget_keys.len() as u64;
                let Some(key) = m
                    .widget_keys
                    .get(usize::try_from(pick % len.max(1)).unwrap_or(0))
                    .cloned()
                else {
                    return;
                };
                format!(r#"{{"type":"strike","key":"{key}"}}"#)
            }
            (None, _) => return,
        };
        let sub = SubmessageDto {
            id: sub_id,
            message_id: id,
            sender_id: sender,
            msg_type: "widget".to_owned(),
            content: content.clone(),
        };
        m.submessages.push(sub);
        self.server.next_submessage += 1;
        self.note(format!("submessage {sub_id} on {id}: {content}"));
        self.deliver(ZulipEvent::Submessage {
            message_id: id,
            sender_id: sender,
            submessage_id: sub_id,
            msg_type: "widget".to_owned(),
            content,
        });
    }

    fn detail(&self, m: &SrvMessage) -> FlagMessageDetail {
        let (message_type, stream_id, topic, user_ids) = match &m.place {
            Place::Channel { stream_id, topic } => (
                if m.id.is_multiple_of(2) {
                    "stream"
                } else {
                    "channel"
                },
                Some(*stream_id),
                Some(topic.clone()),
                Vec::new(),
            ),
            Place::Direct(users) => (
                if m.id.is_multiple_of(2) {
                    "private"
                } else {
                    "direct"
                },
                None,
                None,
                users.iter().copied().filter(|u| *u != ME).collect(),
            ),
        };
        FlagMessageDetail {
            message_type: message_type.to_owned(),
            mentioned: m.has("mentioned"),
            stream_id,
            topic,
            user_ids,
        }
    }

    fn flags_event(
        &mut self,
        op: FlagOp,
        flag: &str,
        messages: Vec<u64>,
        all: bool,
        message_details: BTreeMap<String, FlagMessageDetail>,
    ) {
        self.note(format!(
            "flags {op:?} {flag} {messages:?} all {all} details {:?}",
            message_details.keys().collect::<Vec<_>>()
        ));
        self.deliver(ZulipEvent::UpdateMessageFlags {
            op,
            flag: flag.to_owned(),
            messages,
            all,
            message_details,
        });
    }

    fn read_flags(&mut self) {
        let roll = self.rng.below(100);
        if roll < 15 {
            for m in self.server.messages.values_mut() {
                m.flags.insert("read".to_owned());
            }
            self.flags_event(FlagOp::Add, "read", Vec::new(), true, BTreeMap::new());
            return;
        }
        let mark_read = roll < 55;
        let mut ids: Vec<u64> = self
            .server
            .visible_ids()
            .into_iter()
            .filter(|id| {
                self.server
                    .messages
                    .get(id)
                    .is_some_and(|m| m.has("read") != mark_read)
            })
            .collect();
        let keep = 1 + self.rng.index(3);
        while ids.len() > keep {
            let i = self.rng.index(ids.len());
            ids.remove(i);
        }
        if ids.is_empty() {
            return;
        }
        let mut details = BTreeMap::new();
        for id in &ids {
            // A window that still waits for its resync can show a message where it no longer is.
            let window = &self.acct().messages;
            let in_window = window.contains(MessageId(*id)) && !window.is_awaiting_resync();
            let omit = in_window && self.rng.chance(30);
            let Some(m) = self.server.messages.get_mut(id) else {
                continue;
            };
            if mark_read {
                m.flags.insert("read".to_owned());
            } else {
                m.flags.remove("read");
            }
            if !mark_read && !omit {
                let m = m.clone();
                details.insert(id.to_string(), self.detail(&m));
            }
        }
        let op = if mark_read {
            FlagOp::Add
        } else {
            FlagOp::Remove
        };
        self.flags_event(op, "read", ids, false, details);
    }

    fn starred(&mut self) {
        let Some(id) = self.random_visible() else {
            return;
        };
        let Some(m) = self.server.messages.get_mut(&id) else {
            return;
        };
        let op = if m.flags.remove("starred") {
            FlagOp::Remove
        } else {
            m.flags.insert("starred".to_owned());
            FlagOp::Add
        };
        self.flags_event(op, "starred", vec![id], false, BTreeMap::new());
    }

    fn mark_conversation_read(&mut self) {
        let Some(conv) = self.acct().active_conversation.clone() else {
            return;
        };
        self.note(format!("ui mark read {conv:?}"));
        let fx = reduce(
            &mut self.state,
            ModelInput::Ui(UiAction::MarkConversationRead(conv)),
        );
        for effect in fx {
            if let Effect::Request {
                request:
                    AccountRequest::MarkFlags {
                        message_ids,
                        op: FlagOp::Add,
                        flag,
                    },
                ..
            } = effect
                && flag == "read"
            {
                let ids: Vec<u64> = message_ids.iter().map(|m| m.0).collect();
                for id in &ids {
                    if let Some(m) = self.server.messages.get_mut(id) {
                        m.flags.insert("read".to_owned());
                    }
                }
                self.flags_event(FlagOp::Add, "read", ids, false, BTreeMap::new());
            }
        }
    }

    fn user_topic(&mut self) {
        let channels = self.server.subscribed();
        let Some(&stream_id) = self.rng.pick(&channels) else {
            return;
        };
        let Some(&topic) = self.rng.pick(&TOPICS) else {
            return;
        };
        let policy = u8::try_from(self.rng.below(4)).unwrap_or(0);
        self.tick_clock();
        let key = (stream_id, topic.to_owned());
        if policy == 0 {
            self.server.user_topics.remove(&key);
        } else {
            self.server.user_topics.insert(key, policy);
        }
        self.note(format!("user_topic {stream_id}/{topic} policy {policy}"));
        self.deliver(ZulipEvent::UserTopic(UserTopicDto {
            stream_id,
            topic_name: topic.to_owned(),
            last_updated: self.server.clock_s,
            visibility_policy: policy,
        }));
    }

    fn subscription_event(
        &mut self,
        op: &str,
        stream_id: Option<u64>,
        property: Option<&str>,
        value: Option<Value>,
        subscriptions: Vec<SubscriptionDto>,
    ) {
        self.note(format!(
            "subscription {op} {stream_id:?} {property:?} {value:?} {:?}",
            subscriptions
                .iter()
                .map(|s| s.stream_id)
                .collect::<Vec<_>>()
        ));
        self.deliver(ZulipEvent::Subscription {
            op: op.to_owned(),
            stream_id,
            property: property.map(str::to_owned),
            value,
            subscriptions,
            rest: Map::new(),
        });
    }

    fn subscribe(&mut self) {
        let id = self.server.next_channel;
        self.server.next_channel += 1;
        let channel = SrvChannel {
            name: format!("channel-{id}"),
            subscribed: true,
            muted: self.rng.chance(30),
            pinned: self.rng.chance(30),
            color: format!("#{:06x}", self.rng.below(0xff_ffff)),
        };
        let dto = self.server.subscription_dto(id, &channel);
        self.server.channels.insert(id, channel);
        self.subscription_event("add", None, None, None, vec![dto]);
    }

    fn unsubscribe(&mut self) {
        let active = match &self.acct().active_conversation {
            Some(ConversationKey::ChannelTopic { channel_id, .. }) => Some(channel_id.0),
            _ => None,
        };
        let channels: Vec<u64> = self
            .server
            .subscribed()
            .into_iter()
            .filter(|c| Some(*c) != active && !(self.deep && *c == DEEP.0))
            .collect();
        if channels.len() < 2 {
            return;
        }
        let Some(&id) = self.rng.pick(&channels) else {
            return;
        };
        let Some(c) = self.server.channels.get_mut(&id) else {
            return;
        };
        c.subscribed = false;
        let dto = SubscriptionDto {
            stream_id: id,
            name: c.name.clone(),
            is_muted: false,
            pin_to_top: false,
            color: None,
            is_archived: false,
            description: String::new(),
            invite_only: false,
        };
        let by_list = self.rng.chance(70);
        if by_list {
            self.subscription_event("remove", None, None, None, vec![dto]);
        } else {
            self.subscription_event("remove", Some(id), None, None, Vec::new());
        }
    }

    fn update_subscription(&mut self) {
        let channels = self.server.subscribed();
        let Some(&id) = self.rng.pick(&channels) else {
            return;
        };
        let roll = self.rng.below(5);
        let color = format!("#{:06x}", self.rng.below(0xff_ffff));
        let Some(c) = self.server.channels.get_mut(&id) else {
            return;
        };
        let (property, value) = match roll {
            0 => {
                c.muted = !c.muted;
                ("is_muted", Value::Bool(c.muted))
            }
            1 => {
                c.muted = !c.muted;
                ("in_home_view", Value::Bool(!c.muted))
            }
            2 => {
                c.pinned = !c.pinned;
                ("pin_to_top", Value::Bool(c.pinned))
            }
            3 => {
                c.color = color;
                ("color", Value::String(c.color.clone()))
            }
            _ => {
                c.name = format!("{}-renamed", c.name);
                ("name", Value::String(c.name.clone()))
            }
        };
        self.subscription_event("update", Some(id), Some(property), Some(value), Vec::new());
    }

    fn typing_event(&mut self) {
        let sender = *self.rng.pick(&USERS).unwrap_or(&ME);
        let op = if self.rng.chance(70) { "start" } else { "stop" };
        let Some(place) = self.random_place() else {
            return;
        };
        let event = match &place {
            Place::Channel { stream_id, topic } => ZulipEvent::Typing {
                op: op.to_owned(),
                message_type: Some(
                    if self.rng.chance(50) {
                        "stream"
                    } else {
                        "channel"
                    }
                    .to_owned(),
                ),
                stream_id: Some(*stream_id),
                topic: Some(topic.clone()),
                sender: Some(TypingUserDto { user_id: sender }),
                recipients: Vec::new(),
                rest: Map::new(),
            },
            Place::Direct(users) => {
                if !users.contains(&sender) {
                    return;
                }
                ZulipEvent::Typing {
                    op: op.to_owned(),
                    message_type: Some(
                        if self.rng.chance(50) {
                            "direct"
                        } else {
                            "private"
                        }
                        .to_owned(),
                    ),
                    stream_id: None,
                    topic: None,
                    sender: Some(TypingUserDto { user_id: sender }),
                    recipients: users
                        .iter()
                        .map(|u| TypingUserDto { user_id: *u })
                        .collect(),
                    rest: Map::new(),
                }
            }
        };
        self.note(format!("typing {op} by {sender} in {place:?}"));
        self.deliver(event);
    }

    /// Turns the user's own presence on or off, or changes a setting Piluz does not read.
    fn user_settings(&mut self) {
        let (property, value) = if self.rng.chance(80) {
            let on = !self.server.presence_enabled.unwrap_or(true);
            self.server.presence_enabled = Some(on);
            ("presence_enabled", on)
        } else {
            ("enter_sends", self.rng.chance(50))
        };
        self.note(format!("user_settings {property} {value}"));
        self.deliver(ZulipEvent::UserSettings(RawEvent {
            op: Some("update".to_owned()),
            fields: Map::from_iter([
                ("property".to_owned(), Value::from(property)),
                ("value".to_owned(), Value::Bool(value)),
            ]),
        }));
    }

    fn tick(&mut self) {
        let soonest = self.typing.values().flat_map(|u| u.values()).min().copied();
        // Sometimes land exactly on an expiry to pin down the boundary.
        let now = match soonest {
            Some(at) if self.rng.chance(30) => at.max(self.state.now_ms),
            _ => self.state.now_ms + self.rng.below(20_000),
        };
        self.note(format!("tick {now}"));
        for users in self.typing.values_mut() {
            users.retain(|_, expires| *expires > now);
        }
        self.typing.retain(|_, users| !users.is_empty());
        self.input(ModelInput::Tick {
            now_ms: now,
            unix_secs: 0,
        });
    }

    /// Deletes every message the window shows.
    fn delete_window(&mut self) {
        let ids: Vec<u64> = self.acct().messages.iter().map(|m| m.id.0).collect();
        let Some(place) = ids
            .first()
            .and_then(|id| self.server.messages.get(id))
            .map(|m| m.place.clone())
        else {
            return;
        };
        for id in &ids {
            self.server.messages.remove(id);
        }
        self.note(format!("delete the window, {} messages", ids.len()));
        self.deliver(ZulipEvent::DeleteMessage {
            message_ids: ids,
            message_id: None,
            message_type: Some("stream".to_owned()),
            stream_id: place.stream_id(),
            topic: None,
        });
    }

    /// One server-side change, delivered live if online.
    fn server_op(&mut self) {
        match self.rng.below(100) {
            0..22 => self.new_message(None),
            22..32 => self.edit(),
            32..37 => self.move_messages(false),
            37..41 => self.move_messages(true),
            41..47 => self.delete(None),
            47..56 => self.reaction(),
            56..64 => self.submessage(),
            64..72 => self.read_flags(),
            72..76 => self.starred(),
            76..80 => self.user_topic(),
            80..82 => self.subscribe(),
            82..84 => self.unsubscribe(),
            84..88 => self.update_subscription(),
            88..94 => self.typing_event(),
            94..97 => self.user_settings(),
            _ => self.tick(),
        }
    }

    /// Events are lost while the server changes; then the queue is re-registered and the
    /// history page is answered from a snapshot taken before a few more live changes.
    fn outage(&mut self) {
        self.note("outage begins".to_owned());
        self.online = false;
        let missed = 1 + self.rng.below(6);
        for _ in 0..missed {
            self.server_op();
        }
        self.online = true;
        let held = self.queue_reset(false, true);
        let active = self.acct().active_conversation.clone();
        let live = self.rng.below(6);
        for _ in 0..live {
            let prefer = active.clone().filter(|_| self.rng.chance(60));
            match self.rng.below(10) {
                0..4 => {
                    let place = prefer.as_ref().map(place_of);
                    self.new_message(place);
                }
                4..6 => self.delete(prefer.as_ref()),
                // Edits, reactions, votes, and flags on messages of the page in flight.
                _ => self.server_op(),
            }
        }
        for h in held {
            self.note(format!("stale history for {:?}", h.conversation));
            self.input(h.into_input());
        }
        self.note("outage ends".to_owned());
    }

    fn step(&mut self) {
        if self.rng.chance(if self.deep { 40 } else { 5 }) {
            match self.rng.below(100) {
                0..45 => self.page_back(false),
                45..98 => self.page_back(true),
                _ if self.deep => self.delete_window(),
                _ => {}
            }
            return;
        }
        match self.rng.below(100) {
            0..80 => self.server_op(),
            80..86 => {
                let conv = self.random_conversation();
                self.open(conv);
            }
            86..90 => self.mark_conversation_read(),
            90..92 => self.tick(),
            92..94 => {
                // No event is missing, so nothing is fetched again except Topic lists.
                self.queue_reset(true, false);
            }
            _ => self.outage(),
        }
    }

    fn check(&self, step: usize) {
        let ev = self.acct();
        let fresh_state =
            fresh_client(&self.server, &self.account, ev.active_conversation.as_ref());
        let fresh = first(&fresh_state);
        if let Err(why) = compare(ev, fresh, &self.server, self.deep) {
            self.fail(step, &why);
        }
        if let Err(why) = compare_window(ev, &self.server, step.is_multiple_of(10)) {
            self.fail(step, &why);
        }
        let expected: BTreeMap<ConversationKey, Vec<(UserId, u64)>> = self
            .typing
            .iter()
            .map(|(conv, users)| {
                (
                    conv.clone(),
                    users.iter().map(|(u, e)| (UserId(*u), *e)).collect(),
                )
            })
            .collect();
        let actual: BTreeMap<ConversationKey, Vec<(UserId, u64)>> = ev
            .typing
            .iter()
            .map(|(conv, entries)| {
                (
                    conv.clone(),
                    entries
                        .iter()
                        .map(|e| (e.user_id, e.expires_at_ms))
                        .collect(),
                )
            })
            .collect();
        if expected != actual {
            self.fail(
                step,
                &format!("typing differs\n  expected: {expected:?}\n  actual:   {actual:?}"),
            );
        }
        for conv in expected.keys() {
            let typers = ev.active_typers(conv);
            if typers.windows(2).any(|w| w[0] >= w[1]) {
                self.fail(step, &format!("typers not sorted: {typers:?}"));
            }
        }
    }
}

fn place_of(conv: &ConversationKey) -> Place {
    match conv {
        ConversationKey::ChannelTopic { channel_id, topic } => Place::Channel {
            stream_id: channel_id.0,
            topic: topic.clone(),
        },
        ConversationKey::DirectMessage(users) => Place::Direct(users.iter().map(|u| u.0).collect()),
    }
}

fn run_trial(seed: u64, deep: bool) {
    let mut trial = Trial::new(seed, deep);
    trial.check(0);
    for step in 1..=OPS {
        trial.step();
        trial.check(step);
    }
}

fn run_trials(default: u64, deep: bool) {
    let var = |name| std::env::var(name).ok().and_then(|s| s.parse().ok());
    if let Some(seed) = var("RESYNC_SEED") {
        run_trial(seed, deep);
        return;
    }
    for trial in 0..var("RESYNC_TRIALS").unwrap_or(default) {
        run_trial(
            0x5EED_0000_0000_0000 ^ trial.wrapping_mul(0x9E37_79B9),
            deep,
        );
    }
}

#[test]
fn event_driven_state_matches_a_fresh_resync() {
    run_trials(TRIALS, false);
}

#[test]
fn a_window_that_outgrows_its_capacity_has_no_holes() {
    run_trials(DEEP_TRIALS, true);
}
