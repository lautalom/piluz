//! Checks the committed fixtures under `fixtures/zulip-13.5/`.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;
use zapi::{EventsResponse, GetMessagesResponse, RegisterResponse, ServerSettings};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/zulip-13.5")
}

fn read(name: &str) -> String {
    fs::read_to_string(root().join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

macro_rules! parse {
    ($ty:ty, $name:expr) => {
        serde_json::from_str::<$ty>(&read($name)).unwrap_or_else(|e| panic!("{}: {e}", $name))
    };
}

#[test]
fn server_settings_fixture_deserializes() {
    let s = parse!(ServerSettings, "server_settings.json");
    assert!(s.zulip_feature_level >= zapi::MIN_FEATURE_LEVEL);
    assert!(s.zulip_version.starts_with("13.5"), "{}", s.zulip_version);
    assert!(s.email_auth_enabled);
}

#[test]
fn register_fixture_deserializes() {
    let r = parse!(RegisterResponse, "register.json");
    assert!(zapi::check_feature_level(r.zulip_feature_level).is_ok());
    assert!(r.user_id.is_some());
    assert!(r.realm_users.as_ref().is_some_and(|u| u.len() >= 2));
    assert!(
        r.subscriptions
            .as_ref()
            .is_some_and(|s| s.iter().any(|s| s.name == "zune-fixtures"))
    );
    assert!(r.unread_msgs.is_some());
}

#[test]
fn message_fixtures_deserialize() {
    let channel = parse!(GetMessagesResponse, "messages_channel.json");
    assert!(channel.messages.len() >= 10, "{}", channel.messages.len());
    assert!(channel.messages.iter().all(|m| m.is_channel_message()));
    assert!(channel.messages.iter().any(|m| !m.reactions.is_empty()));
    assert!(
        channel
            .messages
            .iter()
            .any(|m| m.last_edit_timestamp.is_some())
    );
    assert!(channel.messages.iter().any(|m| !m.submessages.is_empty()));
    let dm = parse!(GetMessagesResponse, "messages_dm.json");
    assert!(dm.messages.len() >= 2);
    assert!(dm.messages.iter().all(|m| !m.is_channel_message()));
}

#[test]
fn events_fixture_deserializes() {
    let e = parse!(EventsResponse, "events_sample.json");
    assert!(!e.events.is_empty());
    assert!(
        e.events
            .iter()
            .all(|ev| !matches!(ev.event, zapi::ZulipEvent::Unknown)),
        "an event fell back to Unknown"
    );
}

#[test]
fn channel_messages_cover_the_html_features() {
    let html: String = parse!(Value, "messages_channel.json")["messages"]
        .as_array()
        .map(|m| {
            m.iter()
                .filter_map(|m| m["content"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    for needle in [
        "<h1",
        "<table>",
        "<blockquote>",
        "data-code-language=\"Python\"",
        "data-code-language=\"Rust\"",
        "katex-display",
        "class=\"katex\"",
        "spoiler-block",
        "user-mention",
        "channel-wildcard-mention",
        "topic-mention",
        "class=\"stream\"",
        "class=\"stream-topic\"",
        "class=\"emoji emoji-1f604\"",
        "message_inline_image",
    ] {
        assert!(html.contains(needle), "no {needle} in recorded HTML");
    }
}

fn fixture_files() -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(root())
        .unwrap_or_else(|e| panic!("{e}"))
        .filter_map(Result::ok)
        .map(|e| e.path())
        .collect();
    files.sort();
    files
}

fn dev_secrets() -> Vec<String> {
    let env = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docker/zulip/.env.dev");
    let text = fs::read_to_string(env).unwrap_or_else(|e| panic!(".env.dev: {e}"));
    text.lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .filter_map(|l| l.split_once('='))
        .filter(|(k, _)| k.contains("PASSWORD") || k.contains("SECRET"))
        .map(|(_, v)| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .collect()
}

fn collect_keys(v: &Value, key: &str, out: &mut Vec<String>) {
    match v {
        Value::Object(m) => {
            for (k, v) in m {
                if k == key
                    && let Some(s) = v.as_str()
                {
                    out.push(s.to_owned());
                }
                collect_keys(v, key, out);
            }
        }
        Value::Array(a) => a.iter().for_each(|v| collect_keys(v, key, out)),
        _ => {}
    }
}

#[test]
fn fixtures_hold_no_credentials_or_emails() {
    let files = fixture_files();
    assert!(files.len() >= 5, "{files:?}");
    let secrets = dev_secrets();
    assert!(secrets.len() >= 6);
    for path in files {
        let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
        assert!(!text.contains("@zune.test"), "{path:?} has an email");
        for secret in &secrets {
            assert!(!text.contains(secret.as_str()), "{path:?} has a dev secret");
        }
        let Ok(v) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        for key in [
            "api_key",
            "email",
            "delivery_email",
            "sender_email",
            "password",
        ] {
            let mut found = Vec::new();
            collect_keys(&v, key, &mut found);
            assert!(
                found.iter().all(|s| s == "[SCRUBBED]"),
                "{path:?}: unscrubbed {key}"
            );
        }
    }
}
