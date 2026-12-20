//! The UI projection of the model.

use zmodel::{
    AccountId, AppState, ChannelId, ConnectionState, ConversationKey, MessageId, UiAction,
};
use zrender::RenderDoc;

/// One Organization tile in the left rail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrgRailItem {
    pub account_id: AccountId,
    pub initials: String,
    pub name: String,
    pub active: bool,
    pub unread: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopicRow {
    pub name: String,
    pub unread: usize,
    pub muted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelRow {
    pub id: ChannelId,
    pub name: String,
    pub unread: usize,
    pub muted: bool,
    pub topics: Vec<TopicRow>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DmRow {
    pub key: ConversationKey,
    pub label: String,
    pub unread: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SidebarView {
    pub organization_name: String,
    pub channels: Vec<ChannelRow>,
    pub direct_messages: Vec<DmRow>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageRow {
    pub id: MessageId,
    pub sender: String,
    pub timestamp: i64,
    pub body: RenderDoc,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConversationView {
    pub key: Option<ConversationKey>,
    pub title: String,
    pub messages: Vec<MessageRow>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatusView {
    pub connection: ConnectionState,
    pub has_accounts: bool,
    pub total_unread: usize,
}

impl StatusView {
    pub fn label(&self) -> String {
        if !self.has_accounts {
            return "Offline · no Organization added".to_owned();
        }
        match self.connection {
            ConnectionState::Offline => "Offline · showing saved messages".to_owned(),
            ConnectionState::Connecting => "Connecting…".to_owned(),
            ConnectionState::Connected => "Connected".to_owned(),
            ConnectionState::Backoff { retry_in_ms, .. } => {
                format!(
                    "Reconnecting in {} s · showing saved messages",
                    retry_in_ms.div_ceil(1000)
                )
            }
        }
    }
}

/// Everything the views draw, derived from [`AppState`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ZuneViewState {
    pub organizations: Vec<OrgRailItem>,
    pub sidebar: SidebarView,
    pub conversation: ConversationView,
    pub status: StatusView,
    /// Intents raised by handlers since `app` last drained them.
    pub pending_actions: Vec<UiAction>,
}

fn initials(name: &str) -> String {
    let letters: String = name
        .split_whitespace()
        .filter_map(|w| w.chars().next())
        .take(2)
        .flat_map(char::to_uppercase)
        .collect();
    if letters.is_empty() {
        "?".to_owned()
    } else {
        letters
    }
}

impl ZuneViewState {
    pub fn from_app_state(app: &AppState) -> Self {
        let organizations = app
            .accounts
            .iter()
            .map(|a| {
                let name = if a.realm_name.is_empty() {
                    a.realm_url.clone()
                } else {
                    a.realm_name.clone()
                };
                OrgRailItem {
                    account_id: a.id.clone(),
                    initials: initials(&name),
                    name,
                    active: app.active_account.as_ref() == Some(&a.id),
                    unread: a.unread.total_unread_count(),
                }
            })
            .collect();

        let mut view = Self {
            organizations,
            status: StatusView {
                connection: app.active().map(|a| a.connection).unwrap_or_default(),
                has_accounts: !app.accounts.is_empty(),
                total_unread: app.total_unread(),
            },
            ..Self::default()
        };

        let Some(acct) = app.active() else {
            return view;
        };
        view.sidebar.organization_name = acct.realm_name.clone();
        view.sidebar.channels = acct
            .channels
            .values()
            .filter(|c| c.subscribed)
            .map(|c| ChannelRow {
                id: c.id,
                name: c.name.clone(),
                unread: acct.unread.channel_unread_count(c.id),
                muted: c.muted,
                topics: acct
                    .topics
                    .get(&c.id)
                    .into_iter()
                    .flatten()
                    .take(5)
                    .map(|t| TopicRow {
                        name: t.name.clone(),
                        unread: acct.unread.topic_unread_count(c.id, &t.name),
                        muted: acct.unread.is_topic_muted(c.id, &t.name),
                    })
                    .collect(),
            })
            .collect();
        view.conversation.key = acct.active_conversation.clone();
        view.conversation.title = match &acct.active_conversation {
            Some(ConversationKey::ChannelTopic { channel_id, topic }) => {
                let channel = acct
                    .channels
                    .get(channel_id)
                    .map_or("unknown", |c| c.name.as_str());
                format!("#{channel} › {topic}")
            }
            Some(ConversationKey::DirectMessage(users)) => users
                .iter()
                .filter(|u| Some(**u) != acct.user_id)
                .map(|u| {
                    acct.users
                        .get(u)
                        .map_or("Unknown user", |s| s.full_name.as_str())
                })
                .collect::<Vec<_>>()
                .join(", "),
            None => String::new(),
        };
        view.conversation.messages = acct
            .messages
            .iter()
            .map(|m| MessageRow {
                id: m.id,
                sender: m.sender_name.clone(),
                timestamp: m.timestamp,
                body: m.body.clone(),
            })
            .collect();
        view
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zmodel::{AccountState, ChannelSummary};

    #[test]
    fn empty_app_state_projects_offline_skeleton() {
        let view = ZuneViewState::from_app_state(&AppState::default());
        assert!(view.organizations.is_empty());
        assert!(!view.status.has_accounts);
        assert_eq!(view.status.label(), "Offline · no Organization added");
    }

    #[test]
    fn projects_active_account_sidebar() {
        let id = AccountId("a1".to_owned());
        let mut acct = AccountState::new(id.clone(), "https://chat.zune.test/");
        acct.realm_name = "Zune Test".to_owned();
        acct.channels.insert(
            ChannelId(9),
            ChannelSummary {
                id: ChannelId(9),
                name: "general".to_owned(),
                subscribed: true,
                muted: false,
                pinned: false,
                color: None,
            },
        );
        let app = AppState {
            accounts: vec![acct],
            active_account: Some(id),
            now_ms: 0,
        };
        let view = ZuneViewState::from_app_state(&app);
        assert_eq!(view.organizations[0].initials, "ZT");
        assert!(view.organizations[0].active);
        assert_eq!(view.sidebar.channels[0].name, "general");
        assert_eq!(view.status.label(), "Offline · showing saved messages");
    }
}
