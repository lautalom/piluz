//! M5 end to end: browser sign-in through an opted-in `zulip://` handler against `zmock`,
//! the update transport over loopback HTTP, the update notice, and locale wiring.
//!
//! Nothing here touches the OS: scheme registration goes to [`FakeSchemes`], and URLs meant
//! for a browser land in a list. Every test writes through the redacting log subscriber.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use app::{AppHost, ReqwestUpdateTransport, SchemeOwner, UrlSchemeController};
use rune::{A11yAuditOptions, Env, Runtime};
mod common;

use common::log_capture;
use url::Url;
use zapi::ExternalAuthMethod;
use zmock::{FEATURE_LEVEL_8_0, FEATURE_LEVEL_9_0, FEATURE_LEVEL_13_5, MockConfig, MockServer};
use zmodel::{AccountId, ActiveView, ChannelId, ConnectionState, ConversationKey, UserId};
use zplatform::updater::{HttpRequest, Transport, TransportError};
use zplatform::{
    DeepLinkHandler, MemoryDeepLinkHandler, MemorySecretStore, MemoryUpdater, PILUZ_URL_SCHEME,
    PlatformError, RuneUpdater, SecretStore, UpdateConfig, UpdateInfo, Updater, UrlSchemeConsent,
    UrlSchemeConsentStore, ZULIP_SSO_URL_SCHEME,
};
use zui::{LoginSubmission, PendingSsoCheck, PendingSsoStart, UpdateInstall, UrlSchemeAction};

const EMAIL: &str = "m5.owner@zune.test";
const API_KEY: &str = "M5shipKEYz1x2c3v4b5n6m7a8s9d0fGH";
const RESTORE_TOKEN: &str = "fake-restore:previous=com.zulip.desktop";
const NOTES_SECRET: &str = "notes-query-secret-55";
const MANIFEST_SECRET: &str = "manifest-query-secret-66";
/// zmock's canned `general` Channel and "Mock Friend".
const CHANNEL: ChannelId = ChannelId(5);
const FRIEND: u64 = 11;
const LIVE_BODY: &str = "m5 live body: lantern gull";
const TIMEOUT: Duration = Duration::from_secs(30);

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// An in-memory [`UrlSchemeController`]. Clones share state. `zulip://` belongs to another
/// app at first.
#[derive(Clone)]
struct FakeSchemes {
    /// Schemes registered or claimed, in order.
    registered: MemoryDeepLinkHandler,
    owner: Arc<Mutex<SchemeOwner>>,
    /// The token of each restore.
    restored: Arc<Mutex<Vec<Option<String>>>>,
    can_claim: bool,
    /// What the next calls fail at.
    faults: Arc<Mutex<Faults>>,
}

#[derive(Clone, Copy, Default)]
struct Faults {
    status: bool,
    restore: bool,
}

impl FakeSchemes {
    fn new() -> Self {
        Self {
            registered: MemoryDeepLinkHandler::new(),
            owner: Arc::new(Mutex::new(SchemeOwner::OtherApp)),
            restored: Arc::default(),
            can_claim: true,
            faults: Arc::default(),
        }
    }

    fn unsupported() -> Self {
        Self {
            can_claim: false,
            ..Self::new()
        }
    }

    fn restored(&self) -> Vec<Option<String>> {
        self.restored.lock().unwrap().clone()
    }

    fn set_owner(&self, owner: SchemeOwner) {
        *self.owner.lock().unwrap() = owner;
    }

    fn set_faults(&self, status: bool, restore: bool) {
        *self.faults.lock().unwrap() = Faults { status, restore };
    }
}

impl UrlSchemeController for FakeSchemes {
    fn register_piluz(&self) -> Result<(), PlatformError> {
        self.registered.register_piluz_scheme()
    }

    fn zulip_status(&self) -> Result<SchemeOwner, PlatformError> {
        if self.faults.lock().unwrap().status {
            return Err(PlatformError::Backend("test: no status".to_owned()));
        }
        Ok(*self.owner.lock().unwrap())
    }

    fn claim_zulip(&self) -> Result<String, PlatformError> {
        if !self.can_claim {
            return Err(PlatformError::Unavailable("test"));
        }
        self.registered.register_zulip_sso_scheme_opt_in()?;
        self.set_owner(SchemeOwner::ThisApp);
        Ok(RESTORE_TOKEN.to_owned())
    }

    fn restore_zulip(&self, token: Option<&str>) -> Result<(), PlatformError> {
        self.restored.lock().unwrap().push(token.map(str::to_owned));
        if self.faults.lock().unwrap().restore {
            return Err(PlatformError::Backend("test: no restore".to_owned()));
        }
        self.set_owner(SchemeOwner::OtherApp);
        Ok(())
    }
}

/// A host wired to fakes, as `main` wires the real one.
struct Bench {
    host: AppHost,
    schemes: FakeSchemes,
    secrets: Arc<MemorySecretStore>,
    opened: Arc<Mutex<Vec<String>>>,
    data: tempfile::TempDir,
}

impl Bench {
    fn new() -> Self {
        Self::with(tempfile::tempdir().expect("tempdir"), FakeSchemes::new())
    }

    fn with(data: tempfile::TempDir, schemes: FakeSchemes) -> Self {
        log_capture();
        let secrets = Arc::new(MemorySecretStore::new());
        let opened = Arc::new(Mutex::new(Vec::new()));
        let mut host = AppHost::new_offline(data.path().to_path_buf(), secrets.clone());
        host.set_url_scheme_controller(Arc::new(schemes.clone()));
        let sink = opened.clone();
        host.set_url_opener(Arc::new(move |url: &Url| {
            sink.lock().unwrap().push(url.to_string());
            true
        }));
        host.start_runtime(Some(Arc::new(|| {})));
        host.start_url_schemes();
        let mut bench = Self {
            host,
            schemes,
            secrets,
            opened,
            data,
        };
        bench.wait("startup registration", |b| {
            b.schemes.registered.is_registered(PILUZ_URL_SCHEME)
        });
        // The registration finishes just before its result reaches the UI thread.
        let owner = *bench.schemes.owner.lock().unwrap();
        if owner == SchemeOwner::OtherApp {
            bench.wait("startup status", |b| {
                b.host.view.shared.zulip_scheme.owned_by_other
            });
        }
        bench
    }

    fn wait(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            self.host.poll_once();
            if done(self) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out: {what}; {:?}",
                self.host.view.login
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Clicks "Check server" for `url` and waits for the answer.
    fn check_server(&mut self, url: &str) {
        self.queue_check(url);
        self.wait("server check", |b| !b.host.view.login.sso_checking);
    }

    fn queue_check(&mut self, url: &str) {
        let login = &mut self.host.view.login;
        login.realm_url.replace_text(url);
        login.sso_error = None;
        login.sso_checking = true;
        self.host
            .view
            .push_intent(zui::HostIntent::Sso(zui::SsoIntent::Check(
                PendingSsoCheck {
                    realm_url: url.to_owned(),
                },
            )));
    }

    fn scheme_action(&mut self, action: UrlSchemeAction) {
        self.host
            .view
            .push_intent(zui::HostIntent::UrlScheme(action));
        let opted_in = action == UrlSchemeAction::OptInZulipSso;
        self.wait("scheme change", |b| {
            b.host.view.shared.zulip_scheme.opted_in == opted_in
        });
    }

    /// Clicks the first sign-in method and runs one poll.
    fn start_sso(&mut self, realm: &str) {
        let method = self.host.view.login.sso_methods.first().cloned();
        let (method_name, login_url) = method.map_or_else(
            || ("github".to_owned(), github().login_url),
            |m| (m.name, m.login_url),
        );
        self.host
            .view
            .push_intent(zui::HostIntent::Sso(zui::SsoIntent::Start(
                PendingSsoStart {
                    realm_url: realm.to_owned(),
                    method_name,
                    login_url,
                },
            )));
        self.host.poll_once();
    }

    /// Starts a sign-in and returns the pad from the URL the browser got.
    fn start_sso_for_otp(&mut self, realm: &str) -> String {
        let before = self.opened().len();
        self.start_sso(realm);
        assert!(self.host.sso_pending(), "{:?}", self.host.view.login);
        assert_eq!(self.opened().len(), before + 1);
        otp_in(self.opened().last().expect("a URL"))
    }

    fn opened(&self) -> Vec<String> {
        self.opened.lock().unwrap().clone()
    }

    fn consent(&self) -> UrlSchemeConsent {
        self.consent_store().load().expect("consent file")
    }

    fn consent_store(&self) -> UrlSchemeConsentStore {
        UrlSchemeConsentStore::new(self.data.path())
    }

    /// Runs long enough for a wrongly started login to have finished, then checks that no
    /// Account or secret was stored.
    fn assert_nothing_persisted(&mut self, server: &MockServer) {
        let requests = server.request_count();
        let until = Instant::now() + Duration::from_millis(150);
        while Instant::now() < until {
            self.host.poll_once();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(server.request_count(), requests, "contacted the server");
        assert!(self.host.app_state.accounts.is_empty());
        assert_eq!(format!("{:?}", self.secrets), NO_SECRETS);
        assert!(!self.data.path().join("accounts.json").exists());
        assert!(!self.host.sso_pending());
        assert_eq!(self.host.view.login.sso_in_progress, None);
        assert!(!self.host.view.login.submitting);
    }
}

/// `MemorySecretStore`'s `Debug` output when it is empty; it prints the entry count.
const NO_SECRETS: &str = "MemorySecretStore { entries: 0 }";

fn otp_in(login_url: &str) -> String {
    let url = Url::parse(login_url).expect("login URL");
    url.query_pairs()
        .find(|(k, _)| k == "mobile_flow_otp")
        .map(|(_, v)| v.into_owned())
        .expect("mobile_flow_otp")
}

fn github() -> ExternalAuthMethod {
    ExternalAuthMethod {
        name: "github".to_owned(),
        display_name: "GitHub".to_owned(),
        display_icon: None,
        login_url: "/accounts/login/social/github".to_owned(),
        signup_url: "/accounts/register/social/github".to_owned(),
    }
}

fn tokio_rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("test runtime")
}

fn spawn(rt: &tokio::runtime::Runtime, feature_level: u32) -> MockServer {
    let mut config = MockConfig::new(feature_level);
    config.username = EMAIL.to_owned();
    config.api_key = API_KEY.to_owned();
    config.poll_wait = Duration::from_millis(500);
    config.external_authentication_methods = vec![github()];
    rt.block_on(MockServer::spawn(config))
        .expect("zmock starts")
}

/// The whole flow of `sso_round_trip...`: check, opt in, start, callback, connected. Returns
/// the pad and the callback URL.
fn sign_in_with_browser(bench: &mut Bench, server: &MockServer) -> (String, String) {
    let realm = server.url().to_string();
    bench.check_server(&realm);
    bench.scheme_action(UrlSchemeAction::OptInZulipSso);
    let otp = bench.start_sso_for_otp(&realm);
    let callback = server.sso_callback_url(&otp);
    assert!(bench.host.handle_incoming_url(&callback));
    bench.wait("signed in and live", |b| {
        b.host.app_state.active().is_some_and(|a| {
            a.connection == ConnectionState::Connected
                && b.host.last_queue_id(&a.id).is_some()
                && a.active_view.is_some()
                && !a.messages.is_awaiting_resync()
        })
    });
    (otp, callback)
}

#[test]
fn sso_round_trip_with_zmock_and_opt_in_isolation() {
    let rt = tokio_rt();
    let server = spawn(&rt, FEATURE_LEVEL_13_5);
    let realm = server.url().to_string();
    let mut bench = Bench::new();

    // Startup takes piluz:// only and writes no consent.
    assert_eq!(
        bench.schemes.registered.registrations(),
        vec![PILUZ_URL_SCHEME]
    );
    assert!(!bench.consent_store().path().exists());
    assert!(!bench.host.view.shared.zulip_scheme.opted_in);

    // Zulip 8.0 is refused, Zulip 9.0 is the floor.
    let old = spawn(&rt, FEATURE_LEVEL_8_0);
    bench.check_server(old.url().as_str());
    let error = bench.host.view.login.sso_error.clone().expect("too old");
    assert!(error.contains("feature level 237"), "{error}");
    assert!(!error.contains("127.0.0.1"), "{error}");
    assert!(bench.host.view.login.sso_methods.is_empty());
    let floor = spawn(&rt, FEATURE_LEVEL_9_0);
    bench.check_server(floor.url().as_str());
    assert_eq!(bench.host.view.login.sso_error, None);
    assert_eq!(bench.host.view.login.sso_methods.len(), 1);

    // Only the newest check counts, and only while the field still names its server.
    bench.queue_check(floor.url().as_str());
    bench.host.poll_once();
    bench.check_server(&realm);
    let login = &bench.host.view.login;
    assert!(login.sso_methods_current(), "{login:?}");
    assert_eq!(login.sso_methods[0].display_name, "GitHub");
    bench.queue_check(floor.url().as_str());
    bench.host.poll_once();
    bench
        .host
        .view
        .login
        .realm_url
        .replace_text("https://x.test");
    bench.wait("abandoned check", |b| !b.host.view.login.sso_checking);
    assert!(bench.host.view.login.sso_methods.is_empty());
    assert_eq!(bench.host.view.login.sso_error, None);
    bench.check_server("http://chat.zune.test");
    let error = bench.host.view.login.sso_error.clone().expect("plain http");
    assert!(error.contains("https://"), "{error}");
    bench.check_server(&realm);

    // No opt-in, no sign-in.
    bench.start_sso(&realm);
    assert!(!bench.host.sso_pending());
    assert!(bench.opened().is_empty());
    assert!(bench.host.view.login.sso_error.is_some());
    assert!(!bench.schemes.registered.is_registered(ZULIP_SSO_URL_SCHEME));

    bench.scheme_action(UrlSchemeAction::OptInZulipSso);
    assert_eq!(
        bench.schemes.registered.registrations(),
        vec![PILUZ_URL_SCHEME, ZULIP_SSO_URL_SCHEME]
    );
    assert_eq!(
        bench.consent(),
        UrlSchemeConsent {
            zulip_sso_opt_in: true,
            restore_token: Some(RESTORE_TOKEN.to_owned()),
        }
    );
    assert!(!bench.host.view.shared.zulip_scheme.owned_by_other);
    assert_eq!(bench.host.view.shared.zulip_scheme.status, None);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = std::fs::metadata(bench.consent_store().path()).expect("consent file");
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    }

    // The checked server and method are the only ones that can start.
    bench
        .host
        .view
        .push_intent(zui::HostIntent::Sso(zui::SsoIntent::Start(
            PendingSsoStart {
                realm_url: realm.clone(),
                method_name: "github".to_owned(),
                login_url: "https://evil.test/login".to_owned(),
            },
        )));
    bench.host.poll_once();
    assert!(!bench.host.sso_pending() && bench.opened().is_empty());
    bench.start_sso("https://other.zune.test");
    assert!(!bench.host.sso_pending() && bench.opened().is_empty());

    let otp = bench.start_sso_for_otp(&realm);
    assert_eq!(otp.len(), 64);
    let opened = bench.opened();
    assert!(
        opened[0].starts_with(&format!("{realm}accounts/login/social/github?")),
        "wrong login URL"
    );
    assert_eq!(
        bench.host.view.login.sso_in_progress.as_deref(),
        Some("GitHub")
    );
    let callback = server.sso_callback_url(&otp);
    assert!(bench.host.handle_incoming_url(&callback));
    assert!(bench.host.view.login.submitting);
    bench.wait("signed in", |b| {
        b.host
            .app_state
            .active()
            .is_some_and(|a| a.connection == ConnectionState::Connected && a.active_view.is_some())
    });
    let login = &bench.host.view.login;
    assert!(!login.open && !login.submitting, "{login:?}");
    assert!(
        bench.host.view.shared.zulip_scheme.opted_in,
        "the opt-in outlives the form"
    );
    assert!(!bench.host.sso_pending());

    // The key is in the secret store and nowhere on disk.
    let account = bench.host.app_state.accounts[0].id.clone();
    let stored = bench.secrets.get(account.as_str()).expect("secret store");
    assert!(stored.is_some_and(|s| s.contains(API_KEY)));
    let index = std::fs::read_to_string(bench.data.path().join("accounts.json")).expect("index");
    assert!(index.contains(account.as_str()));
    for secret in [API_KEY, EMAIL, otp.as_str()] {
        assert!(!index.contains(secret), "secret in accounts.json");
    }

    // The supervisor is live.
    bench.wait("registered", |b| b.host.last_queue_id(&account).is_some());
    let topic = ConversationKey::channel_topic(CHANNEL, "m5");
    server.post_as(
        FRIEND,
        "Mock Friend",
        CHANNEL.0,
        "m5",
        &format!("<p>{LIVE_BODY}</p>"),
        &[],
    );
    bench.wait("live message", |b| {
        b.host.app_state.active().is_some_and(|a| {
            a.topics
                .get(&CHANNEL)
                .is_some_and(|t| t.iter().any(|t| t.name == "m5"))
        })
    });
    bench
        .host
        .view
        .push_action(zui::UiAction::OpenConversation(topic));
    bench.wait("live message shown", |b| {
        !b.host.view.conversation.messages.is_empty()
    });

    // The same callback again finds nobody waiting.
    assert!(!bench.host.handle_incoming_url(&callback));
    assert_eq!(bench.host.app_state.accounts.len(), 1);

    bench.scheme_action(UrlSchemeAction::RestoreZulipSso);
    assert_eq!(
        bench.schemes.restored(),
        vec![Some(RESTORE_TOKEN.to_owned())]
    );
    assert_eq!(bench.consent(), UrlSchemeConsent::default());
    assert!(bench.host.view.shared.zulip_scheme.owned_by_other);
}

#[test]
fn sso_rejects_wrong_otp_cross_realm_and_unsolicited_or_cancelled_callbacks() {
    let rt = tokio_rt();
    let server = spawn(&rt, FEATURE_LEVEL_13_5);
    let other = spawn(&rt, FEATURE_LEVEL_13_5);
    let realm = server.url().to_string();
    let mut bench = Bench::new();

    // Nobody asked for this one.
    let unsolicited = server.sso_callback_url(&"ab".repeat(32));
    assert!(!bench.host.handle_incoming_url(&unsolicited));
    assert!(!bench.host.handle_incoming_url("zulip://login"));
    bench.assert_nothing_persisted(&server);

    bench.check_server(&realm);
    bench.scheme_action(UrlSchemeAction::OptInZulipSso);

    // The wrong pad fails and uses the attempt up, so the right callback fails after it.
    let otp = bench.start_sso_for_otp(&realm);
    assert!(
        bench
            .host
            .handle_incoming_url(&server.sso_callback_url(&"ff".repeat(32)))
    );
    let error = bench.host.view.login.sso_error.clone().expect("an error");
    assert!(!error.contains("zulip://login") && !error.contains(EMAIL));
    bench.assert_nothing_persisted(&server);
    assert!(
        !bench
            .host
            .handle_incoming_url(&server.sso_callback_url(&otp))
    );
    bench.assert_nothing_persisted(&server);

    // Another server answers with the right pad. The form still says what it was opened for.
    let otp = bench.start_sso_for_otp(&realm);
    bench.host.view.login.reauth = true;
    assert!(
        bench
            .host
            .handle_incoming_url(&other.sso_callback_url(&otp))
    );
    assert!(bench.host.view.login.sso_error.is_some());
    assert!(bench.host.view.login.open && bench.host.view.login.reauth);
    bench.assert_nothing_persisted(&server);

    // Cancelled, then the callback arrives: after a poll, and before one.
    for poll_first in [true, false] {
        let otp = bench.start_sso_for_otp(&realm);
        bench
            .host
            .view
            .push_intent(zui::HostIntent::Sso(zui::SsoIntent::Cancel));
        if poll_first {
            bench.host.poll_once();
            assert!(!bench.host.sso_pending());
        }
        assert!(
            !bench
                .host
                .handle_incoming_url(&server.sso_callback_url(&otp))
        );
        bench.assert_nothing_persisted(&server);
    }

    // Start and Cancel in one round never reach the browser.
    let opened = bench.opened().len();
    bench
        .host
        .view
        .push_intent(zui::HostIntent::Sso(zui::SsoIntent::Start(
            PendingSsoStart {
                realm_url: realm.clone(),
                method_name: "github".to_owned(),
                login_url: "/accounts/login/social/github".to_owned(),
            },
        )));
    bench
        .host
        .view
        .push_intent(zui::HostIntent::Sso(zui::SsoIntent::Cancel));
    bench.host.view.login.sso_in_progress = None;
    bench.host.poll_once();
    assert_eq!(bench.opened().len(), opened);
    assert!(!bench.host.sso_pending());
    bench.assert_nothing_persisted(&server);

    // piluz:// links switch Accounts and leave a waiting sign-in alone.
    let otp = bench.start_sso_for_otp(&realm);
    for id in ["acct-one", "acct-two"] {
        bench
            .host
            .app_state
            .accounts
            .push(zmodel::AccountState::new(
                AccountId(id.to_owned()),
                "https://chat.zune.test/",
            ));
    }
    bench.host.app_state.active_account = Some(AccountId("acct-one".to_owned()));
    assert!(
        bench
            .host
            .handle_incoming_url("piluz://conversation/acct-two/dm/10,11")
    );
    let active = bench.host.app_state.active().expect("active Account");
    assert_eq!(active.id.as_str(), "acct-two");
    assert_eq!(
        active.active_view,
        Some(ActiveView::for_conversation(
            ConversationKey::direct_message([UserId(10), UserId(11)])
        ))
    );
    assert!(bench.host.sso_pending(), "the link ended the sign-in");
    for ignored in [
        "piluz://conversation/acct-missing/dm/1",
        "piluz://nonsense",
        "https://chat.zune.test/",
        "zulip://settings",
        "",
    ] {
        assert!(!bench.host.handle_incoming_url(ignored), "{ignored}");
        assert!(bench.host.sso_pending());
    }
    assert!(
        bench
            .host
            .handle_incoming_url(&server.sso_callback_url(&otp))
    );
    bench.wait("signed in", |b| b.host.app_state.accounts.len() == 3);
}

#[test]
fn zulip_scheme_failures_and_restarts_never_fake_consent() {
    // A system that cannot hand the scheme over.
    let mut bench = Bench::with(
        tempfile::tempdir().expect("tempdir"),
        FakeSchemes::unsupported(),
    );
    bench
        .host
        .view
        .push_intent(zui::HostIntent::UrlScheme(UrlSchemeAction::OptInZulipSso));
    bench.wait("refusal", |b| {
        b.host.view.shared.zulip_scheme.status.is_some()
    });
    assert!(!bench.host.view.shared.zulip_scheme.opted_in);
    assert!(!bench.consent_store().path().exists());

    // A choice that cannot be saved is undone.
    let mut bench = Bench::new();
    std::fs::create_dir(bench.consent_store().path()).expect("blocker");
    bench
        .host
        .view
        .push_intent(zui::HostIntent::UrlScheme(UrlSchemeAction::OptInZulipSso));
    bench.wait("save failure", |b| {
        b.host.view.shared.zulip_scheme.status.is_some()
    });
    assert!(!bench.host.view.shared.zulip_scheme.opted_in);
    assert!(bench.host.view.shared.zulip_scheme.owned_by_other);
    assert_eq!(
        bench.schemes.restored(),
        vec![Some(RESTORE_TOKEN.to_owned())]
    );

    // After a restart the stored choice counts only while Piluz is still the handler.
    for owner in [SchemeOwner::ThisApp, SchemeOwner::OtherApp] {
        let schemes = FakeSchemes::new();
        schemes.set_owner(owner);
        let mut bench = Bench::with(opted_in_data(), schemes);
        if owner == SchemeOwner::ThisApp {
            bench.wait("restored opt-in", |b| {
                b.host.view.shared.zulip_scheme.opted_in
            });
            assert!(!bench.host.view.shared.zulip_scheme.owned_by_other);
        } else {
            assert!(!bench.host.view.shared.zulip_scheme.opted_in);
        }
        assert_eq!(
            bench.schemes.registered.registrations(),
            vec![PILUZ_URL_SCHEME],
            "startup claimed zulip://"
        );
    }
}

/// A data directory whose stored choice is the `zulip://` opt-in.
fn opted_in_data() -> tempfile::TempDir {
    let data = tempfile::tempdir().expect("tempdir");
    UrlSchemeConsentStore::new(data.path())
        .save(&UrlSchemeConsent {
            zulip_sso_opt_in: true,
            restore_token: Some(RESTORE_TOKEN.to_owned()),
        })
        .expect("consent saved");
    data
}

#[test]
fn an_unknown_zulip_handler_keeps_a_stored_opt_in_off() {
    // Piluz may well be the handler, but the system does not say so.
    let schemes = FakeSchemes::new();
    schemes.set_owner(SchemeOwner::ThisApp);
    schemes.set_faults(true, false);
    let mut bench = Bench::with(opted_in_data(), schemes);
    // A sentinel the startup result overwrites, so this waits for that result.
    bench.host.view.shared.zulip_scheme.status = Some("sentinel".to_owned());
    bench.host.view.shared.zulip_scheme.opted_in = true;
    bench.host.start_url_schemes();
    bench.wait("startup result", |b| {
        b.host.view.shared.zulip_scheme.status.is_none()
    });
    assert!(!bench.host.view.shared.zulip_scheme.opted_in);
    assert!(bench.consent().zulip_sso_opt_in, "the stored choice stays");

    // Once the system answers, the stored choice counts again.
    bench.schemes.set_faults(false, false);
    bench.host.start_url_schemes();
    bench.wait("restored opt-in", |b| {
        b.host.view.shared.zulip_scheme.opted_in
    });
}

#[test]
fn a_failed_restore_reports_who_really_handles_zulip() {
    for (owner, status_fails, opted_in) in [
        (SchemeOwner::ThisApp, false, true),
        (SchemeOwner::OtherApp, false, false),
        (SchemeOwner::Nobody, false, false),
        (SchemeOwner::ThisApp, true, false),
    ] {
        let schemes = FakeSchemes::new();
        schemes.set_owner(SchemeOwner::ThisApp);
        let mut bench = Bench::with(opted_in_data(), schemes);
        bench.wait("stored opt-in", |b| {
            b.host.view.shared.zulip_scheme.opted_in
        });

        bench.schemes.set_owner(owner);
        bench.schemes.set_faults(status_fails, true);
        bench
            .host
            .view
            .push_intent(zui::HostIntent::UrlScheme(UrlSchemeAction::RestoreZulipSso));
        bench.wait("failed restore", |b| {
            b.host.view.shared.zulip_scheme.status.is_some()
        });
        let scheme = &bench.host.view.shared.zulip_scheme;
        let case = format!("{owner:?}, status fails: {status_fails}");
        assert_eq!(scheme.opted_in, opted_in, "{case}");
        assert_eq!(
            scheme.owned_by_other,
            owner == SchemeOwner::OtherApp,
            "{case}"
        );
        assert_eq!(
            bench.schemes.restored(),
            vec![Some(RESTORE_TOKEN.to_owned())]
        );
    }
}

#[test]
fn one_sign_in_runs_at_a_time() {
    let rt = tokio_rt();
    let server = spawn(&rt, FEATURE_LEVEL_13_5);
    let realm = server.url().to_string();
    let mut bench = Bench::new();
    bench.check_server(&realm);
    bench.scheme_action(UrlSchemeAction::OptInZulipSso);

    // A new server check ends the waiting sign-in at once, and its callback signs nobody in.
    let otp = bench.start_sso_for_otp(&realm);
    bench.queue_check(&realm);
    bench.host.poll_once();
    assert!(!bench.host.sso_pending());
    assert_eq!(bench.host.view.login.sso_in_progress, None);
    let late = server.sso_callback_url(&otp);
    assert!(!bench.host.handle_incoming_url(&late));
    bench.wait("server check", |b| !b.host.view.login.sso_checking);
    bench.assert_nothing_persisted(&server);

    // So does the email form, even when its server URL is refused.
    let otp = bench.start_sso_for_otp(&realm);
    bench
        .host
        .view
        .push_intent(zui::HostIntent::Login(LoginSubmission {
            realm_url: "http://chat.zune.test".to_owned(),
            email: EMAIL.to_owned(),
            api_key: API_KEY.to_owned(),
        }));
    bench.host.poll_once();
    assert!(bench.host.view.login.error.is_some());
    assert!(
        !bench
            .host
            .handle_incoming_url(&server.sso_callback_url(&otp))
    );
    bench.assert_nothing_persisted(&server);

    // While a login runs, a browser sign-in does not start.
    let opened = bench.opened().len();
    bench.host.view.login.submitting = true;
    bench.host.view.login.sso_in_progress = Some("GitHub".to_owned());
    bench.start_sso(&realm);
    assert!(!bench.host.sso_pending());
    assert_eq!(bench.host.view.login.sso_in_progress, None);
    assert!(bench.host.view.login.submitting, "the login lost its state");
    assert_eq!(bench.opened().len(), opened, "opened the browser");
    bench.host.view.login.submitting = false;
    bench.start_sso_for_otp(&realm);
}

/// Serves `respond(path)` as a raw HTTP response for every connection, on a loopback port.
fn serve(respond: impl Fn(&str) -> Vec<u8> + Send + 'static) -> String {
    serve_heads(move |head| respond(path_in(head)))
}

/// [`serve`] with the whole request head, from the request line to the blank line.
fn serve_heads(respond: impl Fn(&str) -> Vec<u8> + Send + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = answer(stream, &respond);
        }
    });
    format!("http://{addr}")
}

fn answer(mut stream: TcpStream, respond: &impl Fn(&str) -> Vec<u8>) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut head = Vec::new();
    let mut byte = [0u8];
    while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte)? == 1 {
        head.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    stream.write_all(&respond(&head))
}

fn path_in(head: &str) -> &str {
    head.split(' ').nth(1).unwrap_or_default()
}

fn response(status: &str, headers: &str, body: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n",
        body.len()
    )
    .into_bytes();
    out.extend_from_slice(body);
    out
}

fn get(url: impl Into<String>) -> HttpRequest {
    HttpRequest {
        url: url.into(),
        headers: Vec::new(),
        timeout: Some(Duration::from_secs(20)),
    }
}

/// A `schema: 1` manifest offering 9.9.9 on every desktop target, with `signature` on each.
fn manifest(signature: Option<&str>) -> Vec<u8> {
    let mut target = serde_json::json!({
        "url": format!("https://updates.piluz.test/piluz.tar.zst?tok={MANIFEST_SECRET}"),
        "size": 10,
        "sha256": "ab".repeat(32),
    });
    if let Some(signature) = signature {
        target["signature"] = signature.into();
    }
    let targets: serde_json::Map<String, serde_json::Value> = [
        "linux-x86_64",
        "linux-aarch64",
        "darwin-x86_64",
        "darwin-aarch64",
        "windows-x86_64",
        "windows-aarch64",
    ]
    .into_iter()
    .map(|key| (key.to_owned(), target.clone()))
    .collect();
    serde_json::to_vec(&serde_json::json!({
        "schema": 1,
        "app": "piluz",
        "artifact": "desktop",
        "channel": "stable",
        "sequence": 7,
        "release": {"version": "9.9.9", "rollout_percent": 100, "targets": targets},
    }))
    .expect("manifest JSON")
}

fn loopback_updater(
    transport: ReqwestUpdateTransport,
    manifest_url: String,
    data: &Path,
) -> RuneUpdater {
    let config = UpdateConfig {
        manifest_url,
        current_version: "1.0.0".to_owned(),
        channel: "stable".to_owned(),
        app_name: "piluz".to_owned(),
        artifact_name: "desktop".to_owned(),
        // The Ed25519 base point: a valid key nobody here signs with.
        public_keys: vec![format!("58{}", "66".repeat(31))],
        state_path: data.join("update_state.json"),
        allow_loopback_http: true,
        install_override: None,
    };
    RuneUpdater::new(config, Arc::new(transport)).expect("updater")
}

#[test]
fn updater_transport_and_notice_wiring() -> TestResult {
    log_capture();
    let rt = tokio_rt();
    // Larger than the transport's channel and the socket buffers.
    let big: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
    let big_body = big.clone();
    let base = serve(move |path| match path {
        "/ok?q=1" => response("200 OK", "X-Piluz: yes\r\n", b"hello"),
        "/big" => response("200 OK", "", &big_body),
        "/missing" => response("404 Not Found", "", b"gone"),
        "/moved" => response("302 Found", "Location: /ok?q=1\r\n", b""),
        // Promises 100 bytes and hangs up after 5.
        "/cut" => b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nshort".to_vec(),
        "/bad-signature.json" => response(
            "200 OK",
            "",
            &manifest(Some(&format!("ed25519:{}", "AA".repeat(43)))),
        ),
        _ => response("200 OK", "", &manifest(None)),
    });

    let transport = ReqwestUpdateTransport::new(rt.handle().clone(), true)?;
    let mut ok = transport.get(&get(format!("{base}/ok?q=1")))?;
    assert_eq!(ok.status, 200);
    assert_eq!(ok.header("x-piluz"), Some("yes"));
    let mut body = String::new();
    ok.body.read_to_string(&mut body)?;
    assert_eq!(body, "hello");

    let mut large = transport.get(&get(format!("{base}/big")))?;
    // Let the sender run into the full channel first.
    std::thread::sleep(Duration::from_millis(50));
    let mut body = Vec::new();
    large.body.read_to_end(&mut body)?;
    assert!(body == big, "the large body changed in transit");

    assert_eq!(transport.get(&get(format!("{base}/missing")))?.status, 404);
    assert!(matches!(
        transport.get(&get(format!("{base}/moved"))),
        Err(TransportError::RedirectRefused(_))
    ));
    let mut cut = transport.get(&get(format!("{base}/cut")))?;
    assert!(cut.body.read_to_end(&mut Vec::new()).is_err());

    let strict = ReqwestUpdateTransport::new(rt.handle().clone(), false)?;
    let with_user = base.replace("http://", "http://user:hunter2@");
    for (transport, url) in [
        (&transport, "http://updates.piluz.test/ok".to_owned()),
        (&transport, with_user),
        (
            &transport,
            "https://user:hunter2@updates.piluz.test/".to_owned(),
        ),
        (&strict, format!("{base}/ok?q=1")),
    ] {
        match transport.get(&get(url.as_str())) {
            Err(TransportError::Policy(why)) => assert!(!why.contains("hunter2"), "{why}"),
            Err(other) => panic!("{url}: {other:?}"),
            Ok(_) => panic!("{url} fetched"),
        }
    }
    let refused = TcpListener::bind("127.0.0.1:0")?.local_addr()?;
    match transport.get(&get(format!("http://{refused}/x?tok={MANIFEST_SECRET}#f"))) {
        Err(TransportError::Network(why)) => {
            assert!(
                !why.contains(MANIFEST_SECRET) && !why.contains("127.0.0.1"),
                "{why}"
            );
        }
        Err(other) => panic!("{other:?}"),
        Ok(_) => panic!("fetched from a closed port"),
    }

    // The whole updater over loopback HTTP: an unsigned and a badly signed release.
    let data = tempfile::tempdir()?;
    for (path, expected) in [
        ("unsigned.json", "missing required Ed25519 signature"),
        ("bad-signature.json", "signature"),
    ] {
        let updater = loopback_updater(transport.clone(), format!("{base}/{path}"), data.path());
        let Err(err) = updater.check_for_updates() else {
            panic!("{path} accepted");
        };
        let text = err.to_string();
        assert!(text.contains(expected), "{path}: {text}");
        assert!(!text.contains(MANIFEST_SECRET), "{path}: {text}");
    }

    // The notice in the host.
    let mut bench = Bench::new();
    bench.host.trigger_update_check();
    bench.host.poll_once();
    assert_eq!(
        bench.host.view.shared.available_update, None,
        "no updater set"
    );

    let updater = MemoryUpdater::new();
    bench.host.set_updater(Arc::new(updater.clone()));
    let offer = |notes: Option<&str>| UpdateInfo {
        version: "9.9.9".to_owned(),
        notes_url: notes.map(str::to_owned),
        blocked_after_rollback: false,
    };
    let good = "https://piluz.zune.test/releases/9.9.9";
    for (notes, opens) in [
        (Some(good), true),
        (None, false),
        (Some("javascript:alert(1)"), false),
        (Some("http://evil.test/notes"), false),
        (Some("https://user:hunter2@evil.test/notes"), false),
        (Some("https://user@evil.test/notes"), false),
        (Some("file:///etc/passwd"), false),
        (Some("not a url"), false),
    ] {
        updater.set_update(Some(offer(notes)))?;
        bench.host.trigger_update_check();
        bench.wait("update notice", |b| {
            b.host
                .view
                .shared
                .available_update
                .as_ref()
                .is_some_and(|u| u.version == "9.9.9" && u.notes_url.as_deref() == notes)
        });
        bench.opened.lock().unwrap().clear();
        bench
            .host
            .view
            .push_intent(zui::HostIntent::Update(zui::UpdateIntent::OpenNotes));
        bench.host.poll_once();
        assert!(bench.host.view.pending_intents().is_empty());
        let expected: Vec<String> = notes
            .filter(|_| opens)
            .map(str::to_owned)
            .into_iter()
            .collect();
        assert_eq!(bench.opened(), expected, "{notes:?}");
    }
    updater.set_update(None)?;
    bench.host.trigger_update_check();
    bench.wait("notice withdrawn", |b| {
        b.host.view.shared.available_update.is_none()
    });

    // An offline scene never asks.
    let checks = updater.check_count();
    bench.host.show_demo_login_sso();
    bench.host.trigger_update_check();
    std::thread::sleep(Duration::from_millis(30));
    assert_eq!(updater.check_count(), checks);
    Ok(())
}

#[test]
fn the_update_notice_installs_only_what_this_copy_can_replace() -> TestResult {
    let mut bench = Bench::new();
    let updater = MemoryUpdater::with_update(UpdateInfo {
        version: "9.9.9".to_owned(),
        notes_url: Some("https://piluz.zune.test/releases/9.9.9".to_owned()),
        blocked_after_rollback: false,
    });
    bench.host.set_updater(Arc::new(updater.clone()));
    let install = |b: &Bench| {
        b.host
            .view
            .shared
            .available_update
            .as_ref()
            .map(|u| u.install)
    };
    let check = |bench: &mut Bench, expected: UpdateInstall| {
        bench.host.view.shared.available_update = None;
        bench.host.trigger_update_check();
        bench.wait("update notice", |b| install(b) == Some(expected));
    };
    let click = |bench: &mut Bench| {
        bench
            .host
            .view
            .push_intent(zui::HostIntent::Update(zui::UpdateIntent::Install));
        bench.host.poll_once();
        assert!(bench.host.view.pending_intents().is_empty());
    };

    // This copy cannot be replaced, so the click has nothing to do.
    check(&mut bench, UpdateInstall::Manual);
    click(&mut bench);
    assert_eq!(install(&bench), Some(UpdateInstall::Manual));

    updater.set_can_self_update(true);
    check(&mut bench, UpdateInstall::Available);
    click(&mut bench);
    bench.wait("downloaded", |b| install(b) == Some(UpdateInstall::Ready));
    assert_eq!(updater.applied_count(), 0);
    // A later check does not take the downloaded release away.
    updater.set_update(None)?;
    let checks = updater.check_count();
    bench.host.trigger_update_check();
    bench.wait("another check", |_| updater.check_count() > checks);
    for _ in 0..50 {
        bench.host.poll_once();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(install(&bench), Some(UpdateInstall::Ready));
    assert!(!bench.host.take_quit_request());
    click(&mut bench);
    bench.wait("applied", |_| updater.applied_count() == 1);
    let deadline = Instant::now() + TIMEOUT;
    while !bench.host.take_quit_request() {
        assert!(Instant::now() < deadline, "no quit request");
        bench.host.poll_once();
    }
    assert!(!bench.host.take_quit_request());
    assert_eq!(bench.opened(), Vec::<String>::new());

    // An offline scene never installs.
    updater.set_update(Some(UpdateInfo {
        version: "9.9.9".to_owned(),
        notes_url: None,
        blocked_after_rollback: false,
    }))?;
    check(&mut bench, UpdateInstall::Available);
    let notice = bench.host.view.shared.available_update.clone();
    bench.host.show_demo_login_sso();
    bench.host.view.shared.available_update = notice;
    click(&mut bench);
    assert_eq!(install(&bench), Some(UpdateInstall::Available));
    Ok(())
}

#[test]
fn a_rolled_back_release_is_not_offered_for_install() -> TestResult {
    let mut bench = Bench::new();
    let offer = |version: &str, blocked: bool| UpdateInfo {
        version: version.to_owned(),
        notes_url: Some("https://piluz.zune.test/releases/9.9.9".to_owned()),
        blocked_after_rollback: blocked,
    };
    let updater = MemoryUpdater::with_update(offer("9.9.9", true));
    updater.set_can_self_update(true);
    bench.host.set_updater(Arc::new(updater.clone()));
    let install = |b: &Bench| {
        b.host
            .view
            .shared
            .available_update
            .as_ref()
            .map(|u| u.install)
    };
    let check = |bench: &mut Bench, expected: UpdateInstall| {
        bench.host.view.shared.available_update = None;
        bench.host.trigger_update_check();
        bench.wait("update notice", |b| install(b) == Some(expected));
    };

    check(&mut bench, UpdateInstall::RolledBack);
    bench
        .host
        .view
        .push_intent(zui::HostIntent::Update(zui::UpdateIntent::Install));
    bench.host.poll_once();
    assert_eq!(install(&bench), Some(UpdateInstall::RolledBack));
    // The release notes still open.
    bench
        .host
        .view
        .push_intent(zui::HostIntent::Update(zui::UpdateIntent::OpenNotes));
    bench.host.poll_once();
    assert_eq!(bench.opened(), ["https://piluz.zune.test/releases/9.9.9"]);

    // Blocked only after the notice was shown.
    updater.set_update(Some(offer("9.9.9", false)))?;
    check(&mut bench, UpdateInstall::Available);
    updater.set_update(Some(offer("9.9.9", true)))?;
    bench
        .host
        .view
        .push_intent(zui::HostIntent::Update(zui::UpdateIntent::Install));
    bench.wait("the refusal", |b| {
        install(b) == Some(UpdateInstall::RolledBack)
    });

    // Any other release installs.
    updater.set_update(Some(offer("9.9.10", false)))?;
    check(&mut bench, UpdateInstall::Available);
    assert_eq!(updater.applied_count(), 0);
    Ok(())
}

/// Runs the real binary as the update helper while something listens on Piluz's
/// single-instance socket, which the version being replaced does until it exits.
#[cfg(target_os = "linux")]
#[test]
fn the_piluz_binary_applies_an_update_beside_a_running_piluz() -> TestResult {
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::os::unix::net::UnixListener;
    use std::process::{Command, Stdio};

    let dir = tempfile::tempdir()?;
    let home = dir.path().join("home");
    let apps = home.join("apps");
    let dest = apps.join("piluz");
    let updates = dir.path().join("data/updates");
    let ready = updates.join("ready-1-1");
    let staged = ready.join("unpacked");
    let runtime = dir.path().join("run");
    fs::create_dir_all(&runtime)?;
    for (root, text) in [(&dest, "old"), (&staged, "new")] {
        fs::create_dir_all(root.join("bin"))?;
        fs::write(root.join("bin/piluz"), text)?;
        fs::set_permissions(root.join("bin/piluz"), fs::Permissions::from_mode(0o755))?;
        fs::write(
            root.join("install.json"),
            r#"{"schema":1,"channel":"stable","installed_at":1,"xdg_registered":false,"installed_icons":[]}"#,
        )?;
    }
    for private in [&updates, &ready, &runtime] {
        fs::set_permissions(private, fs::Permissions::from_mode(0o700))?;
    }
    for shared in [&home, &apps, &dest] {
        fs::set_permissions(shared, fs::Permissions::from_mode(0o755))?;
    }
    let running = UnixListener::bind(
        runtime.join(format!("rune-instance-{}.sock", zplatform::APP_IDENTITY_ID)),
    )?;
    running.set_nonblocking(true)?;

    let mut old = Command::new("true").spawn()?;
    let old_pid = old.id();
    old.wait()?;
    let parent = fs::metadata(&apps)?;
    let binary = fs::metadata(staged.join("bin/piluz"))?;
    let ctime = binary.ctime() * 1_000_000_000 + binary.ctime_nsec();
    let mut helper = Command::new(env!("CARGO_BIN_EXE_piluz"))
        .arg("--apply-update")
        .args(["--wait", &old_pid.to_string()])
        .arg("--dest")
        .arg(&dest)
        .arg("--ready-dir")
        .arg(&ready)
        .args(["--staged-name", "unpacked"])
        .args(["--parent-dev", &parent.dev().to_string()])
        .args(["--parent-ino", &parent.ino().to_string()])
        .args(["--staged-dev", &binary.dev().to_string()])
        .args(["--staged-ino", &binary.ino().to_string()])
        .args(["--staged-size", &binary.size().to_string()])
        .args(["--staged-ctime", &ctime.to_string()])
        .args(["--version", "9.9.9", "--sha256", &"ab".repeat(32)])
        .arg("--updates")
        .arg(&updates)
        .arg("--cwd")
        .arg(dir.path())
        .args(["--unpacked", "--bin-name", "piluz", "--"])
        .env_clear()
        .env("HOME", &home)
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("PILUZ_DATA_DIR", dir.path().join("data"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()?;
    let deadline = Instant::now() + TIMEOUT;
    let status = loop {
        if let Some(status) = helper.try_wait()? {
            break status;
        }
        if Instant::now() > deadline {
            helper.kill()?;
            panic!("the helper did not exit");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(status.success(), "{status}");
    assert_eq!(fs::read_to_string(dest.join("bin/piluz"))?, "new");
    // It neither handed its launch to the running Piluz nor started a second one.
    let accepted = running.accept().map(|_| ());
    assert_eq!(
        accepted.map_err(|e| e.kind()),
        Err(io::ErrorKind::WouldBlock)
    );
    let data: Vec<_> = fs::read_dir(dir.path().join("data"))?
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert_eq!(data, ["updates"]);
    Ok(())
}

/// Runs the real binary with `--help` while something listens on Piluz's single-instance socket,
/// which a running Piluz does.
#[cfg(target_os = "linux")]
#[test]
fn the_piluz_binary_prints_help_without_touching_a_running_piluz() -> TestResult {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    use std::process::{Command, Output, Stdio};

    let dir = tempfile::tempdir()?;
    let home = dir.path().join("home");
    let runtime = dir.path().join("run");
    let data = dir.path().join("data");
    for private in [&home, &runtime] {
        fs::create_dir(private)?;
        fs::set_permissions(private, fs::Permissions::from_mode(0o700))?;
    }
    let running = UnixListener::bind(
        runtime.join(format!("rune-instance-{}.sock", zplatform::APP_IDENTITY_ID)),
    )?;
    running.set_nonblocking(true)?;

    let run = |args: &[&str]| -> Result<Output, Box<dyn std::error::Error>> {
        let mut piluz = Command::new(env!("CARGO_BIN_EXE_piluz"))
            .args(args)
            .env_clear()
            .env("HOME", &home)
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("PILUZ_DATA_DIR", &data)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let deadline = Instant::now() + TIMEOUT;
        while piluz.try_wait()?.is_none() {
            if Instant::now() > deadline {
                piluz.kill()?;
                piluz.wait()?;
                return Err(format!("{args:?} did not exit").into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(piluz.wait_with_output()?)
    };

    for flag in ["--help", "-h"] {
        let output = run(&[flag])?;
        let stdout = String::from_utf8(output.stdout)?;
        assert_eq!(output.status.code(), Some(0), "{flag}");
        assert!(
            stdout.starts_with("Usage: piluz [OPTIONS] [URL]\n"),
            "{flag}: {stdout}"
        );
        for name in [
            "\n  -h, --help ",
            "\n  -V, --version ",
            "\n  --install-linux ",
            "\n  --uninstall-linux ",
            "\n  PILUZ_DATA_DIR ",
            "\n  PILUZ_LOG ",
        ] {
            assert!(stdout.contains(name), "{flag}: no {name:?} in {stdout}");
        }
        // Logging had not started.
        assert_eq!(String::from_utf8(output.stderr)?, "", "{flag}");
    }
    // The update helper keeps its own arguments, and refuses these.
    let helper = run(&["--apply-update", "--help"])?;
    assert!(!helper.status.success(), "{}", helper.status);
    assert_eq!(String::from_utf8(helper.stdout)?, "");

    // No launch was handed to the running Piluz, and nothing was written.
    let accepted = running.accept().map(|_| ());
    assert_eq!(
        accepted.map_err(|e| e.kind()),
        Err(io::ErrorKind::WouldBlock)
    );
    assert!(!data.exists());
    assert_eq!(fs::read_dir(&home)?.count(), 0);
    Ok(())
}

/// The request heads one server received, lowercased.
type Heads = Arc<Mutex<Vec<String>>>;

/// [`serve`], also recording what each request sent.
fn serve_recorded(respond: impl Fn(&str) -> Vec<u8> + Send + 'static) -> (String, Heads) {
    let heads = Heads::default();
    let seen = heads.clone();
    let base = serve_heads(move |head| {
        seen.lock().unwrap().push(head.to_ascii_lowercase());
        respond(path_in(head))
    });
    (base, heads)
}

fn redirect_to(location: &str) -> Vec<u8> {
    response("302 Found", &format!("Location: {location}\r\n"), b"")
}

/// The error for `url`, which must be a refused redirect that repeats nothing of its target.
fn refused_redirect(transport: &ReqwestUpdateTransport, url: &str) -> String {
    match transport.get(&get(url)) {
        Err(err @ TransportError::RedirectRefused(_)) => {
            let text = format!("{err} {err:?}");
            for part in [MANIFEST_SECRET, "evil.test", "127.0.0.1", "tok="] {
                assert!(!text.contains(part), "{url}: {text}");
            }
            text
        }
        Err(other) => panic!("{url}: {other:?}"),
        Ok(answer) => panic!("{url} answered HTTP {}", answer.status),
    }
}

#[test]
fn updater_follows_redirects_to_listed_hosts_only() -> TestResult {
    log_capture();
    let rt = tokio_rt();
    let big: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
    let big_body = big.clone();
    let (assets, assets_heads) = serve_recorded(move |path| match path {
        "/asset?sig=1" => redirect_to("final"),
        "/final" => response("200 OK", "X-Piluz: asset\r\n", &big_body),
        _ => response("404 Not Found", "", b""),
    });
    let asset_url = format!("{assets}/asset?sig=1");
    let (base, heads) = serve_recorded(move |path| match path {
        "/latest/file" => redirect_to("../v1/file"),
        "/v1/file" => redirect_to(&asset_url),
        "/moved/301" => response("301 Moved Permanently", "Location: /ok\r\n", b""),
        "/moved/303" => response("303 See Other", "Location: /ok\r\n", b""),
        "/moved/307" => response("307 Temporary Redirect", "Location: /ok\r\n", b""),
        "/moved/308" => response("308 Permanent Redirect", "Location: /ok\r\n", b""),
        "/moved/300" => response("300 Multiple Choices", "Location: /ok\r\n", b""),
        "/moved/304" => {
            b"HTTP/1.1 304 Not Modified\r\nLocation: /ok\r\nConnection: close\r\n\r\n".to_vec()
        }
        "/ok" => response("200 OK", "", b"ok"),
        "/evil" => redirect_to(&format!("https://evil.test/x?tok={MANIFEST_SECRET}")),
        "/nowhere" => response("302 Found", "", b""),
        "/latin1" => {
            let mut out = b"HTTP/1.1 302 Found\r\nContent-Length: 0\r\nLocation: /ok".to_vec();
            out.extend_from_slice(b"\xe9\r\nConnection: close\r\n\r\n");
            out
        }
        "/loop" => redirect_to("/loop"),
        // `/hops/n` takes n redirects to reach `/hops/0`.
        "/hops/0" => response("200 OK", "", b"there"),
        hops => match hops
            .strip_prefix("/hops/")
            .and_then(|n| n.parse::<u32>().ok())
        {
            Some(n) => redirect_to(&format!("/hops/{}", n - 1)),
            None => response("404 Not Found", "", b""),
        },
    });
    let closed = ReqwestUpdateTransport::new(rt.handle().clone(), true)?;
    let open = closed.clone().with_redirect_hosts(["127.0.0.1"]);

    // Two hops on the first server, then two on another port.
    let request = HttpRequest {
        headers: vec![
            ("Authorization".to_owned(), "Bearer hunter2".to_owned()),
            ("X-Custom".to_owned(), "hunter2".to_owned()),
        ],
        ..get(format!("{base}/latest/file"))
    };
    let mut answer = open.get(&request)?;
    assert_eq!(answer.status, 200);
    assert_eq!(answer.header("x-piluz"), Some("asset"));
    let mut body = Vec::new();
    answer.body.read_to_end(&mut body)?;
    assert!(body == big, "the redirected body changed in transit");
    let paths = |heads: &Heads| -> Vec<String> {
        let heads = heads.lock().unwrap();
        heads.iter().map(|h| path_in(h).to_owned()).collect()
    };
    assert_eq!(paths(&heads), ["/latest/file", "/v1/file"]);
    for head in heads.lock().unwrap().iter() {
        assert!(head.contains("authorization: bearer hunter2"), "{head}");
        assert!(head.contains("x-custom: hunter2"), "{head}");
    }
    assert_eq!(paths(&assets_heads), ["/asset?sig=1", "/final"]);
    for head in assets_heads.lock().unwrap().iter() {
        assert!(!head.contains("hunter2"), "{head}");
        assert!(!head.contains("authorization") && !head.contains("x-custom"));
        assert!(head.contains("user-agent: piluz/"), "{head}");
    }

    for status in [301, 303, 307, 308] {
        let answer = open.get(&get(format!("{base}/moved/{status}")))?;
        assert_eq!(answer.status, 200, "HTTP {status}");
    }
    for status in [300, 304] {
        let text = refused_redirect(&open, &format!("{base}/moved/{status}"));
        assert!(text.contains(&format!("HTTP {status}")), "{text}");
    }

    // Five redirects are followed and a sixth is not.
    assert_eq!(open.get(&get(format!("{base}/hops/5")))?.status, 200);
    refused_redirect(&open, &format!("{base}/hops/6"));
    heads.lock().unwrap().clear();
    refused_redirect(&open, &format!("{base}/loop"));
    assert_eq!(heads.lock().unwrap().len(), 6);

    for path in ["/evil", "/nowhere", "/latin1"] {
        refused_redirect(&open, &format!("{base}{path}"));
    }

    // Without the server's own host on the list, nothing is requested after the first answer.
    let elsewhere = closed.clone().with_redirect_hosts(["updates.piluz.test"]);
    for transport in [&closed, &elsewhere] {
        heads.lock().unwrap().clear();
        refused_redirect(transport, &format!("{base}/latest/file"));
        assert_eq!(paths(&heads), ["/latest/file"]);
    }
    Ok(())
}

#[test]
fn redirects_share_one_request_timeout() -> TestResult {
    let rt = tokio_rt();
    let base = serve(|path| {
        std::thread::sleep(Duration::from_millis(400));
        match path {
            "/1" => redirect_to("/2"),
            "/2" => redirect_to("/3"),
            "/3" => redirect_to("/4"),
            _ => response("200 OK", "", b"late"),
        }
    });
    let transport =
        ReqwestUpdateTransport::new(rt.handle().clone(), true)?.with_redirect_hosts(["127.0.0.1"]);
    // Longer than each answer takes and shorter than the four together.
    let request = HttpRequest {
        timeout: Some(Duration::from_millis(1200)),
        ..get(format!("{base}/1"))
    };
    match transport.get(&request) {
        Err(TransportError::Network(why)) => {
            assert_eq!(why, "the update server took too long to answer");
        }
        Err(other) => panic!("{other:?}"),
        Ok(_) => panic!("each hop got a fresh timeout"),
    }
    Ok(())
}

#[test]
fn locale_wiring_and_m5_scenes() {
    log_capture();
    let data = tempfile::tempdir().expect("tempdir");
    let new_host = || {
        AppHost::new_offline(
            data.path().to_path_buf(),
            Arc::new(MemorySecretStore::new()),
        )
    };
    let mut host = new_host();
    assert_eq!(
        host.view.shared.locale, "en",
        "test hosts ignore the OS language"
    );
    for (langs, locale) in [
        (&["ar-EG"][..], "en"),
        (&["he-IL"], "en"),
        (&["pt-BR"], "pt"),
        (&["xx-YY", "ar-EG", "es"], "es"),
        (&["xx-YY"], "en"),
        (&[], "en"),
    ] {
        let langs: Vec<String> = langs.iter().map(|&l| l.to_owned()).collect();
        host.set_languages(&langs);
        assert_eq!(host.view.effective_locale(), locale, "{langs:?}");
        // A poll re-projects the view and keeps the locale.
        host.poll_once();
        assert_eq!(host.view.effective_locale(), locale, "{langs:?}");
    }

    type Scene = fn(&mut AppHost);
    let scenes: [(&str, Scene); 3] = [
        ("login-sso", AppHost::show_demo_login_sso),
        ("m5-rtl", AppHost::show_demo_rtl),
        ("login", AppHost::show_login),
    ];
    for (name, scene) in scenes {
        let mut host = new_host();
        host.set_languages(&["he-IL".to_owned()]);
        scene(&mut host);
        assert!(host.offline_scene, "{name}");
        host.start_url_schemes();
        host.start_runtime(None);
        let mut ui = Runtime::new(host, app::view, (1100.0, 760.0), Env::new(true, 1.0));
        for _ in 0..12 {
            ui.update(|host, _tx| {
                host.poll_once();
            });
            ui.settle_all();
            ui.frame(1.0 / 60.0);
        }
        assert_eq!(ui.state.view.effective_locale(), "en", "{name}");
        let issues: Vec<String> = ui
            .a11y_audit_with(&A11yAuditOptions::all())
            .iter()
            .map(|i| format!("{:?} key={:?} role={} {}", i.rule, i.key, i.role, i.detail))
            .collect();
        assert!(issues.is_empty(), "{name}: {issues:#?}");
        match name {
            "login-sso" => assert!(ui.find("sso-method-0").is_some(), "no SSO button"),
            "m5-rtl" => assert!(ui.find("messages").is_some(), "no message list"),
            _ => {}
        }
    }
}

#[test]
fn m5_ship_logs_redact_sso_otp_callbacks_keys_and_restore_tokens() -> TestResult {
    let logs = log_capture();
    let rt = tokio_rt();
    let server = spawn(&rt, FEATURE_LEVEL_13_5);
    let realm = server.url().to_string();
    let mut bench = Bench::new();

    // A refused callback first, whose URL must not reach the log either.
    bench.check_server(&realm);
    bench.scheme_action(UrlSchemeAction::OptInZulipSso);
    let refused_otp = bench.start_sso_for_otp(&realm);
    let refused = server.sso_callback_url(&"cd".repeat(32));
    assert!(bench.host.handle_incoming_url(&refused));
    assert!(!bench.host.handle_incoming_url(&refused));

    let (otp, callback) = sign_in_with_browser(&mut bench, &server);
    bench.scheme_action(UrlSchemeAction::RestoreZulipSso);

    // A signed-manifest check that fails, over a URL with a secret in its query.
    let base = serve(|_| response("200 OK", "", &manifest(None)));
    let transport = ReqwestUpdateTransport::new(rt.handle().clone(), true)?;
    let updater = loopback_updater(
        transport,
        format!("{base}/latest.json?tok={MANIFEST_SECRET}"),
        bench.data.path(),
    );
    bench.host.set_updater(Arc::new(updater));
    bench.host.trigger_update_check();
    let deadline = Instant::now() + TIMEOUT;
    while !logs.contents().contains("update check failed") {
        assert!(Instant::now() < deadline, "no failed check logged");
        bench.host.poll_once();
        std::thread::sleep(Duration::from_millis(5));
    }
    // And one that offers notes with a secret, both opened and refused.
    for notes in [
        format!("https://piluz.zune.test/notes?tok={NOTES_SECRET}"),
        format!("http://evil.test/notes?tok={NOTES_SECRET}"),
    ] {
        bench
            .host
            .set_updater(Arc::new(MemoryUpdater::with_update(UpdateInfo {
                version: "9.9.9".to_owned(),
                notes_url: Some(notes.clone()),
                blocked_after_rollback: false,
            })));
        bench.host.trigger_update_check();
        bench.wait("update notice", |b| {
            b.host
                .view
                .shared
                .available_update
                .as_ref()
                .is_some_and(|u| u.notes_url.as_deref() == Some(notes.as_str()))
        });
        bench
            .host
            .view
            .push_intent(zui::HostIntent::Update(zui::UpdateIntent::OpenNotes));
        bench.host.poll_once();
    }
    tracing::info!(target: "piluz", host = ?bench.host, login = ?bench.host.view.login, "state");
    drop(bench);

    let ciphertext = |url: &str| {
        Url::parse(url)
            .expect("callback URL")
            .query_pairs()
            .find(|(k, _)| k == "otp_encrypted_api_key")
            .map(|(_, v)| v.into_owned())
            .expect("otp_encrypted_api_key")
    };
    let query = callback.split_once('?').map(|(_, q)| q).expect("query");
    let out = logs.contents();
    for expected in [
        "browser sign-in started",
        "organization added",
        "sign-in callback refused",
        "refused to open an unsafe release notes link",
    ] {
        assert!(out.contains(expected), "capture missed {expected:?}");
    }
    for (what, secret) in [
        ("pad", otp.as_str()),
        ("refused pad", refused_otp.as_str()),
        ("ciphertext", ciphertext(&callback).as_str()),
        ("refused ciphertext", ciphertext(&refused).as_str()),
        ("API key", API_KEY),
        ("email", EMAIL),
        ("encoded email", "m5.owner%40zune.test"),
        ("restore token", RESTORE_TOKEN),
        ("callback query", query),
        ("callback URL", "zulip://login?"),
        ("pad parameter", "mobile_flow_otp="),
        ("notes secret", NOTES_SECRET),
        ("manifest secret", MANIFEST_SECRET),
        ("auth header", "Authorization"),
    ] {
        assert!(!out.contains(secret), "{what} leaked into the log");
    }
    Ok(())
}
