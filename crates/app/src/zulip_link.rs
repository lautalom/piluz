//! Links of the Zulip web app into an Organization, such as
//! `https://chat.example.com/#narrow/channel/9-design/topic/mockups/near/120`.

use url::Url;
use zmodel::{ChannelId, ConversationKey, MessageId, UserId};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ZulipLink {
    Channel(ChannelId),
    Conversation {
        conversation: ConversationKey,
        near: Option<MessageId>,
        /// The message of a permalink, which leads to the Topic if it was renamed.
        with: Option<MessageId>,
    },
}

/// What `url` names in the Organization at `realm_url`. `None` for a link elsewhere, and for a
/// narrow that Piluz has no view for, such as a search.
///
/// `self_id` is added to the participants of a Direct Message, which a link may leave out.
/// `channel_id` finds the Channel that a channel operand names.
pub(crate) fn parse(
    url: &Url,
    realm_url: &str,
    self_id: Option<UserId>,
    channel_id: impl Fn(&str) -> Option<ChannelId>,
) -> Option<ZulipLink> {
    let realm = Url::parse(realm_url).ok()?;
    let path = |u: &Url| u.path().trim_end_matches('/').to_owned();
    if url.origin() != realm.origin() || path(url) != path(&realm) || url.query().is_some() {
        return None;
    }
    let mut parts = url.fragment()?.strip_prefix("narrow/")?.split('/');
    let (mut channel, mut topic, mut users, mut near, mut with) = (None, None, None, None, None);
    while let Some(operator) = parts.next() {
        if operator.is_empty() {
            break;
        }
        let operand = parts.next()?;
        match operator {
            "channel" | "stream" => channel = Some(channel_id(operand)?),
            "topic" | "subject" => topic = Some(decode(operand)?),
            "dm" | "pm-with" => users = Some(user_ids(operand)?),
            "near" => near = Some(MessageId(operand.parse().ok()?)),
            "with" => with = Some(MessageId(operand.parse().ok()?)),
            _ => return None,
        }
    }
    let conversation = match (channel, topic, users) {
        (Some(channel), Some(topic), None) => ConversationKey::channel_topic(channel, topic),
        (Some(channel), None, None) if near.is_none() => return Some(ZulipLink::Channel(channel)),
        (None, None, Some(users)) => {
            ConversationKey::direct_message(users.into_iter().chain(self_id))
        }
        _ => return None,
    };
    Some(ZulipLink::Conversation {
        conversation,
        near,
        with,
    })
}

/// The Channel an operand names among `channels`: a name, as older links give it, or an ID with
/// or without the name after it. A name is looked for first, as one can start with digits.
pub(crate) fn find_channel<'a>(
    operand: &str,
    channels: impl Iterator<Item = (ChannelId, &'a str)> + Clone,
) -> Option<ChannelId> {
    // A slug with a plain "." in it does not decode, and can still start with the ID.
    let named = decode(operand).and_then(|name| channels.clone().find(|(_, n)| *n == name));
    let numbered = || {
        let id = ChannelId(leading_number(operand)?);
        channels.clone().find(|(other, _)| *other == id)
    };
    named.or_else(numbered).map(|(id, _)| id)
}

/// The ID that starts `operand`, as in `9-design`.
fn leading_number(operand: &str) -> Option<u64> {
    operand.split('-').next()?.parse().ok()
}

/// The users of an operand such as `11,12-group`.
fn user_ids(operand: &str) -> Option<Vec<UserId>> {
    let ids = operand.split('-').next()?;
    ids.split(',')
        .map(|id| id.parse().ok().map(UserId))
        .collect()
}

/// Undoes the web app's encoding of an operand: percent encoding with `.` in place of `%`.
fn decode(operand: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(operand.len());
    let mut rest = operand.bytes();
    while let Some(byte) = rest.next() {
        if matches!(byte, b'.' | b'%') {
            let high = char::from(rest.next()?).to_digit(16)?;
            let low = char::from(rest.next()?).to_digit(16)?;
            bytes.push(u8::try_from(high * 16 + low).ok()?);
        } else {
            bytes.push(byte);
        }
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const REALM: &str = "https://chat.example.test";

    fn parsed(link: &str) -> Option<ZulipLink> {
        let channels = [(ChannelId(9), "design"), (ChannelId(12), "2024-planning")];
        let find = |operand: &str| find_channel(operand, channels.into_iter());
        parse(&Url::parse(link).ok()?, REALM, Some(UserId(7)), find)
    }

    fn conversation(
        conversation: ConversationKey,
        near: Option<u64>,
        with: Option<u64>,
    ) -> Option<ZulipLink> {
        Some(ZulipLink::Conversation {
            conversation,
            near: near.map(MessageId),
            with: with.map(MessageId),
        })
    }

    #[test]
    fn reads_direct_message_links() {
        let pair = ConversationKey::direct_message([UserId(7), UserId(331485)]);
        for link in [
            "https://chat.example.test/#narrow/dm/7,331485-dm/near/273708791",
            "https://chat.example.test/#narrow/dm/331485-name/near/273708791",
        ] {
            assert_eq!(
                parsed(link),
                conversation(pair.clone(), Some(273708791), None)
            );
        }
    }

    #[test]
    fn reads_channel_and_topic_links() {
        let topic = ConversationKey::channel_topic(ChannelId(9), "Q3 plan? v1.2");
        let link = "https://chat.example.test/#narrow/channel/9-design/topic/Q3.20plan.3F.20v1.2E2";
        assert_eq!(parsed(link), conversation(topic.clone(), None, None));
        assert_eq!(
            parsed(&format!("{link}/with/5")),
            conversation(topic, None, Some(5))
        );
        assert_eq!(
            parsed("https://chat.example.test/#narrow/stream/9-design"),
            Some(ZulipLink::Channel(ChannelId(9)))
        );
    }

    #[test]
    fn reads_channels_by_name() {
        for (operand, id) in [
            ("design", 9),
            ("2024-planning", 12),
            ("9", 9),
            ("9-v1.0", 9),
        ] {
            assert_eq!(
                parsed(&format!(
                    "https://chat.example.test/#narrow/stream/{operand}"
                )),
                Some(ZulipLink::Channel(ChannelId(id))),
                "{operand}"
            );
        }
    }

    #[test]
    fn leaves_other_links_to_the_browser() {
        for link in [
            "https://other.example.test/#narrow/dm/1-dm/near/2",
            "http://chat.example.test/#narrow/dm/1-dm/near/2",
            "https://chat.example.test/help/#narrow/dm/1-dm",
            "https://chat.example.test/#narrow/search/word",
            "https://chat.example.test/#narrow/channel/9/near/2",
            "https://chat.example.test/#narrow/channel/404-gone",
            "https://chat.example.test/#settings",
            "https://chat.example.test/user_uploads/1/a.png",
        ] {
            assert_eq!(parsed(link), None, "{link}");
        }
    }
}
