use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant};

use horizon_core::sync::{
    DEAD_LINK_REASON_MESSAGE, HubLatencyEvent, MAX_ACK_PROBE_AFTER, MIN_ACK_PROBE_AFTER, SyncConnectionFailure,
    SyncNodeCatalog, SyncPanelKind, SyncPanelRegistration, SyncPublisher, SyncPublisherConfig, SyncSubscriber,
    SyncSubscriberAuth, SyncSubscriberConfig, SyncWorkspaceSummary,
};
use horizon_core::{Terminal, TerminalSpawnOptions};
use horizon_hub::{HubConfig, HubHandle, start_hub, unix_now_ms};
use horizon_netsim::{CustomLinkParams, LinkProxy, NetworkProfile, ProfileName, ProxyConfig};
use horizon_sync_protocol::{DeviceRole, HELLO_TIMEOUT_MS, PING_INTERVAL_MS, PanelRef};
use tempfile::{TempDir, tempdir};

/// The simulated link also delays the start of the TCP connection, inside the first step of the handshake. A slow
/// link needs more than the usual 5 s for that step.
const SLOW_HELLO_TIMEOUT: Duration = Duration::from_secs(12);
/// Each time limit of the device can come later than its rule on a busy computer.
const LATE_BY: Duration = Duration::from_secs(1);

const fn ms(val: u64) -> Duration {
    Duration::from_millis(val)
}

/// A link on which the hub needs `answer_ms` for an answer.
fn slow_link(answer_ms: u64) -> NetworkProfile {
    CustomLinkParams::validated(answer_ms / 2, 0, 0.0, None, None, None, None)
        .expect("link")
        .as_network_profile()
}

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

fn start_logging_pty_publisher(hub: &HubHandle, log_path: &Path) -> (SyncPublisher, Terminal) {
    let shell_cmd = format!(
        "stty -echo; printf 'READY\\n'; while IFS= read -r line; do printf '%s\\n' \"$line\" >> '{}'; printf 'ECHO:%s\\n' \"$line\"; done",
        log_path.display()
    );
    let pty = Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), shell_cmd],
        cwd: None,
        rows: 12,
        cols: 80,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 200,
        window_id: 1,
        replay_bytes: Vec::new(),
        env: HashMap::new(),
        kitty_keyboard: false,
    })
    .expect("spawn pty");

    let pub_tok = hub
        .with_store(|st| st.issue_device("dev-home", "home-a", DeviceRole::Full, "home-a", unix_now_ms()))
        .expect("issue pub")
        .bearer_token;
    let mut pub_cfg = SyncPublisherConfig::new(
        &format!("ws://{}/sync", hub.local_addr()),
        &pub_tok,
        "dev-home",
        "home-a",
        "home-a",
    );
    pub_cfg.poll_interval = ms(15);
    let publisher = SyncPublisher::start(pub_cfg).expect("start publisher");
    let mut ws = SyncWorkspaceSummary::default();
    (ws.workspace_id, ws.name, ws.cwd) = ("ws-1".into(), "work".into(), "/tmp".into());
    let panel_reg = SyncPanelRegistration::new("p-1", "ws-1", "shell", SyncPanelKind::Shell, Some(pty.sync_handle()));
    let mut cat = SyncNodeCatalog::default();
    (cat.workspaces, cat.panels) = (vec![ws], vec![panel_reg]);
    publisher.set_catalog(cat);
    (publisher, pty)
}

fn screen_shows(sub: &SyncSubscriber, text: &str) -> bool {
    sub.panel_mirror("home-a", "p-1").is_some_and(|mirror| {
        mirror
            .screen()
            .is_some_and(|screen| screen.lines.iter().any(|line| line.contains(text)))
    })
}

/// An away device that shows and types into a shell of its home. Its way to the hub is a simulated link; the home
/// talks to the hub directly. The shell logs each line that it reads.
struct AwayOverLink {
    sub: SyncSubscriber,
    keyboard: Terminal,
    link: LinkProxy,
    publisher: SyncPublisher,
    shell_log: PathBuf,
    _shell: Terminal,
    _hub: HubHandle,
    _dir: TempDir,
}

impl AwayOverLink {
    /// Connects over a fast link and waits for the shell and for the first answer to a `Ping`.
    /// The production defaults `silence_timeout` (25 s) and `reconnect_min` (500 ms) stay.
    fn connect(ping_interval: Duration, hello_timeout: Duration) -> Self {
        let dir = tempdir().expect("tempdir");
        let shell_log = dir.path().join("pty-received.log");
        let mut hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), dir.path().join("hub.sqlite"));
        hub_cfg.hello_timeout = hello_timeout;
        let hub = start_hub(&hub_cfg).expect("start hub");

        let link = LinkProxy::start(ProxyConfig::for_target(hub.local_addr(), ProfileName::Clean.profile()))
            .expect("start link proxy");
        let (publisher, shell) = start_logging_pty_publisher(&hub, &shell_log);

        let sub_tok = hub
            .with_store(|st| st.issue_device("dev-away", "Away", DeviceRole::Full, "", unix_now_ms()))
            .expect("issue sub")
            .bearer_token;
        let mut sub_cfg = SyncSubscriberConfig::new(
            &format!("ws://{}/sync", link.local_addr()),
            SyncSubscriberAuth::bearer(&sub_tok),
            dir.path().join("sub.sqlite"),
            "dev-away",
            "Away",
            DeviceRole::Full,
        );
        (sub_cfg.ping_interval, sub_cfg.hello_timeout) = (ping_interval, hello_timeout);
        let sub = SyncSubscriber::start(sub_cfg).expect("start subscriber");

        let (keyboard, mirror_handle) = Terminal::spawn_synced_mirror(12, 80, 200);
        sub.attach_mirror("home-a", "p-1", &mirror_handle);
        sub.set_visible_panels(vec![PanelRef {
            node_id: "home-a".into(),
            panel_id: "p-1".into(),
        }]);

        assert!(
            wait_until(Duration::from_secs(5), || {
                sub.is_online() && sub.hub_latency().rtt_p95().is_some() && screen_shows(&sub, "READY")
            }),
            "initial mirror screen and hub RTT sample did not arrive"
        );
        Self {
            sub,
            keyboard,
            link,
            publisher,
            shell_log,
            _shell: shell,
            _hub: hub,
            _dir: dir,
        }
    }

    fn type_line(&self, line: &str) {
        self.keyboard.write_input(format!("{line}\n").as_bytes());
    }

    fn shell_lines(&self) -> Vec<String> {
        let logged = std::fs::read_to_string(&self.shell_log).expect("read pty log");
        logged.lines().map(ToOwned::to_owned).collect()
    }

    /// The times at which the device ended a connection.
    fn ends(&self) -> Vec<Instant> {
        let history = self.sub.hub_latency();
        let ends = history.samples().iter();
        ends.filter(|sample| sample.event == HubLatencyEvent::Disconnected)
            .map(|sample| sample.at)
            .collect()
    }

    /// Closes the connection, as a change of the network does, and waits for the next one.
    fn reconnect(&self) {
        let connections = self.link.stats().connections;
        self.link.sever_once();
        assert!(
            wait_until(Duration::from_secs(20), || {
                self.sub.is_online() && self.link.stats().connections > connections
            }),
            "no new connection"
        );
    }

    /// Waits until the shell answered `line` on the present connection.
    fn wait_for_echo(&self, line: &str) {
        let (ends, echo) = (self.ends(), format!("ECHO:{line}"));
        let answered = wait_until(Duration::from_secs(10), || {
            screen_shows(&self.sub, &echo) || self.ends() != ends
        });
        assert_eq!(self.ends(), ends, "the device ended a connection that was alive");
        assert!(answered, "{echo} did not arrive");
    }

    /// Waits until the hub answered a `Ping` whose next heartbeat is still ahead, and returns the time of that one.
    fn next_heartbeat(&self) -> Instant {
        let mut next = None;
        let answered = wait_until(Duration::from_secs(10), || {
            let history = self.sub.hub_latency();
            let answers = history.samples().iter().rev();
            let mut pings = answers.filter_map(|sample| match sample.event {
                HubLatencyEvent::Reply(time) => sample.at.checked_sub(time),
                _ => None,
            });
            next = pings.next().map(|ping| ping + history.ping_interval());
            next.is_some_and(|next| next > Instant::now() + ms(500))
        });
        next.filter(|_| answered).expect("no heartbeat of the device")
    }

    /// Changes the link directly before a heartbeat, and returns when the `Ping` of that heartbeat is on its way.
    fn change_link_before_a_heartbeat(&self, change: impl FnOnce(&LinkProxy)) {
        let heartbeat = self.next_heartbeat();
        sleep(heartbeat.saturating_duration_since(Instant::now() + ms(200)));
        change(&self.link);
        sleep(heartbeat.saturating_duration_since(Instant::now()) + ms(100));
    }

    /// Types `line` on a dead link and checks the time to the end of the connection. The line then arrives over the
    /// next connection.
    fn expect_end_after_input(&self, line: &str, at_most: Duration) {
        let ends = self.ends().len();
        let typed_at = Instant::now();
        self.type_line(line);
        self.link.set_profile(ProfileName::Clean.profile());
        assert!(
            wait_until(at_most + LATE_BY, || self.ends().len() > ends),
            "the device did not end a dead connection within {at_most:?}"
        );
        let end = self.ends()[ends] - typed_at;
        assert!(
            (MIN_ACK_PROBE_AFTER..=at_most + LATE_BY).contains(&end),
            "the dead connection ended {end:?} after the input"
        );
        assert!(
            wait_until(Duration::from_secs(5), || self.sub.is_online()),
            "no new connection"
        );
        self.wait_for_echo(line);
    }

    fn shut_down(mut self) {
        assert!(self.sub.shutdown(Duration::from_secs(2)));
        assert!(self.publisher.shutdown(Duration::from_secs(2)));
    }
}

/// The history holds only fast answers of the connection before. The hub answers the repeated input after more than
/// the 3 s that each question gets.
#[test]
fn sync_slow_new_connection_stays_and_applies_a_repeated_input_once() {
    let away = AwayOverLink::connect(ms(PING_INTERVAL_MS), SLOW_HELLO_TIMEOUT);
    away.type_line("fast1");
    away.wait_for_echo("fast1");

    away.link.set_profile(slow_link(3_200));
    away.type_line("slow1");
    away.reconnect();
    away.type_line("slow2");
    away.wait_for_echo("slow2");

    assert_eq!(away.shell_lines(), ["fast1", "slow1", "slow2"]);
    away.shut_down();
}

/// A heartbeat `Ping` is on its way at the input, and both answers are slower than the ones before.
#[test]
fn sync_input_directly_after_a_heartbeat_waits_for_a_slower_answer() {
    let away = AwayOverLink::connect(ms(3_000), ms(HELLO_TIMEOUT_MS));
    away.change_link_before_a_heartbeat(|link| link.set_profile(slow_link(2_000)));
    away.type_line("slow1");
    away.wait_for_echo("slow1");

    assert_eq!(away.shell_lines(), ["slow1"]);
    away.shut_down();
}

#[test]
fn sync_fast_link_that_dies_directly_after_a_connect_ends_within_three_seconds() {
    let away = AwayOverLink::connect(ms(PING_INTERVAL_MS), ms(HELLO_TIMEOUT_MS));
    away.reconnect();
    away.link.strand();
    away.expect_end_after_input("dead1", MIN_ACK_PROBE_AFTER * 2);

    assert_eq!(away.shell_lines(), ["dead1"]);
    away.shut_down();
}

/// The new connection knows only the time of its handshake. It gives the longest limit and not more.
#[test]
fn sync_slow_link_that_dies_directly_after_a_connect_ends_within_six_seconds() {
    let away = AwayOverLink::connect(ms(PING_INTERVAL_MS), SLOW_HELLO_TIMEOUT);
    away.link.set_profile(slow_link(2_000));
    away.reconnect();
    away.link.strand();
    away.expect_end_after_input("dead1", MAX_ACK_PROBE_AFTER);

    assert_eq!(away.shell_lines(), ["dead1"]);
    away.shut_down();
}

/// The link dies after a good time, and a heartbeat `Ping` without an answer is on its way at the input.
#[test]
fn sync_link_that_dies_before_a_heartbeat_ends_within_three_seconds_of_an_input() {
    let away = AwayOverLink::connect(ms(3_000), ms(HELLO_TIMEOUT_MS));
    sleep(ms(4_000));
    away.change_link_before_a_heartbeat(LinkProxy::strand);
    away.expect_end_after_input("dead1", MIN_ACK_PROBE_AFTER * 2);

    assert_eq!(away.shell_lines(), ["dead1"]);
    away.shut_down();
}

#[test]
fn sync_dead_link_probe_reconnects_on_blackhole_without_losing_or_repeating_input() {
    // Keep production default ping_interval (10 s), silence_timeout (25 s), and reconnect_min (500 ms).
    let away = AwayOverLink::connect(ms(PING_INTERVAL_MS), ms(HELLO_TIMEOUT_MS));
    let (sub, proxy, mirror_term) = (&away.sub, &away.link, &away.keyboard);

    // 1. Type before the blackhole and verify normal delivery.
    mirror_term.write_input(b"before1\n");
    assert!(
        wait_until(Duration::from_secs(5), || screen_shows(sub, "ECHO:before1")),
        "ECHO:before1 did not arrive before blackhole"
    );

    // 2. Make the path dead (no TCP reset, no byte of this connection arrives again) and type more.
    let conns_before = proxy.stats().connections;
    let blackhole_started = Instant::now();
    proxy.freeze();
    proxy.strand();
    for line in ["during1\n", "during2\n", "during3\n"] {
        mirror_term.write_input(line.as_bytes());
    }

    // 3. The subscriber must notice the dead link within 2 * MAX_ACK_PROBE_AFTER + 1 s (13 s), not 25 s.
    let dead_link_budget = MAX_ACK_PROBE_AFTER.saturating_mul(2) + Duration::from_secs(1);
    assert!(
        wait_until(dead_link_budget, || !sub.is_online()),
        "subscriber did not end dead-link session within {dead_link_budget:?}"
    );
    let detect_elapsed = blackhole_started.elapsed();
    assert!(
        detect_elapsed <= dead_link_budget,
        "dead-link detection took {detect_elapsed:?}, exceeding {dead_link_budget:?}"
    );
    assert_eq!(sub.last_error().as_deref(), Some(DEAD_LINK_REASON_MESSAGE));
    assert_eq!(sub.last_failure(), Some(SyncConnectionFailure::Unreachable));
    assert_eq!(
        sub.hub_latency().current(Instant::now()),
        Some(HubLatencyEvent::Disconnected)
    );

    // 4. Restore the proxy and verify automatic reconnect and exact once-in-order replay of all input.
    proxy.unfreeze();
    assert!(
        wait_until(Duration::from_secs(5), || {
            sub.is_online() && proxy.stats().connections > conns_before
        }),
        "subscriber did not reconnect after blackhole cleared"
    );

    mirror_term.write_input(b"after1\n");
    assert!(
        wait_until(Duration::from_secs(5), || screen_shows(sub, "ECHO:after1")),
        "ECHO:after1 did not arrive after reconnect"
    );

    let lines = away.shell_lines();
    assert_eq!(
        lines,
        vec!["before1", "during1", "during2", "during3", "after1"],
        "PTY received wrong lines or duplicates: {lines:?}"
    );

    // Verify hub latency history recorded the outage (Missed + Disconnected + reconnected Connected).
    let events: Vec<HubLatencyEvent> = sub.hub_latency().samples().iter().map(|s| s.event).collect();
    assert!(
        events.contains(&HubLatencyEvent::Missed) && events.contains(&HubLatencyEvent::Disconnected),
        "hub latency history missing outage events: {events:?}"
    );

    away.shut_down();
}
