//! `zfixture record`: seeds a disposable local Zulip server and writes scrubbed fixtures.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;
use zapi::{
    GetMessagesQuery, MessageDestination, NarrowTerm, ReactionRequest, RegisterRequest,
    SecretString, SendMessageRequest,
};

use crate::FixtureError;
use crate::guard::parse_loopback_realm;
use crate::http::{Body, Client};
use crate::scrub::scrub;

const CHANNEL: &str = "zune-fixtures";
const TOPIC: &str = "rich-content";
/// A 64x64 red RGBA PNG. Smaller images get no inline preview from the server.
const TINY_PNG: [u8; 159] = [
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x40, 0x00, 0x00, 0x00, 0x40, 0x08, 0x06, 0x00, 0x00, 0x00, 0xaa, 0x69, 0x71,
    0xde, 0x00, 0x00, 0x00, 0x66, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0xed, 0xd0, 0x31, 0x11, 0x00,
    0x00, 0x08, 0x04, 0x20, 0xe3, 0x7c, 0xff, 0x3c, 0x76, 0xd1, 0x1c, 0x9e, 0x0c, 0x14, 0xa0, 0x3a,
    0x99, 0xcf, 0x4a, 0x80, 0x00, 0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x00, 0x01, 0x02,
    0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x00, 0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x00,
    0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x00, 0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40,
    0x80, 0x00, 0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x00, 0x01, 0x02, 0x04, 0x08, 0x10,
    0x20, 0x40, 0x80, 0x00, 0x01, 0x02, 0x04, 0x08, 0xb8, 0x6f, 0x01, 0x46, 0xec, 0xb1, 0xff, 0x12,
    0xbc, 0x45, 0x8a, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

pub struct RecordArgs {
    pub realm_url: String,
    pub alice_email: String,
    pub alice_password: SecretString,
    pub bob_email: String,
    pub bob_password: SecretString,
    pub out: PathBuf,
}

struct Account {
    email: String,
    api_key: SecretString,
    user_id: u64,
}

impl Account {
    fn auth(&self) -> Option<(&str, &str)> {
        Some((self.email.as_str(), self.api_key.expose_secret()))
    }
}

fn login(http: &Client, email: &str, password: &SecretString) -> Result<Account, FixtureError> {
    let form = [
        ("username", email.to_owned()),
        ("password", password.expose_secret().to_owned()),
    ];
    let v = http
        .request("POST", "fetch_api_key", &[], None, Body::Form(&form))?
        .json("fetch_api_key")?;
    let api_key = v["api_key"]
        .as_str()
        .ok_or_else(|| FixtureError::Http("fetch_api_key returned no api_key".to_owned()))?;
    let user_id = v["user_id"]
        .as_u64()
        .ok_or_else(|| FixtureError::Http("fetch_api_key returned no user_id".to_owned()))?;
    Ok(Account {
        email: email.to_owned(),
        api_key: SecretString::new(api_key),
        user_id,
    })
}

struct Session<'a> {
    http: &'a Client,
}

impl Session<'_> {
    fn call(
        &self,
        who: &Account,
        method: &str,
        path: &str,
        query: &[(&str, String)],
        form: &[(&str, String)],
    ) -> Result<Value, FixtureError> {
        let body = if form.is_empty() {
            Body::None
        } else {
            Body::Form(form)
        };
        self.http
            .request(method, path, query, who.auth(), body)?
            .json(path)
    }

    fn post(
        &self,
        who: &Account,
        to: MessageDestination,
        content: &str,
    ) -> Result<u64, FixtureError> {
        let req = SendMessageRequest {
            to,
            content: content.to_owned(),
            queue_id: None,
            local_id: None,
            read_by_sender: None,
        };
        let v = self.call(who, "POST", "messages", &[], &req.to_form())?;
        v["id"]
            .as_u64()
            .ok_or_else(|| FixtureError::Http("send message returned no id".to_owned()))
    }
}

fn channel_messages(channel_id: u64) -> Vec<(&'static str, String)> {
    let ch = |t: &str| t.replace("{ch}", &channel_id.to_string());
    vec![
        (
            "prose",
            "Plain prose with **bold**, *italic*, ~~strikethrough~~, `inline code` and a [link](https://zulip.com/).\nSecond line in the same message.\n\n# Heading one\n## Heading two\n### Heading three\n\n- first bullet\n- second bullet\n  - nested bullet\n\n1. first step\n2. second step\n3. third step".to_owned(),
        ),
        (
            "table-quote",
            "| Name | Level |\n|------|------:|\n| Alice | 1 |\n| Bob | 2 |\n\n> A block quote\n> over two lines\n\n```quote\nA fenced quote with **bold** text\n```".to_owned(),
        ),
        (
            "code",
            "```python\ndef greet(name: str) -> str:\n    return f\"hello, {name}\"  # comment\n```\n\n```rust\nfn main() {\n    let answer: u32 = 42;\n    println!(\"{answer}\");\n}\n```".to_owned(),
        ),
        (
            "math",
            "Inline math: $$e^{i\\pi} + 1 = 0$$ in a sentence.\n\n```math\n\\int_0^1 x^2\\,dx = \\frac{1}{3}\n```".to_owned(),
        ),
        (
            "spoiler",
            "```spoiler Spoiler header\nHidden **content** with `code`\n```".to_owned(),
        ),
        (
            "mentions",
            ch("Hello @**Bob Example**, silent @_**Bob Example**, @**all**, @**channel**, @**topic**. Links: #**zune-fixtures** and #**zune-fixtures>rich-content**."),
        ),
        (
            "emoji",
            "Emoji: :smile: :tada: :+1: and literal \u{1f604} \u{1f937}\u{200d}\u{2640}\u{fe0f}".to_owned(),
        ),
        (
            "poll",
            "/poll Where should we eat?\nPizza\nSushi\nTacos".to_owned(),
        ),
        (
            "todo",
            "/todo Release checklist\nTodo list tasks\n\nWrite tests: cover the scrubber\nTag release: after CI is green".to_owned(),
        ),
    ]
}

fn write_fixture(
    out: &Path,
    name: &str,
    mut value: Value,
    secrets: &[&str],
) -> Result<(), FixtureError> {
    scrub(&mut value);
    let mut text = serde_json::to_string_pretty(&value)?;
    text.push('\n');
    if let Some(s) = secrets.iter().find(|s| !s.is_empty() && text.contains(**s)) {
        let _ = s;
        return Err(FixtureError::Refused(format!(
            "{name} still contains a credential after scrubbing; nothing was written"
        )));
    }
    if text.contains("@zune.test") {
        return Err(FixtureError::Refused(format!(
            "{name} still contains an email address after scrubbing; nothing was written"
        )));
    }
    fs::write(out.join(name), text)?;
    println!(
        "wrote {name} ({} bytes)",
        fs::metadata(out.join(name))?.len()
    );
    Ok(())
}

pub fn record(args: &RecordArgs) -> Result<(), FixtureError> {
    // Safety guard first: nothing below runs for a non-loopback URL.
    let target = parse_loopback_realm(&args.realm_url)?;
    let http = Client::new(target);
    let s = Session { http: &http };
    fs::create_dir_all(&args.out)?;

    let settings = http
        .request("GET", "server_settings", &[], None, Body::None)?
        .json("server_settings")?;
    println!(
        "server feature level {}",
        settings["zulip_feature_level"].as_u64().unwrap_or(0)
    );

    let alice = login(&http, &args.alice_email, &args.alice_password)?;
    let bob = login(&http, &args.bob_email, &args.bob_password)?;
    println!("logged in alice and bob");
    let secrets = [
        alice.api_key.expose_secret(),
        bob.api_key.expose_secret(),
        args.alice_password.expose_secret(),
        args.bob_password.expose_secret(),
    ];

    // Channel with both users subscribed.
    let subs = serde_json::json!([{"name": CHANNEL, "description": "Zune fixture recording"}]);
    s.call(
        &alice,
        "POST",
        "users/me/subscriptions",
        &[],
        &[
            ("subscriptions", subs.to_string()),
            (
                "principals",
                serde_json::json!([alice.user_id, bob.user_id]).to_string(),
            ),
        ],
    )?;
    let sid = s.call(
        &alice,
        "GET",
        "get_stream_id",
        &[("stream", CHANNEL.to_owned())],
        &[],
    )?;
    let channel_id = sid["stream_id"]
        .as_u64()
        .ok_or_else(|| FixtureError::Http("no stream_id".to_owned()))?;

    // Bob's event queue is opened before any activity so that events_sample sees all of it.
    let events_req = RegisterRequest {
        event_types: Some(
            [
                "message",
                "update_message",
                "reaction",
                "submessage",
                "update_message_flags",
            ]
            .map(str::to_owned)
            .to_vec(),
        ),
        ..RegisterRequest::default()
    };
    let queue = s.call(&bob, "POST", "register", &[], &events_req.to_form())?;
    let queue_id = queue["queue_id"].as_str().unwrap_or_default().to_owned();
    let last_event_id = queue["last_event_id"].as_i64().unwrap_or(-1);

    let dest = || MessageDestination::Channel {
        channel_id,
        topic: TOPIC.to_owned(),
    };
    let mut ids = Vec::new();
    for (label, content) in channel_messages(channel_id) {
        let id = s.post(&alice, dest(), &content)?;
        println!("posted {label}");
        ids.push((label, id));
    }

    // Uploaded image.
    let upload = http
        .request(
            "POST",
            "user_uploads",
            &[],
            alice.auth(),
            Body::File {
                name: "tiny.png",
                bytes: &TINY_PNG,
            },
        )?
        .json("user_uploads")?;
    let url = upload["url"]
        .as_str()
        .or_else(|| upload["uri"].as_str())
        .ok_or_else(|| FixtureError::Http("upload returned no url".to_owned()))?;
    s.post(&alice, dest(), &format!("[tiny.png]({url})"))?;
    println!("posted upload");

    // Message that Alice edits, and one that Bob reacts to.
    let to_edit = s.post(&alice, dest(), "This message will be edited")?;
    s.call(
        &alice,
        "PATCH",
        &format!("messages/{to_edit}"),
        &[],
        &[("content", "This message was **edited**".to_owned())],
    )?;
    println!("edited a message");
    let react_to = ids.first().map(|(_, id)| *id).unwrap_or(to_edit);
    let reaction = ReactionRequest {
        emoji_name: "tada".to_owned(),
        emoji_code: None,
        reaction_type: None,
    };
    s.call(
        &bob,
        "POST",
        &format!("messages/{react_to}/reactions"),
        &[],
        &reaction.to_form(),
    )?;
    println!("added a reaction");

    // 1:1 DM, both directions.
    let dm = || MessageDestination::Direct {
        user_ids: vec![bob.user_id],
    };
    s.post(
        &alice,
        dm(),
        "Hi Bob, this is a direct message with **formatting**.",
    )?;
    let back = MessageDestination::Direct {
        user_ids: vec![alice.user_id],
    };
    s.post(&bob, back, "Hi Alice, got it :wave:")?;
    println!("posted DMs");

    // Thumbnail rendering is asynchronous; give the worker a moment.
    std::thread::sleep(std::time::Duration::from_secs(5));

    let events = s.call(
        &bob,
        "GET",
        "events",
        &[
            ("queue_id", queue_id.clone()),
            ("last_event_id", last_event_id.to_string()),
            ("dont_block", "true".to_owned()),
        ],
        &[],
    )?;
    let _ = s.call(&bob, "DELETE", "events", &[], &[("queue_id", queue_id)]);

    let channel_query = GetMessagesQuery::newest(
        vec![NarrowTerm::channel(channel_id), NarrowTerm::topic(TOPIC)],
        100,
    )
    .to_query();
    let channel = s.call(&bob, "GET", "messages", &channel_query, &[])?;
    let dm_query = GetMessagesQuery::newest(vec![NarrowTerm::dm(&[alice.user_id])], 100).to_query();
    let dm_msgs = s.call(&bob, "GET", "messages", &dm_query, &[])?;

    let register_req = RegisterRequest {
        fetch_event_types: Some(
            [
                "message",
                "subscription",
                "realm_user",
                "realm",
                "user_topic",
                "update_message_flags",
            ]
            .map(str::to_owned)
            .to_vec(),
        ),
        event_types: Some(Vec::new()),
        ..RegisterRequest::default()
    };
    let register = s.call(&bob, "POST", "register", &[], &register_req.to_form())?;
    if let Some(q) = register["queue_id"].as_str() {
        let _ = s.call(&bob, "DELETE", "events", &[], &[("queue_id", q.to_owned())]);
    }

    write_fixture(&args.out, "server_settings.json", settings, &secrets)?;
    write_fixture(&args.out, "register.json", register, &secrets)?;
    write_fixture(&args.out, "messages_channel.json", channel, &secrets)?;
    write_fixture(&args.out, "messages_dm.json", dm_msgs, &secrets)?;
    write_fixture(&args.out, "events_sample.json", events, &secrets)?;
    Ok(())
}
