//! Runtime tests for watched pull-request polling, alerts, persistence, and cancellation.

use std::collections::VecDeque;
use std::sync::mpsc::{self, Sender};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use horizon_sync_protocol::{PullRequestReach, PullRequestRow, PullRequestState};
use ring::agreement::{UnparsedPublicKey, agree_ephemeral};
use serde::Deserialize;

use super::*;
use crate::push_alerts::relay::{SealedPushBody, tests::unseal_with_shared_secret};
use crate::push_alerts::watch::{
    PullRequestListSource, WATCH_FAST_INTERVAL_SECS, WATCH_MAX_AGE_SECS, WATCH_SLOW_INTERVAL_SECS, WATCH_YOUNG_AGE_SECS,
};
use crate::push_alerts::{ALERT_DELAY_SECS, ALERTS_PER_HOUR, PushAlertSnapshot, hash16};
use crate::repo_clone::{GhCall, GhError};
use crate::sync::pull_requests_node::PullRequestList;

type FetchResult = Result<PullRequestList, GhError>;
type QueuedResponses = Arc<Mutex<VecDeque<Option<FetchResult>>>>;
type StartedCalls = Arc<Mutex<Vec<(Sender<FetchResult>, Arc<AtomicBool>)>>>;
type TestEngine = RuntimeEngine<MockBroadcaster, MockTransport, MockPrSource>;

#[derive(Clone, Default)]
struct MockPrSource {
    responses: QueuedResponses,
    starts: StartedCalls,
    on_start: Arc<Mutex<Option<Sender<()>>>>,
}

impl MockPrSource {
    fn push_list(&self, rows: Vec<PullRequestRow>) {
        self.responses
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(Some(Ok(PullRequestList { rows, truncated: false })));
    }

    fn push_hanging(&self) {
        self.responses
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(None);
    }

    fn start_count(&self) -> usize {
        self.starts.lock().unwrap_or_else(PoisonError::into_inner).len()
    }

    fn complete(&self, index: usize, result: FetchResult) {
        let _ = self.starts.lock().unwrap_or_else(PoisonError::into_inner)[index]
            .0
            .send(result);
    }

    fn is_cancelled(&self, index: usize) -> bool {
        self.starts.lock().unwrap_or_else(PoisonError::into_inner)[index]
            .1
            .load(Ordering::Acquire)
    }
}

impl PullRequestListSource for MockPrSource {
    fn start(&self) -> GhCall<PullRequestList> {
        let (tx, rx) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let queued = self
            .responses
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front();
        match queued {
            Some(Some(res)) => {
                let _ = tx.send(res);
            }
            Some(None) => {}
            None => {
                let _ = tx.send(Ok(PullRequestList::default()));
            }
        }
        self.starts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((tx, Arc::clone(&cancelled)));
        if let Some(notify) = self.on_start.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
            let _ = notify.send(());
        }
        GhCall::from_channel(rx, cancelled)
    }
}

fn watch_cmd(req: &str, repo: &str, number: u64, watch: bool) -> PushAlertCommand {
    let kind = if watch {
        PushAlertCommandKind::WatchPullRequest
    } else {
        PushAlertCommandKind::UnwatchPullRequest
    };
    PushAlertCommand {
        node_id: "home-1".into(),
        request_id: req.into(),
        kind: kind as i32,
        repository: repo.into(),
        number,
        ..Default::default()
    }
}

fn merged(repo: &str, number: u64, title: &str, reach: PullRequestReach) -> PullRequestRow {
    PullRequestRow {
        repository: repo.into(),
        number,
        title: title.into(),
        state: PullRequestState::Merged as i32,
        reach: reach as i32,
        ..Default::default()
    }
}

fn engine_with(path: PathBuf, bc: MockBroadcaster, tx: MockTransport, src: MockPrSource) -> TestEngine {
    RuntimeEngine::load_or_init_with_source(path, "home-1".into(), bc, tx, src).expect("engine")
}

fn tick(engine: &mut TestEngine, now: u64) {
    engine.step(now, None, None, Vec::new(), &AtomicBool::new(false));
}

pub(super) fn register_with_key(
    quiet_hours: Option<WireQuietHours>,
) -> (PushTargetRegister, EphemeralPrivateKey, [u8; 32]) {
    let priv_key = EphemeralPrivateKey::generate(&X25519, &SystemRandom::new()).expect("x25519");
    let pub_key: [u8; 32] = priv_key
        .compute_public_key()
        .expect("pub")
        .as_ref()
        .try_into()
        .expect("32");
    let mut reg = sample_register(quiet_hours);
    reg.sealing_public_key = pub_key.to_vec();
    (reg, priv_key, pub_key)
}

pub(super) fn open_sealed(
    priv_key: EphemeralPrivateKey,
    pub_key: &[u8; 32],
    envelope: &serde_json::Value,
) -> SealedPushBody {
    let enc: [u8; 32] = URL_SAFE_NO_PAD
        .decode(envelope["enc"].as_str().expect("enc"))
        .expect("enc")
        .try_into()
        .expect("32");
    let ct = envelope["ct"].as_str().expect("ct");
    agree_ephemeral(priv_key, &UnparsedPublicKey::new(&X25519, &enc), |ss| {
        unseal_with_shared_secret(ss, &enc, pub_key, ct)
    })
    .expect("agree")
}

#[derive(Deserialize)]
struct EarlierPersistedPushState {
    signing_seed: [u8; 32],
    home_key_id: [u8; 16],
    target: Option<PushTarget>,
    scheduler: PushAlertSnapshot,
    #[serde(default)]
    pending_deliveries: Vec<PendingDelivery>,
    #[serde(default)]
    handled_open_prompt_ids: Vec<(String, String)>,
    #[serde(default)]
    seen_command_ids: Vec<String>,
}

#[test]
fn store_loads_in_both_directions_with_same_signing_key_and_restart_keeps_watches() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join(PUSH_ALERTS_FILENAME);
    let initial = PersistedPushState::generate().expect("gen");
    let mut old_json = serde_json::to_value(&initial).expect("json");
    old_json.as_object_mut().expect("obj").remove("watched_pull_requests");
    std::fs::write(&path, serde_json::to_vec(&old_json).expect("bytes")).expect("write");

    let src = MockPrSource::default();
    src.push_list(vec![merged(
        "example/app",
        12,
        "Wait",
        PullRequestReach::WaitsForTestBuild,
    )]);
    let mut engine = engine_with(path.clone(), MockBroadcaster::new(&[]), MockTransport::new(), src);
    assert_eq!(engine.persisted.signing_seed, initial.signing_seed);
    assert_eq!(engine.persisted.home_key_id, initial.home_key_id);
    assert!(engine.wire_state().watches_pull_requests);

    engine.handle_command(&watch_cmd("req-w1", "example/app", 12, true), 1_000);
    tick(&mut engine, 1_000);

    let raw = std::fs::read(&path).expect("read");
    let older: EarlierPersistedPushState = serde_json::from_slice(&raw).expect("old reads new");
    assert_eq!(older.signing_seed, initial.signing_seed);
    assert_eq!(older.home_key_id, initial.home_key_id);
    assert!(older.target.is_none() && older.pending_deliveries.is_empty() && older.handled_open_prompt_ids.is_empty());
    assert_eq!(older.scheduler, PushAlertSnapshot::default());
    assert_eq!(older.seen_command_ids, vec!["req-w1"]);

    let src2 = MockPrSource::default();
    let mut restarted = engine_with(path, MockBroadcaster::new(&[]), MockTransport::new(), src2.clone());
    assert_eq!(restarted.wire_state().watched_pull_requests.len(), 1);
    tick(&mut restarted, 1_010);
    assert_eq!(src2.start_count(), 1);
}

#[test]
fn check_cadence_single_flight_failure_and_empty_or_ready_skip() {
    let dir = tempdir().expect("tempdir");
    let src = MockPrSource::default();
    let mut engine = engine_with(
        dir.path().join(PUSH_ALERTS_FILENAME),
        MockBroadcaster::new(&[]),
        MockTransport::new(),
        src.clone(),
    );

    tick(&mut engine, 1_000);
    assert_eq!(src.start_count(), 0);

    src.push_list(vec![merged(
        "example/app",
        5,
        "Work",
        PullRequestReach::WaitsForTestBuild,
    )]);
    engine.handle_command(&watch_cmd("req-1", "example/app", 5, true), 10_000);
    tick(&mut engine, 10_000);
    assert_eq!(src.start_count(), 1);

    engine.handle_command(&watch_cmd("req-2", "example/app", 6, true), 10_010);
    tick(&mut engine, 10_010);
    tick(&mut engine, 10_000 + WATCH_FAST_INTERVAL_SECS - 1);
    assert_eq!(src.start_count(), 1);

    src.push_hanging();
    tick(&mut engine, 10_000 + WATCH_FAST_INTERVAL_SECS);
    tick(&mut engine, 10_000 + 3 * WATCH_FAST_INTERVAL_SECS);
    assert_eq!(src.start_count(), 2);
    src.complete(1, Err(GhError::TimedOut));
    let failed_at = 10_000 + 3 * WATCH_FAST_INTERVAL_SECS + 5;
    tick(&mut engine, failed_at);
    assert_eq!(engine.wire_state().watched_pull_requests.len(), 2);
    tick(&mut engine, failed_at + WATCH_FAST_INTERVAL_SECS - 1);
    assert_eq!(src.start_count(), 2);
    tick(&mut engine, failed_at + WATCH_FAST_INTERVAL_SECS);
    assert_eq!(src.start_count(), 3);

    let old_start = 10_010 + WATCH_YOUNG_AGE_SECS;
    tick(&mut engine, old_start);
    tick(&mut engine, old_start + WATCH_SLOW_INTERVAL_SECS - 1);
    assert_eq!(src.start_count(), 4);
    src.push_list(vec![
        merged("example/app", 5, "Five", PullRequestReach::InTestBuild),
        merged("example/app", 6, "Six", PullRequestReach::OnHome),
    ]);
    tick(&mut engine, old_start + WATCH_SLOW_INTERVAL_SECS);
    tick(&mut engine, old_start + 3 * WATCH_SLOW_INTERVAL_SECS);
    assert_eq!(src.start_count(), 5);

    engine.handle_command(&watch_cmd("req-u5", "example/app", 5, false), 90_000);
    engine.handle_command(&watch_cmd("req-7", "example/app", 7, true), 100_000);
    tick(&mut engine, 100_000 + WATCH_MAX_AGE_SECS + 1);
    assert!(!engine.wire_state().watched_pull_requests.iter().any(|p| p.number == 7));
}

#[test]
fn worker_does_not_wait_for_hanging_call_and_shutdown_cancels_it() {
    let dir = tempdir().expect("tempdir");
    let src = MockPrSource::default();
    src.push_hanging();
    let (started_tx, started_rx) = mpsc::channel();
    *src.on_start.lock().unwrap_or_else(PoisonError::into_inner) = Some(started_tx);

    let mut engine = engine_with(
        dir.path().join(PUSH_ALERTS_FILENAME),
        MockBroadcaster::new(&[]),
        MockTransport::new(),
        src.clone(),
    );
    engine.handle_command(&watch_cmd("req-hang", "example/app", 9, true), current_unix_secs());

    let (call_tx, call_rx) = mpsc::sync_channel(4);
    let inbox = Arc::new(Mutex::new(None));
    let notices = Mutex::new(None);
    let signals = SharedSignals {
        last_local_input_secs: AtomicU64::new(0),
        has_target: AtomicBool::new(false),
    };
    let stop = Arc::new(AtomicBool::new(false));
    let done = Arc::new((Mutex::new(false), Condvar::new()));
    let worker = {
        let (inbox, stop, done) = (Arc::clone(&inbox), Arc::clone(&stop), Arc::clone(&done));
        thread::spawn(move || run_worker(engine, &call_rx, &inbox, &notices, &signals, &stop, &done))
    };

    started_rx.recv_timeout(Duration::from_secs(2)).expect("started");
    assert!(!src.is_cancelled(0));
    stop.store(true, Ordering::Release);
    drop(call_tx);
    let guard = done.0.lock().unwrap_or_else(PoisonError::into_inner);
    let (finished, _) = done
        .1
        .wait_timeout_while(guard, Duration::from_secs(2), |d| !*d)
        .unwrap_or_else(PoisonError::into_inner);
    assert!(*finished);
    drop(finished);
    worker.join().expect("join");
    assert!(src.is_cancelled(0));
}

#[test]
fn ready_alert_seals_fields_ignores_presence_and_keeps_badge_unchanged() {
    let dir = tempdir().expect("tempdir");
    let stop = AtomicBool::new(false);
    let (bc, tx, src) = (MockBroadcaster::new(&[]), MockTransport::new(), MockPrSource::default());
    let mut engine = engine_with(
        dir.path().join(PUSH_ALERTS_FILENAME),
        bc.clone(),
        tx.clone(),
        src.clone(),
    );
    let (reg, priv_key, pub_key) = register_with_key(None);
    engine.handle_register(reg, OWNER);

    let prompts = vec![sample_prompt("p1", "panel-1"), sample_prompt("p2", "panel-2")];
    engine.step(1_000, None, Some(prompts), Vec::new(), &stop);
    tick(&mut engine, 1_000 + ALERT_DELAY_SECS);
    assert_eq!(tx.sent_count(), 2);

    bc.set_present(&[OWNER]);
    src.push_list(vec![merged(
        "example/app",
        42,
        "Fix\tlogin\nflow",
        PullRequestReach::InTestBuild,
    )]);
    engine.handle_command(&watch_cmd("req-42", "example/app", 42, true), 2_000);
    engine.step(2_000, Some(1_999), None, Vec::new(), &stop);

    assert_eq!(tx.sent_count(), 3);
    let body = &tx.sent_bodies()[2];
    assert_eq!(
        (body["badge"].as_u64(), body["remove"].as_bool()),
        (Some(2), Some(false))
    );
    assert_eq!(
        body["panel_collapse_id"],
        URL_SAFE_NO_PAD.encode(hash16("pull:example/app#42"))
    );
    let sealed = open_sealed(priv_key, &pub_key, body);
    assert_eq!(sealed.panel_label, "Fix login flow");
    assert_eq!(sealed.workspace_label, None);
    assert_eq!(sealed.prompt_label, "Ready to try in a test build");
    assert_eq!(sealed.kind.as_deref(), Some("ready"));
    assert_eq!(sealed.repository.as_deref(), Some("example/app"));
    assert_eq!(sealed.number, Some(42));
    assert_eq!(
        (
            sealed.panel_unhandled_count,
            sealed.home_unhandled_count,
            sealed.digest_count
        ),
        (0, 2, 1)
    );
    assert_eq!(
        (
            engine.wire_state().unhandled.len(),
            engine.wire_state().watched_pull_requests.len()
        ),
        (2, 0)
    );

    let (reg2, priv_key2, pub_key2) = register_with_key(None);
    engine.handle_register(reg2, OWNER);
    src.push_list(vec![merged("example/home", 99, "Ship watch", PullRequestReach::OnHome)]);
    engine.handle_command(&watch_cmd("req-99", "example/home", 99, true), 2_200);
    engine.step(2_200, Some(2_199), None, Vec::new(), &stop);
    let sealed2 = open_sealed(priv_key2, &pub_key2, &tx.sent_bodies()[3]);
    assert_eq!(sealed2.prompt_label, "Ready to try on this home");
    assert_eq!(
        (sealed2.kind.as_deref(), sealed2.repository.as_deref(), sealed2.number),
        (Some("ready"), Some("example/home"), Some(99))
    );
}

#[test]
fn ready_alert_waits_for_quiet_hours_and_target_and_ignores_hourly_cap() {
    let dir = tempdir().expect("tempdir");
    let stop = AtomicBool::new(false);
    let (tx, src) = (MockTransport::new(), MockPrSource::default());
    let mut engine = engine_with(
        dir.path().join(PUSH_ALERTS_FILENAME),
        MockBroadcaster::new(&[]),
        tx.clone(),
        src.clone(),
    );

    src.push_list(vec![merged("example/app", 10, "Ready", PullRequestReach::InTestBuild)]);
    engine.handle_command(&watch_cmd("req-10", "example/app", 10, true), 1_000);
    tick(&mut engine, 1_000);
    assert_eq!(
        (tx.sent_count(), engine.wire_state().watched_pull_requests.len()),
        (0, 1)
    );

    let qh = WireQuietHours {
        enabled: true,
        start_minute: 0,
        end_minute: 6 * 60,
        timezone: "UTC".into(),
    };
    engine.handle_register(register_with_key(Some(qh)).0, OWNER);
    tick(&mut engine, 86_400 + 3_600);
    assert_eq!(
        (tx.sent_count(), engine.wire_state().watched_pull_requests.len()),
        (0, 1)
    );

    let quiet_end = 86_400 + 6 * 3_600;
    tick(&mut engine, quiet_end);
    assert_eq!(
        (tx.sent_count(), engine.wire_state().watched_pull_requests.len()),
        (1, 0)
    );

    let prompts: Vec<PromptInput> = (0..ALERTS_PER_HOUR)
        .map(|i| sample_prompt(&format!("p-{i}"), &format!("panel-{i}")))
        .collect();
    engine.step(quiet_end + 10, None, Some(prompts), Vec::new(), &stop);
    for _ in 0..4 {
        tick(&mut engine, quiet_end + 10 + ALERT_DELAY_SECS);
    }
    assert_eq!(tx.sent_count(), ALERTS_PER_HOUR);

    src.push_list(vec![merged(
        "example/app",
        11,
        "Past cap",
        PullRequestReach::InTestBuild,
    )]);
    let after_cap = quiet_end + WATCH_FAST_INTERVAL_SECS + 100;
    engine.handle_command(&watch_cmd("req-11", "example/app", 11, true), after_cap);
    tick(&mut engine, after_cap);
    assert_eq!(tx.sent_count(), ALERTS_PER_HOUR + 1);
}

#[test]
fn two_ready_at_once_send_together_and_restart_never_sends_twice() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join(PUSH_ALERTS_FILENAME);
    let (tx, src) = (MockTransport::new(), MockPrSource::default());
    let mut engine = engine_with(path.clone(), MockBroadcaster::new(&[]), tx.clone(), src.clone());
    engine.handle_register(register_with_key(None).0, OWNER);

    let rows = vec![
        merged("example/app", 1, "First", PullRequestReach::InTestBuild),
        merged("example/app", 2, "Second", PullRequestReach::OnHome),
    ];
    src.push_list(rows.clone());
    engine.handle_command(&watch_cmd("req-1", "example/app", 1, true), 1_000);
    engine.handle_command(&watch_cmd("req-2", "example/app", 2, true), 1_000);
    tick(&mut engine, 1_000);

    let bodies = tx.sent_bodies();
    assert_eq!(bodies.len(), 2);
    assert_eq!(
        (bodies[0]["sound"].as_bool(), bodies[1]["sound"].as_bool()),
        (Some(true), Some(false))
    );
    assert_ne!(bodies[0]["panel_collapse_id"], bodies[1]["panel_collapse_id"]);
    assert!(engine.wire_state().watched_pull_requests.is_empty());

    let (tx2, src2) = (MockTransport::new(), MockPrSource::default());
    src2.push_list(rows);
    let mut restarted = engine_with(path, MockBroadcaster::new(&[]), tx2.clone(), src2.clone());
    tick(&mut restarted, 2_000);
    assert_eq!((tx2.sent_count(), src2.start_count()), (0, 0));
}
