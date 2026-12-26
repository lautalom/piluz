//! 1M-message / 5-Account benchmark for the M1 memory (< 200 MB RSS) and cold-start
//! (< 300 ms) budgets. Run with `cargo run --release -p zstore --example bench_1m`.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use zmodel::{
    ChannelId, ChannelSummary, ConversationKey, MessageId, TopicSummary, UserId, UserSummary,
    VisibilityPolicy,
};
use zstore::{AccountStore, CachedDmConversation, SidebarSnapshot, StoredMessage};

const ACCOUNTS: u64 = 5;
const MESSAGES_PER_ACCOUNT: u64 = 200_000;
const BATCH: u64 = 5_000;
const CHANNELS: u64 = 20;
const TOPICS_PER_CHANNEL: u64 = 10;
const USERS: u64 = 200;
const SEARCH_TOKEN: &str = "zebrafinch";
const COLD_START_BUDGET_MS: f64 = 300.0;
const RSS_BUDGET_MIB: f64 = 200.0;

/// Removes the temporary directory on drop, including on error paths.
struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn proc_status_kib(field: &str) -> Option<u64> {
    let status = fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with(field))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

fn mib_string(field: &str) -> String {
    match proc_status_kib(field) {
        Some(kib) => format!("{:.1} MiB", kib as f64 / 1024.0),
        None => "n/a".to_owned(),
    }
}

fn target_topic(channel: u64, topic: u64) -> ConversationKey {
    ConversationKey::channel_topic(ChannelId(channel), format!("topic-{topic}"))
}

fn snapshot(account: u64) -> SidebarSnapshot {
    let users = (1..=USERS)
        .map(|id| UserSummary {
            id: UserId(id),
            full_name: format!("User {id}"),
            is_bot: id % 40 == 0,
            is_active: true,
            avatar_url: None,
        })
        .collect();
    let channels = (1..=CHANNELS)
        .map(|id| ChannelSummary {
            id: ChannelId(id),
            name: format!("channel-{id}"),
            subscribed: id % 5 != 0,
            muted: id % 7 == 0,
            pinned: id <= 2,
            color: (id % 3 == 0).then(|| "#76ce90".to_owned()),
            description: String::new(),
            invite_only: false,
        })
        .collect();
    let per_channel = MESSAGES_PER_ACCOUNT / CHANNELS;
    let topics = (1..=CHANNELS)
        .map(|c| {
            let list = (0..TOPICS_PER_CHANNEL)
                .map(|t| TopicSummary {
                    name: format!("topic-{t}"),
                    max_message_id: MessageId(account * 1_000_000 + c * per_channel + t),
                })
                .collect();
            (ChannelId(c), list)
        })
        .collect();
    let user_topics = (1..=CHANNELS)
        .map(|c| (ChannelId(c), "topic-1".to_owned(), VisibilityPolicy::Muted))
        .collect();
    let dm_conversations = (2..=60)
        .map(|other| CachedDmConversation {
            user_ids: vec![UserId(1), UserId(other)],
            max_message_id: MessageId(account * 1_000_000 + other),
        })
        .collect();
    SidebarSnapshot {
        realm_name: format!("bench-realm-{account}"),
        user_id: Some(UserId(1)),
        feature_level: 400,
        users,
        channels,
        topics,
        user_topics,
        dm_conversations,
        custom_emoji: Vec::new(),
    }
}

fn dir_bytes(dir: &Path) -> std::io::Result<u64> {
    let mut total = 0;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".sqlite3") || name.ends_with("-wal") || name.ends_with("-shm") {
            total += entry.metadata()?.len();
        }
    }
    Ok(total)
}

fn run() -> Result<(), Box<dyn Error>> {
    let root = std::env::temp_dir().join(format!("zune-bench-1m-{}", std::process::id()));
    let _guard = TempDirGuard(root.clone());
    let accounts_dir = root.join("accounts");
    fs::create_dir_all(&accounts_dir)?;
    let paths: Vec<PathBuf> = (1..=ACCOUNTS)
        .map(|n| accounts_dir.join(format!("acct-{n}.sqlite3")))
        .collect();

    println!(
        "== insert: {ACCOUNTS} Accounts x {MESSAGES_PER_ACCOUNT} messages, batches of {BATCH}"
    );
    let started = Instant::now();
    let mut stores = Vec::new();
    for (index, path) in paths.iter().enumerate() {
        let account = index as u64 + 1;
        let mut store = AccountStore::open(path)?;
        let mut batch = Vec::with_capacity(BATCH as usize);
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15 ^ account;
        for n in 0..MESSAGES_PER_ACCOUNT {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let channel = (n % CHANNELS) + 1;
            let topic = (state >> 33) % TOPICS_PER_CHANNEL;
            let id = account * 1_000_000 + n + 1;
            let token = if n % 50_000 == 7 {
                SEARCH_TOKEN
            } else {
                "filler"
            };
            let text = format!(
                "message {n} from account {account} about {token} with some typical chat length body text {state:x}"
            );
            batch.push(StoredMessage {
                id: MessageId(id),
                conversation: target_topic(channel, topic),
                sender_id: UserId(state % USERS + 1),
                sender_name: format!("User {}", state % USERS + 1),
                timestamp: 1_700_000_000 + n as i64,
                content_html: format!("<p>{text}</p>"),
                plain_text: text,
                flags: vec!["read".to_owned()],
                last_edit_timestamp: None,
                reactions: Vec::new(),
                submessages: Vec::new(),
            });
            if batch.len() as u64 == BATCH {
                store.upsert_messages(&batch)?;
                batch.clear();
            }
        }
        if !batch.is_empty() {
            store.upsert_messages(&batch)?;
        }
        store.save_sidebar_snapshot(&snapshot(account))?;
        stores.push(store);
    }
    let insert_secs = started.elapsed().as_secs_f64();
    let total = ACCOUNTS * MESSAGES_PER_ACCOUNT;
    println!(
        "inserted {total} messages in {insert_secs:.2} s ({:.0} msgs/sec)",
        total as f64 / insert_secs
    );
    println!(
        "after insert: VmRSS {} VmHWM {}",
        mib_string("VmRSS:"),
        mib_string("VmHWM:")
    );

    drop(stores);

    println!("== cold reopen: load_sidebar_snapshot + load_recent_messages(50)");
    let mut total_ms = 0.0;
    let mut reopened = Vec::new();
    for (index, path) in paths.iter().enumerate() {
        let started = Instant::now();
        let store = AccountStore::open(path)?;
        let snap = store.load_sidebar_snapshot()?;
        let recent = store.load_recent_messages(&target_topic(1, 0), 50)?;
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        total_ms += ms;
        println!(
            "acct-{}: {ms:.1} ms ({} channels, {} users, {} messages loaded)",
            index + 1,
            snap.channels.len(),
            snap.users.len(),
            recent.len()
        );
        reopened.push(store);
    }
    println!(
        "total cold start: {total_ms:.1} ms (budget < {COLD_START_BUDGET_MS:.0} ms): {}",
        if total_ms < COLD_START_BUDGET_MS {
            "within budget"
        } else {
            "OVER BUDGET"
        }
    );

    println!("== search_fts \"{SEARCH_TOKEN}\"");
    let started = Instant::now();
    let hits = reopened[0].search_fts(SEARCH_TOKEN, 20)?;
    println!(
        "{} matches in {:.1} ms",
        hits.len(),
        started.elapsed().as_secs_f64() * 1000.0
    );
    drop(reopened);

    println!("== footprint");
    let bytes = dir_bytes(&accounts_dir)?;
    println!(
        "on-disk (.sqlite3 + -wal + -shm): {bytes} bytes ({:.1} MiB)",
        bytes as f64 / 1_048_576.0
    );
    let rss_note = match proc_status_kib("VmHWM:") {
        Some(kib) if (kib as f64 / 1024.0) < RSS_BUDGET_MIB => "within budget",
        Some(_) => "OVER BUDGET",
        None => "unknown",
    };
    println!(
        "VmRSS {} VmHWM {} (budget < {RSS_BUDGET_MIB:.0} MiB): {rss_note}",
        mib_string("VmRSS:"),
        mib_string("VmHWM:")
    );
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    run()
}
