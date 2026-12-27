//! Writes to the cached sidebar tables, one row or all of them.

use rusqlite::{Connection, params};
use zmodel::{
    ChannelId, ChannelSummary, CustomEmoji, TopicSummary, UserId, UserSummary, VisibilityPolicy,
};

use crate::{CachedDmConversation, SidebarSnapshot, StoreError};

/// One queued change to the cached sidebar state. Has no `Debug`, since it holds names.
#[cfg_attr(test, derive(Clone))]
pub(crate) enum SidebarWrite {
    Snapshot(Box<SidebarSnapshot>),
    UpsertUser(UserSummary),
    RemoveUser(UserId),
    UpsertChannel(ChannelSummary),
    /// The writer's queue adds a [`RemoveTopics`](Self::RemoveTopics) for the same Channel.
    RemoveChannel(ChannelId),
    /// Removes a Channel's Topic list.
    RemoveTopics(ChannelId),
    /// Replaces a Channel's Topic list without rewriting other sidebar tables.
    ReplaceChannelTopics(ChannelId, Vec<TopicSummary>),
    UpsertTopic(ChannelId, TopicSummary),
    UpsertDm(CachedDmConversation),
    SetTopicPolicy(ChannelId, String, VisibilityPolicy),
    UpsertCustomEmoji(CustomEmoji),
}

impl SidebarWrite {
    pub(crate) fn apply(&self, conn: &Connection) -> Result<(), StoreError> {
        match self {
            Self::Snapshot(snapshot) => write_snapshot(conn, snapshot),
            Self::UpsertUser(user) => put_users(conn, std::slice::from_ref(user)),
            Self::RemoveUser(id) => {
                conn.prepare_cached("DELETE FROM users WHERE id = ?1")?
                    .execute(params![id.0 as i64])?;
                Ok(())
            }
            Self::UpsertChannel(channel) => put_channels(conn, std::slice::from_ref(channel)),
            Self::RemoveChannel(id) => {
                conn.prepare_cached("DELETE FROM channels WHERE id = ?1")?
                    .execute(params![id.0 as i64])?;
                Ok(())
            }
            Self::RemoveTopics(id) => {
                conn.prepare_cached("DELETE FROM topics WHERE channel_id = ?1")?
                    .execute(params![id.0 as i64])?;
                Ok(())
            }
            Self::ReplaceChannelTopics(channel, topics) => {
                conn.prepare_cached("DELETE FROM topics WHERE channel_id = ?1")?
                    .execute(params![channel.0 as i64])?;
                put_topics(conn, *channel, topics)
            }
            Self::UpsertTopic(channel, topic) => {
                put_topics(conn, *channel, std::slice::from_ref(topic))
            }
            Self::UpsertDm(dm) => put_dms(conn, std::slice::from_ref(dm)),
            Self::SetTopicPolicy(channel, topic, VisibilityPolicy::None) => {
                delete_topic_policies_matching(conn, *channel, &topic.to_lowercase())
            }
            Self::SetTopicPolicy(channel, topic, policy) => {
                put_topic_policy(conn, *channel, topic, *policy)
            }
            Self::UpsertCustomEmoji(emoji) => put_custom_emoji(conn, std::slice::from_ref(emoji)),
        }
    }
}

/// Replaces every sidebar table with `snapshot`. The caller holds the transaction.
pub(crate) fn write_snapshot(
    conn: &Connection,
    snapshot: &SidebarSnapshot,
) -> Result<(), StoreError> {
    let mut meta = conn.prepare_cached(
        "INSERT INTO account_meta (key, value) VALUES (?1, ?2)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
    )?;
    meta.execute(params!["realm_name", snapshot.realm_name])?;
    meta.execute(params!["feature_level", snapshot.feature_level.to_string()])?;
    match snapshot.user_id {
        Some(id) => meta.execute(params!["user_id", id.0.to_string()])?,
        None => conn.execute("DELETE FROM account_meta WHERE key = 'user_id'", [])?,
    };
    for table in [
        "users",
        "channels",
        "topics",
        "user_topics",
        "dm_conversations",
        "custom_emoji",
    ] {
        conn.execute(&format!("DELETE FROM {table}"), [])?;
    }
    put_users(conn, &snapshot.users)?;
    put_channels(conn, &snapshot.channels)?;
    for (channel, topics) in &snapshot.topics {
        put_topics(conn, *channel, topics)?;
    }
    for (channel, topic, policy) in &snapshot.user_topics {
        put_topic_policy(conn, *channel, topic, *policy)?;
    }
    put_dms(conn, &snapshot.dm_conversations)?;
    put_custom_emoji(conn, &snapshot.custom_emoji)
}

fn put_users(conn: &Connection, users: &[UserSummary]) -> Result<(), StoreError> {
    let mut stmt = conn.prepare_cached(
        "INSERT OR REPLACE INTO users (id, full_name, is_bot, is_active) VALUES (?1, ?2, ?3, ?4)",
    )?;
    for u in users {
        stmt.execute(params![u.id.0 as i64, u.full_name, u.is_bot, u.is_active])?;
    }
    Ok(())
}

fn put_channels(conn: &Connection, channels: &[ChannelSummary]) -> Result<(), StoreError> {
    let mut stmt = conn.prepare_cached(
        "INSERT OR REPLACE INTO channels (id, name, subscribed, muted, pinned, color)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    for c in channels {
        stmt.execute(params![
            c.id.0 as i64,
            c.name,
            c.subscribed,
            c.muted,
            c.pinned,
            c.color
        ])?;
    }
    Ok(())
}

fn put_topics(
    conn: &Connection,
    channel: ChannelId,
    topics: &[TopicSummary],
) -> Result<(), StoreError> {
    let mut stmt = conn.prepare_cached(
        "INSERT OR REPLACE INTO topics (channel_id, name, max_message_id) VALUES (?1, ?2, ?3)",
    )?;
    for t in topics {
        stmt.execute(params![channel.0 as i64, t.name, t.max_message_id.0 as i64])?;
    }
    Ok(())
}

fn delete_topic_policies_matching(
    conn: &Connection,
    channel: ChannelId,
    topic_lower: &str,
) -> Result<(), StoreError> {
    let mut existing = Vec::new();
    {
        let mut stmt =
            conn.prepare_cached("SELECT topic_name FROM user_topics WHERE channel_id = ?1")?;
        let rows = stmt.query_map(params![channel.0 as i64], |r| r.get::<_, String>(0))?;
        for row in rows {
            let name = row?;
            if name.to_lowercase() == topic_lower {
                existing.push(name);
            }
        }
    }
    if !existing.is_empty() {
        let mut del = conn
            .prepare_cached("DELETE FROM user_topics WHERE channel_id = ?1 AND topic_name = ?2")?;
        for name in existing {
            del.execute(params![channel.0 as i64, name])?;
        }
    }
    Ok(())
}

fn put_topic_policy(
    conn: &Connection,
    channel: ChannelId,
    topic: &str,
    policy: VisibilityPolicy,
) -> Result<(), StoreError> {
    let lower = topic.to_lowercase();
    delete_topic_policies_matching(conn, channel, &lower)?;
    conn.prepare_cached(
        "INSERT OR REPLACE INTO user_topics (channel_id, topic_name, visibility_policy)
         VALUES (?1, ?2, ?3)",
    )?
    .execute(params![channel.0 as i64, lower, policy.as_api()])?;
    Ok(())
}

fn put_dms(conn: &Connection, dms: &[CachedDmConversation]) -> Result<(), StoreError> {
    let mut stmt = conn.prepare_cached(
        "INSERT OR REPLACE INTO dm_conversations (user_ids, max_message_id) VALUES (?1, ?2)",
    )?;
    for dm in dms {
        // The sorted, deduplicated list is the row's key.
        let mut ids = dm.user_ids.clone();
        ids.sort();
        ids.dedup();
        stmt.execute(params![
            serde_json::to_string(&ids)?,
            dm.max_message_id.0 as i64
        ])?;
    }
    Ok(())
}

fn put_custom_emoji(conn: &Connection, emoji: &[CustomEmoji]) -> Result<(), StoreError> {
    let mut stmt = conn.prepare_cached(
        "INSERT OR REPLACE INTO custom_emoji (id, name, source_url, deactivated)
         VALUES (?1, ?2, ?3, ?4)",
    )?;
    for e in emoji {
        stmt.execute(params![e.id, e.name, e.source_url, e.deactivated])?;
    }
    Ok(())
}
