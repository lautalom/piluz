//! Presence reports and fetches of the newest Direct Messages by `AccountSupervisor`.

use std::error::Error;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use zapi::{
    GetMessagesQuery, NarrowTerm, RegisterRequest, UpdatePresenceResponse, UserPresenceDto,
    ZulipClient,
};
use zmock::{FEATURE_LEVEL_13_5, Fault, MockConfig, MockServer};
use zmodel::AccountId;
use zsync::{AccountSupervisor, ConnectionState, SyncCommand, SyncConfig, SyncSignal};

type TestResult = Result<(), Box<dyn Error>>;

/// Upper bound for any single wait.
const WAIT: Duration = Duration::from_secs(20);
const PRESENCE: &str = "/api/v1/users/me/presence";
const MESSAGES: &str = "/api/v1/messages";
const FRIEND: u64 = 11;
/// The error text of a command cut off when the supervisor stops.
const CUT_OFF: &str = "stopped before finishing";

struct Session {
    server: MockServer,
    sup: AccountSupervisor,
    rx: mpsc::UnboundedReceiver<(AccountId, SyncSignal)>,
    seen: Vec<SyncSignal>,
}

/// Reports every 60 ms.
fn often() -> SyncConfig {
    SyncConfig {
        min_backoff: Duration::from_millis(20),
        max_backoff: Duration::from_millis(100),
        presence_poll_interval: Some(Duration::from_millis(60)),
        ..SyncConfig::default()
    }
}

/// One report per registration, since the next one is a minute away.
fn once() -> SyncConfig {
    SyncConfig {
        presence_poll_interval: None,
        ..often()
    }
}

impl Session {
    async fn start(
        config: SyncConfig,
        prepare: impl FnOnce(&MockServer),
    ) -> Result<Self, Box<dyn Error>> {
        let mut mock = MockConfig::new(FEATURE_LEVEL_13_5);
        mock.poll_wait = Duration::from_secs(60);
        let server = MockServer::spawn(mock).await?;
        prepare(&server);
        let client = ZulipClient::new(server.credentials())?;
        let (tx, rx) = mpsc::unbounded_channel();
        let sup = AccountSupervisor::spawn(
            AccountId("acct-presence".to_owned()),
            client,
            RegisterRequest::default(),
            config,
            tx,
        );
        let mut session = Self {
            server,
            sup,
            rx,
            seen: Vec::new(),
        };
        session.wait_for(1, is_connected).await?;
        Ok(session)
    }

    /// Receives signals until `n` of them, counted from the start, match `pred`.
    async fn wait_for(&mut self, n: usize, pred: impl Fn(&SyncSignal) -> bool) -> TestResult {
        let deadline = tokio::time::Instant::now() + WAIT;
        while self.count(&pred) < n {
            let item = tokio::time::timeout_at(deadline, self.rx.recv())
                .await
                .map_err(|_| format!("timed out; seen {:?}", self.seen))?;
            self.seen.push(item.ok_or("signal channel closed")?.1);
        }
        Ok(())
    }

    async fn collect_for(&mut self, time: Duration) -> TestResult {
        let deadline = tokio::time::Instant::now() + time;
        while let Ok(item) = tokio::time::timeout_at(deadline, self.rx.recv()).await {
            self.seen.push(item.ok_or("signal channel closed")?.1);
        }
        Ok(())
    }

    fn count(&self, pred: impl Fn(&SyncSignal) -> bool) -> usize {
        self.seen.iter().filter(|s| pred(s)).count()
    }

    fn answers(&self) -> Vec<&UpdatePresenceResponse> {
        self.seen
            .iter()
            .filter_map(|s| match s {
                SyncSignal::PresenceUpdated { response } => Some(response),
                _ => None,
            })
            .collect()
    }

    fn statuses(&self) -> Vec<String> {
        let requests = self.server.presence_requests();
        requests.into_iter().map(|r| r.status).collect()
    }

    /// Waits until the server has taken every queued fault, so faulted requests are in flight.
    async fn faults_taken(&self) -> TestResult {
        let deadline = Instant::now() + WAIT;
        while self.server.pending_faults() > 0 {
            if Instant::now() > deadline {
                return Err("faults were not taken".into());
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Ok(())
    }

    async fn stop(self) -> TestResult {
        tokio::time::timeout(WAIT, self.sup.shutdown()).await?;
        self.server.shutdown().await;
        Ok(())
    }
}

fn is_connected(s: &SyncSignal) -> bool {
    matches!(s, SyncSignal::ConnectionState(ConnectionState::Connected))
}

fn is_registered(s: &SyncSignal) -> bool {
    matches!(s, SyncSignal::Registered { .. })
}

fn is_answer(s: &SyncSignal) -> bool {
    matches!(s, SyncSignal::PresenceUpdated { .. })
}

fn is_error(s: &SyncSignal) -> bool {
    matches!(s, SyncSignal::Error(_))
}

fn is_dms_loaded(s: &SyncSignal) -> bool {
    matches!(s, SyncSignal::RecentDmsLoaded { .. })
}

fn is_dms_failed(s: &SyncSignal) -> bool {
    matches!(s, SyncSignal::RecentDmsFailed { .. })
}

fn seen_at(active: i64) -> UserPresenceDto {
    UserPresenceDto {
        active_timestamp: Some(active),
        idle_timestamp: None,
    }
}

fn fetch_dms() -> SyncCommand {
    SyncCommand::FetchRecentDms {
        query: GetMessagesQuery::newest(vec![NarrowTerm::is("dm")], 100),
    }
}

#[tokio::test]
async fn the_first_report_asks_for_everyone_and_later_ones_for_what_changed() -> TestResult {
    let mut s = Session::start(often(), |_| {}).await?;
    s.wait_for(2, is_answer).await?;
    let update_id = s.server.set_presence(FRIEND, seen_at(1_700_000_000));
    let friend = FRIEND.to_string();
    let is_friend = |s: &SyncSignal| {
        matches!(s, SyncSignal::PresenceUpdated { response }
            if response.presences.contains_key(&FRIEND.to_string()))
    };
    s.wait_for(1, is_friend).await?;
    let answers = s.answers();
    let answer = answers.last().ok_or("no answer")?;
    assert_eq!(answer.presences[&friend], seen_at(1_700_000_000));
    assert!(answer.presence_last_update_id >= Some(update_id));
    s.wait_for(s.answers().len() + 2, is_answer).await?;
    assert_eq!(s.count(is_friend), 1, "nobody is reported twice");

    let requests = s.server.presence_requests();
    assert_eq!(requests[0].last_update_id, Some(-1));
    assert!(requests.iter().all(|r| !r.ping_only));
    // Every report names the ID that the answer before it carried.
    for (answer, next) in s.answers().iter().zip(&requests[1..]) {
        assert_eq!(next.last_update_id, answer.presence_last_update_id);
    }
    s.stop().await
}

#[tokio::test]
async fn reports_go_on_from_the_presences_in_the_registration() -> TestResult {
    let mut s = Session::start(once(), |server| {
        server.set_presence(FRIEND, seen_at(1_700_000_000));
    })
    .await?;
    s.wait_for(1, is_answer).await?;
    assert_eq!(s.server.presence_requests()[0].last_update_id, Some(1));
    let answers = s.answers();
    assert!(!answers[0].presences.contains_key(&FRIEND.to_string()));
    s.stop().await
}

#[tokio::test]
async fn nothing_is_reported_while_the_organization_has_presence_disabled() -> TestResult {
    let mut s = Session::start(often(), |server| server.set_realm_presence_disabled(true)).await?;
    s.sup.send(SyncCommand::ReportActivity)?;
    s.collect_for(Duration::from_millis(400)).await?;
    assert!(s.server.presence_requests().is_empty());
    assert_eq!(s.count(is_answer), 0);

    // The next registration can turn it on.
    s.server.set_realm_presence_disabled(false);
    s.server.expire_all_queues();
    s.wait_for(1, is_answer).await?;
    s.stop().await
}

#[tokio::test]
async fn a_refused_report_quietly_ends_presence_for_the_queue() -> TestResult {
    for status in [400, 403] {
        let mut s = Session::start(often(), |server| {
            server.push_fault_for(PRESENCE, Fault::Status(status));
        })
        .await?;
        s.faults_taken().await?;
        s.sup.send(SyncCommand::ReportActivity)?;
        s.collect_for(Duration::from_millis(400)).await?;
        assert!(s.server.presence_requests().is_empty(), "{status}");
        assert_eq!(s.count(is_answer), 0, "{status}");
        assert_eq!(s.count(is_error), 0, "{status}");
        assert_eq!(s.count(is_connected), 1, "{status}: still connected");

        s.sup.send(fetch_dms())?;
        s.wait_for(1, is_dms_loaded).await?;
        s.server.expire_all_queues();
        s.wait_for(1, is_answer).await?;
        s.stop().await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_report_that_fails_otherwise_is_tried_again_at_the_next_interval() -> TestResult {
    let mut s = Session::start(often(), |server| {
        server.push_fault_for(PRESENCE, Fault::Status(500));
        server.push_fault_for(PRESENCE, Fault::DropConnection);
    })
    .await?;
    s.wait_for(1, is_answer).await?;
    assert_eq!(s.server.pending_faults(), 0);
    assert_eq!(s.count(is_error), 0);
    assert_eq!(s.count(is_connected), 1, "still connected");
    s.stop().await
}

#[tokio::test]
async fn a_rate_limited_report_waits_without_holding_back_fetches() -> TestResult {
    let mut s = Session::start(often(), |server| {
        server.push_fault_for(
            PRESENCE,
            Fault::RateLimit {
                retry_after_secs: 2,
            },
        );
    })
    .await?;
    s.faults_taken().await?;
    let limited = Instant::now();
    s.collect_for(Duration::from_millis(50)).await?;
    s.sup.send(fetch_dms())?;
    s.wait_for(1, is_dms_loaded).await?;
    assert!(limited.elapsed() < Duration::from_secs(1));
    assert_eq!(s.count(is_answer), 0);
    s.wait_for(1, is_answer).await?;
    assert!(limited.elapsed() >= Duration::from_millis(1_900));
    assert_eq!(s.count(is_error), 0);
    s.stop().await
}

/// `Retry-After` is about the client, so a new queue does not end it.
#[tokio::test]
async fn a_new_queue_waits_out_the_last_retry_after() -> TestResult {
    let mut s = Session::start(once(), |server| {
        server.push_fault_for(
            PRESENCE,
            Fault::RateLimit {
                retry_after_secs: 2,
            },
        );
    })
    .await?;
    s.faults_taken().await?;
    let limited = Instant::now();
    s.collect_for(Duration::from_millis(50)).await?;
    s.server.expire_all_queues();
    s.wait_for(2, is_registered).await?;
    assert!(limited.elapsed() < Duration::from_secs(1));
    assert_eq!(s.count(is_answer), 0);
    s.wait_for(1, is_answer).await?;
    assert!(limited.elapsed() >= Duration::from_millis(1_900));
    s.stop().await
}

#[tokio::test]
async fn activity_decides_between_active_and_idle() -> TestResult {
    let mut s = Session::start(often(), |_| {}).await?;
    s.wait_for(3, is_answer).await?;
    // Starting the app counts as activity once.
    assert_eq!(s.statuses()[..3], ["active", "idle", "idle"]);

    s.sup.send(SyncCommand::ReportActivity)?;
    let before = s.statuses().len();
    s.wait_for(before + 4, is_answer).await?;
    let requests = s.server.presence_requests();
    // The report after `before` can have been on its way already.
    for request in &requests[before + 1..] {
        assert_eq!(request.status, "active");
        assert!(request.new_user_input);
    }
    assert!(!requests[1].new_user_input);
    s.stop().await
}

#[tokio::test]
async fn a_new_queue_reports_at_once_and_asks_for_everyone_again() -> TestResult {
    let mut s = Session::start(once(), |_| {}).await?;
    s.wait_for(1, is_answer).await?;
    s.server.expire_all_queues();
    s.wait_for(2, is_registered).await?;
    s.wait_for(2, is_answer).await?;
    // The registration held the mock user's own presence, from the first report.
    let ids: Vec<_> = s
        .server
        .presence_requests()
        .iter()
        .map(|r| r.last_update_id)
        .collect();
    assert_eq!(ids, [Some(-1), Some(1)]);
    // Nobody touched the app since it started.
    assert_eq!(s.statuses(), ["active", "idle"]);
    assert!(!s.server.presence_requests()[1].new_user_input);
    s.stop().await
}

#[tokio::test]
async fn a_reconnect_does_not_make_an_idle_user_active() -> TestResult {
    let mut s = Session::start(often(), |_| {}).await?;
    s.wait_for(3, is_answer).await?;
    s.server.expire_all_queues();
    s.wait_for(2, is_registered).await?;
    let reports = s.server.presence_requests().len();
    s.wait_for(reports + 2, is_answer).await?;
    let requests = s.server.presence_requests();
    assert_eq!(requests[0].status, "active", "the start of the app");
    for request in &requests[1..] {
        assert_eq!(request.status, "idle");
        assert!(!request.new_user_input);
    }

    // Input from a moment ago still counts after another reconnect.
    s.sup.send(SyncCommand::ReportActivity)?;
    s.server.expire_all_queues();
    s.wait_for(3, is_registered).await?;
    let reports = s.server.presence_requests().len();
    s.wait_for(reports + 1, is_answer).await?;
    let requests = s.server.presence_requests();
    assert_eq!(requests[reports].status, "active");
    assert!(requests[reports].new_user_input);
    s.stop().await
}

/// A Session with a planned replacement done while a report was on its way. `during` runs on the
/// server between the two. Returns how many reports were answered before.
async fn replaced_during_a_report(
    during: impl FnOnce(&MockServer),
) -> Result<(Session, usize), Box<dyn Error>> {
    let config = SyncConfig {
        restart_reregister_delay: Duration::from_millis(20),
        ..often()
    };
    let mut s = Session::start(config, |_| {}).await?;
    s.wait_for(3, is_answer).await?;
    s.server
        .push_fault_for(PRESENCE, Fault::Delay(Duration::from_secs(60)));
    s.faults_taken().await?;
    let answered = s.server.presence_requests().len();
    during(&s.server);
    s.server.inject_upgrade(FEATURE_LEVEL_13_5 + 1);
    s.wait_for(2, is_registered).await?;
    let planned = |s: &SyncSignal| matches!(s, SyncSignal::Registered { planned_replacement, .. } if *planned_replacement);
    assert_eq!(s.count(planned), 1);
    // Sent again at once, long before the delay is over.
    s.wait_for(answered + 1, is_answer).await?;
    Ok((s, answered))
}

fn registered_update_id(s: &Session) -> Option<i64> {
    s.seen.iter().rev().find_map(|s| match s {
        SyncSignal::Registered { response, .. } => response.presence_last_update_id,
        _ => None,
    })
}

#[tokio::test]
async fn a_planned_replacement_goes_on_from_the_last_answer() -> TestResult {
    let (s, answered) = replaced_during_a_report(|server| {
        server.set_presence(FRIEND, seen_at(1_700_000_000));
    })
    .await?;
    let reached = s.answers()[answered - 1].presence_last_update_id;
    assert!(reached >= Some(3), "{reached:?}");
    assert!(registered_update_id(&s) > reached);
    let request = &s.server.presence_requests()[answered];
    assert_eq!(request.last_update_id, reached);
    // So what changed during the cut-off report arrives with the next one.
    let answers = s.answers();
    let friend = FRIEND.to_string();
    assert!(answers[answered].presences.contains_key(&friend));
    s.stop().await
}

#[tokio::test]
async fn a_planned_replacement_with_a_lower_id_starts_over_from_it() -> TestResult {
    let (s, answered) = replaced_during_a_report(|server| {
        server.forget_presence();
        server.set_presence(FRIEND, seen_at(1_700_000_000));
    })
    .await?;
    assert_eq!(registered_update_id(&s), Some(1));
    let request = &s.server.presence_requests()[answered];
    assert_eq!(request.last_update_id, Some(1));
    assert!(s.answers()[answered].presence_last_update_id >= Some(2));
    s.stop().await
}

#[tokio::test]
async fn no_report_is_sent_or_answered_after_the_supervisor_stops() -> TestResult {
    let mut s = Session::start(often(), |_| {}).await?;
    s.wait_for(1, is_answer).await?;
    s.server
        .push_fault_for(PRESENCE, Fault::Delay(Duration::from_secs(30)));
    s.faults_taken().await?;
    let stopping = Instant::now();
    tokio::time::timeout(WAIT, s.sup.shutdown()).await?;
    assert!(stopping.elapsed() < Duration::from_secs(5));
    let requests = s.server.request_count();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(s.server.request_count(), requests);
    s.server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn an_expired_queue_drops_the_report_in_flight() -> TestResult {
    let mut s = Session::start(once(), |server| {
        server.push_fault_for(PRESENCE, Fault::Delay(Duration::from_secs(30)));
    })
    .await?;
    s.faults_taken().await?;
    s.server.expire_all_queues();
    s.wait_for(1, |s| matches!(s, SyncSignal::QueueExpired))
        .await?;
    // Only the report of the new queue is answered, long before the delay is over.
    let expired = Instant::now();
    s.wait_for(1, is_answer).await?;
    assert!(expired.elapsed() < Duration::from_secs(10));
    s.collect_for(Duration::from_millis(100)).await?;
    assert_eq!(s.count(is_answer), 1);
    s.stop().await
}

#[tokio::test]
async fn an_outage_holds_reports_back_until_the_connection_is_back() -> TestResult {
    let mut s = Session::start(often(), |_| {}).await?;
    s.wait_for(1, is_answer).await?;
    s.server.set_blackout(Some(Fault::DropConnection));
    s.wait_for(1, |s| {
        matches!(
            s,
            SyncSignal::ConnectionState(ConnectionState::Backoff { .. })
        )
    })
    .await?;
    s.server.set_blackout(None);
    s.wait_for(2, is_connected).await?;
    let before = s.answers().len();
    s.wait_for(before + 2, is_answer).await?;
    s.stop().await
}

/// The computer may have been asleep, and only an answer says what time the server has.
#[tokio::test]
async fn a_queue_that_survived_an_outage_reports_at_once() -> TestResult {
    let mut s = Session::start(once(), |_| {}).await?;
    s.wait_for(1, is_answer).await?;
    let outage = async |s: &mut Session, n: usize| -> TestResult {
        s.server.set_blackout(Some(Fault::DropConnection));
        s.wait_for(n, |s| {
            matches!(
                s,
                SyncSignal::ConnectionState(ConnectionState::Backoff { .. })
            )
        })
        .await?;
        s.server.set_blackout(None);
        let connected = s.count(is_connected);
        s.wait_for(connected + 1, is_connected).await
    };
    outage(&mut s, 1).await?;
    s.wait_for(2, is_answer).await?;
    assert_eq!(s.count(is_registered), 1, "the queue is the same one");

    // `Retry-After` still counts.
    s.server.push_fault_for(
        PRESENCE,
        Fault::RateLimit {
            retry_after_secs: 60,
        },
    );
    let backoffs = s.count(|s| {
        matches!(
            s,
            SyncSignal::ConnectionState(ConnectionState::Backoff { .. })
        )
    });
    outage(&mut s, backoffs + 1).await?;
    s.faults_taken().await?;
    let backoffs = s.count(|s| {
        matches!(
            s,
            SyncSignal::ConnectionState(ConnectionState::Backoff { .. })
        )
    });
    outage(&mut s, backoffs + 1).await?;
    s.collect_for(Duration::from_millis(200)).await?;
    assert_eq!(s.count(is_answer), 2);
    s.stop().await
}

#[tokio::test]
async fn recent_dms_arrive_or_say_why_not() -> TestResult {
    let mut id = 0;
    let mut s = Session::start(once(), |server| {
        id = server.post_dm_as(FRIEND, "Mock Friend", &[FRIEND], "<p>hi</p>", &[]);
    })
    .await?;
    s.sup.send(fetch_dms())?;
    s.wait_for(1, is_dms_loaded).await?;
    let Some(SyncSignal::RecentDmsLoaded { response }) = s.seen.iter().find(|s| is_dms_loaded(s))
    else {
        return Err("no page".into());
    };
    assert!(response.messages.iter().any(|m| m.id == id));

    s.server.push_fault_for(MESSAGES, Fault::Status(500));
    s.sup.send(fetch_dms())?;
    s.wait_for(1, is_dms_failed).await?;
    assert!(
        s.seen
            .iter()
            .any(|s| matches!(s, SyncSignal::RecentDmsFailed { error } if error.contains("500")))
    );
    s.stop().await
}

#[tokio::test]
async fn an_expired_queue_drops_the_fetch_of_recent_dms() -> TestResult {
    let mut s = Session::start(once(), |_| {}).await?;
    s.server
        .push_fault_for(MESSAGES, Fault::Delay(Duration::from_millis(1_500)));
    s.sup.send(fetch_dms())?;
    s.faults_taken().await?;
    s.server.expire_all_queues();
    s.wait_for(2, is_registered).await?;
    // The model asks again after the registration, so the old page must not come as well.
    s.collect_for(Duration::from_millis(2_000)).await?;
    assert_eq!(s.count(is_dms_loaded) + s.count(is_dms_failed), 0);
    s.sup.send(fetch_dms())?;
    s.wait_for(1, is_dms_loaded).await?;
    s.stop().await
}

#[tokio::test]
async fn recent_dms_cut_off_by_a_rejected_key_are_reported_as_failed() -> TestResult {
    let mut s = Session::start(once(), |_| {}).await?;
    s.wait_for(1, is_answer).await?;
    s.server
        .push_fault_for(MESSAGES, Fault::Delay(Duration::from_secs(30)));
    s.sup.send(fetch_dms())?;
    s.faults_taken().await?;
    s.server.set_long_poll_fault(Some(Fault::Status(401)));
    s.wait_for(1, is_dms_failed).await?;
    assert!(
        s.seen
            .iter()
            .any(|s| matches!(s, SyncSignal::RecentDmsFailed { error } if error == CUT_OFF))
    );
    // Neither do reports go on.
    let reports = s.server.presence_requests().len();
    s.collect_for(Duration::from_millis(50)).await.ok();
    assert_eq!(s.server.presence_requests().len(), reports);
    s.stop().await
}
