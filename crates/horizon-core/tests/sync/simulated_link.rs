use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};

use horizon_core::sync::{
    HubLatencyEvent, ProfileName, SimulatedLinkRequest, SyncNodeCatalog, SyncPanelKind, SyncPanelRegistration,
    SyncPublisher, SyncPublisherConfig, SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig, SyncWorkspaceSummary,
};
use horizon_core::{OutputWake, Terminal, TerminalSpawnOptions};
use horizon_hub::{DEFAULT_FLUSH_INTERVAL_MS, HubConfig, start_hub, unix_now_ms};
use horizon_sync_protocol::{DeviceRole, PanelRef};
use tempfile::tempdir;

const fn ms(val: u64) -> Duration {
    Duration::from_millis(val)
}

/// The long-haul profile adds at least 260 ms to each round trip, so no measurement with it is shorter than this.
const SIMULATED_MIN: Duration = ms(240);

fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        sleep(ms(10));
    }
    pred()
}

fn connected_count(sub: &SyncSubscriber) -> usize {
    sub.hub_latency()
        .samples()
        .iter()
        .filter(|s| matches!(s.event, HubLatencyEvent::Connected))
        .count()
}

fn quickest_rtt_after_last_connect(sub: &SyncSubscriber) -> Option<Duration> {
    let history = sub.hub_latency();
    let samples = history.samples();
    let last_conn = samples
        .iter()
        .rposition(|s| matches!(s.event, HubLatencyEvent::Connected))?;
    let replies = samples.range(last_conn + 1..).filter_map(|s| match s.event {
        HubLatencyEvent::Reply(rtt) => Some(rtt),
        _ => None,
    });
    replies.min()
}

fn measure_echo(
    sub: &SyncSubscriber,
    mirror_term: &Terminal,
    wake_pair: &Arc<(Mutex<u64>, Condvar)>,
    token: &str,
) -> Duration {
    let started = Instant::now();
    mirror_term.write_input(format!("{token}\n").as_bytes());
    let deadline = started + Duration::from_secs(8);
    while Instant::now() < deadline {
        if sub
            .panel_mirror("home-a", "p-1")
            .is_some_and(|m| m.screen().is_some_and(|s| s.lines.iter().any(|l| l.contains(token))))
        {
            return started.elapsed();
        }
        let guard = wake_pair.0.lock().expect("wake lock");
        let _ = wake_pair.1.wait_timeout(guard, ms(10)).expect("wait");
    }
    panic!("timed out waiting for echo of {token}");
}

/// One slow echo says nothing about the link, because a busy computer can cause it. A simulated link delays each echo,
/// so one quick echo proves a direct link.
fn assert_direct_echo(
    sub: &SyncSubscriber,
    mirror_term: &Terminal,
    wake_pair: &Arc<(Mutex<u64>, Condvar)>,
    token: &str,
) {
    let mut echoes = Vec::new();
    for attempt in 0..10 {
        let echo = measure_echo(sub, mirror_term, wake_pair, &format!("{token}_{attempt}"));
        if echo < SIMULATED_MIN {
            return;
        }
        echoes.push(echo);
    }
    panic!("each echo of {token} on the direct link was delayed: {echoes:?}");
}

struct TestHarness {
    _dir: tempfile::TempDir,
    hub: horizon_hub::HubHandle,
    publisher: SyncPublisher,
    _term: Terminal,
    sub_tok: String,
    sub_cache: std::path::PathBuf,
}

impl TestHarness {
    fn start() -> Self {
        let dir = tempdir().expect("tempdir");
        let mut hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), dir.path().join("hub.sqlite"));
        hub_cfg.flush_interval = ms(DEFAULT_FLUSH_INTERVAL_MS);
        let hub = start_hub(&hub_cfg).expect("start hub");

        let node_tok = hub
            .with_store(|st| st.issue_device("dev-home", "Home", DeviceRole::Full, "home-a", unix_now_ms()))
            .expect("issue node")
            .bearer_token;
        let mut pub_cfg = SyncPublisherConfig::new(
            &format!("ws://{}/sync", hub.local_addr()),
            &node_tok,
            "dev-home",
            "home-a",
            "Home",
        );
        pub_cfg.poll_interval = ms(20);
        let publisher = SyncPublisher::start(pub_cfg).expect("start publisher");

        let term = spawn_echo_terminal();
        let ws = SyncWorkspaceSummary {
            workspace_id: "ws-1".into(),
            name: "Main".into(),
            cwd: "/tmp".into(),
            ..Default::default()
        };
        let cat = SyncNodeCatalog {
            workspaces: vec![ws],
            panels: vec![SyncPanelRegistration::new(
                "p-1",
                "ws-1",
                "Shell",
                SyncPanelKind::Shell,
                Some(term.sync_handle()),
            )],
            ..Default::default()
        };
        publisher.set_catalog(cat);

        let sub_tok = hub
            .with_store(|st| st.issue_device("dev-away", "Away", DeviceRole::Full, "", unix_now_ms()))
            .expect("issue sub")
            .bearer_token
            .to_string();
        let sub_cache = dir.path().join("sub.sqlite");

        Self {
            _dir: dir,
            hub,
            publisher,
            _term: term,
            sub_tok,
            sub_cache,
        }
    }

    fn subscriber_config(&self) -> SyncSubscriberConfig {
        let mut cfg = SyncSubscriberConfig::new(
            &format!("ws://{}/sync", self.hub.local_addr()),
            SyncSubscriberAuth::bearer(&self.sub_tok),
            self.sub_cache.clone(),
            "dev-away",
            "Away",
            DeviceRole::Full,
        );
        cfg.ping_interval = ms(1_000);
        cfg.silence_timeout = Duration::from_secs(10);
        cfg.poll_interval = ms(20);
        cfg.reconnect_min = ms(50);
        cfg.reconnect_max = ms(200);
        cfg
    }
}

fn spawn_echo_terminal() -> Terminal {
    Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".to_owned(), "stty -echo; printf 'READY\\n'; exec cat".to_owned()],
        cwd: None,
        rows: 10,
        cols: 60,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 120,
        window_id: 1,
        replay_bytes: Vec::new(),
        env: HashMap::new(),
        kitty_keyboard: false,
    })
    .expect("spawn pty")
}

fn attach_echo_mirror(sub: &mut SyncSubscriber) -> (Terminal, Arc<(Mutex<u64>, Condvar)>) {
    let (mirror_term, mirror_handle) = Terminal::spawn_synced_mirror(10, 60, 200);
    let wake_pair = Arc::new((Mutex::new(0u64), Condvar::new()));
    let wake_bg = Arc::clone(&wake_pair);
    let wake_cb: OutputWake = Arc::new(move |_| {
        let mut count = wake_bg.0.lock().expect("wake lock");
        *count += 1;
        wake_bg.1.notify_all();
    });
    mirror_term.attach_output_wake(&wake_cb);
    sub.attach_mirror("home-a", "p-1", &mirror_handle);
    sub.set_visible_panels(vec![PanelRef {
        node_id: "home-a".into(),
        panel_id: "p-1".into(),
    }]);
    (mirror_term, wake_pair)
}

/// Wait for a new connection with a ping reply that `is_expected` accepts, and return the quickest reply.
fn wait_for_reconnect_rtt(
    sub: &SyncSubscriber,
    min_connects: usize,
    is_expected: impl Fn(Duration) -> bool,
) -> Duration {
    let quickest = || quickest_rtt_after_last_connect(sub);
    assert!(
        wait_until(Duration::from_secs(8), || {
            sub.is_online() && connected_count(sub) >= min_connects && quickest().is_some_and(&is_expected)
        }),
        "no expected ping reply after connection {min_connects}: {} connections, quickest reply {:?}",
        connected_count(sub),
        quickest()
    );
    quickest().expect("ping rtt after connect")
}

#[test]
fn subscriber_simulated_link_adds_profile_delay_and_clears_back_to_direct() {
    let mut harness = TestHarness::start();
    let mut sub = SyncSubscriber::start(harness.subscriber_config()).expect("start subscriber");
    let (mirror_term, wake_pair) = attach_echo_mirror(&mut sub);

    assert!(
        wait_until(Duration::from_secs(8), || {
            sub.is_online()
                && connected_count(&sub) >= 1
                && sub
                    .panel_mirror("home-a", "p-1")
                    .is_some_and(|m| m.screen().is_some_and(|s| s.lines.iter().any(|l| l.contains("READY"))))
        }),
        "initial direct connection did not reach READY"
    );
    assert!(sub.simulated_link().is_none());

    assert_direct_echo(&sub, &mirror_term, &wake_pair, "ECHO_DIRECT_BEFORE");

    // Enable long-haul (150 ms +- 20 ms each way => >= 260 ms round trip).
    let req = SimulatedLinkRequest::new(ProfileName::LongHaul)
        .with_duration(Duration::from_secs(300))
        .with_seed(1);
    sub.set_simulated_link(Some(req));
    let status = sub.simulated_link().expect("simulated link status active");
    assert_eq!(status.profile(), Some(ProfileName::LongHaul));
    assert!(status.remaining <= Duration::from_secs(300));
    assert!(status.remaining > Duration::from_secs(200));

    let sim_rtt = wait_for_reconnect_rtt(&sub, 2, |_| true);
    assert!(
        sim_rtt >= SIMULATED_MIN,
        "simulated long-haul hub ping RTT too low: {sim_rtt:?}"
    );
    let sim_echo = measure_echo(&sub, &mirror_term, &wake_pair, "ECHO_SIM_LONG_HAUL");
    assert!(
        sim_echo >= SIMULATED_MIN,
        "simulated long-haul typing echo did not include profile delay: {sim_echo:?}"
    );

    // Clear the simulated link and confirm the subscriber reconnects directly.
    sub.set_simulated_link(None);
    assert!(sub.simulated_link().is_none());

    wait_for_reconnect_rtt(&sub, 3, |rtt| rtt < ms(150));
    assert_direct_echo(&sub, &mirror_term, &wake_pair, "ECHO_DIRECT_AFTER");

    // A restart (new subscriber on the same cache file) always starts direct.
    sub.set_simulated_link(Some(SimulatedLinkRequest::new(ProfileName::MidHaul)));
    assert!(sub.simulated_link().is_some());
    assert!(sub.shutdown(Duration::from_secs(2)));

    let mut restarted = SyncSubscriber::start(harness.subscriber_config()).expect("restart subscriber");
    assert!(
        restarted.simulated_link().is_none(),
        "simulated link must never persist across restarts"
    );
    assert!(restarted.shutdown(Duration::from_secs(2)));
    assert!(harness.publisher.shutdown(Duration::from_secs(2)));
}
