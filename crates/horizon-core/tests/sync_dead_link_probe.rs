#![cfg(unix)]

use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};

use horizon_core::sync::{
    DEAD_LINK_REASON_MESSAGE, HubLatencyEvent, MAX_ACK_PROBE_AFTER, SyncConnectionFailure, SyncNodeCatalog,
    SyncPanelKind, SyncPanelRegistration, SyncPublisher, SyncPublisherConfig, SyncSubscriber, SyncSubscriberAuth,
    SyncSubscriberConfig, SyncWorkspaceSummary,
};
use horizon_core::{Terminal, TerminalSpawnOptions};
use horizon_hub::{HubConfig, start_hub, unix_now_ms};
use horizon_sync_protocol::{DeviceRole, PanelRef};
use tempfile::tempdir;

const fn ms(val: u64) -> Duration {
    Duration::from_millis(val)
}

/// Local TCP proxy that can switch to blackhole mode, silently dropping all
/// bytes in both directions without closing the underlying TCP sockets.
struct BlackholeProxy {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    blackhole: Arc<AtomicBool>,
    accepted: Arc<AtomicUsize>,
    sockets: Arc<Mutex<Vec<TcpStream>>>,
}

impl BlackholeProxy {
    fn start(target: SocketAddr) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind blackhole proxy");
        listener.set_nonblocking(true).expect("nonblocking");
        let addr = listener.local_addr().expect("proxy addr");
        let stop = Arc::new(AtomicBool::new(false));
        let blackhole = Arc::new(AtomicBool::new(false));
        let accepted = Arc::new(AtomicUsize::new(0));
        let sockets = Arc::new(Mutex::new(Vec::new()));

        let bg_stop = Arc::clone(&stop);
        let bg_blackhole = Arc::clone(&blackhole);
        let bg_accepted = Arc::clone(&accepted);
        let bg_sockets = Arc::clone(&sockets);

        std::thread::spawn(move || {
            while !bg_stop.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((client, _)) => {
                        bg_accepted.fetch_add(1, Ordering::AcqRel);
                        let _ = client.set_nonblocking(false);
                        let _ = client.set_nodelay(true);
                        let _ = client.set_read_timeout(Some(ms(25)));
                        if let Ok(upstream) = TcpStream::connect(target) {
                            let _ = upstream.set_nodelay(true);
                            let _ = upstream.set_read_timeout(Some(ms(25)));
                            let cr = client.try_clone().expect("clone client");
                            let cw = client.try_clone().expect("clone client");
                            let ur = upstream.try_clone().expect("clone upstream");
                            let uw = upstream.try_clone().expect("clone upstream");
                            bg_sockets.lock().expect("lock").extend([client, upstream]);
                            spawn_blackhole_pipe(cr, uw, Arc::clone(&bg_stop), Arc::clone(&bg_blackhole));
                            spawn_blackhole_pipe(ur, cw, Arc::clone(&bg_stop), Arc::clone(&bg_blackhole));
                        }
                    }
                    Err(err) if err.kind() == ErrorKind::WouldBlock => sleep(ms(5)),
                    Err(_) => break,
                }
            }
        });

        Self {
            addr,
            stop,
            blackhole,
            accepted,
            sockets,
        }
    }

    fn set_blackhole(&self, enabled: bool) {
        self.blackhole.store(enabled, Ordering::Release);
    }

    fn accepted_count(&self) -> usize {
        self.accepted.load(Ordering::Acquire)
    }
}

impl Drop for BlackholeProxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        for sock in self.sockets.lock().expect("lock").drain(..) {
            let _ = sock.shutdown(Shutdown::Both);
        }
    }
}

fn spawn_blackhole_pipe(
    mut reader: TcpStream,
    mut writer: TcpStream,
    stop: Arc<AtomicBool>,
    blackhole: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        let mut buf = [0u8; 8_192];
        while !stop.load(Ordering::Acquire) {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    // In blackhole mode, silently discard bytes without closing either socket.
                    if !blackhole.load(Ordering::Acquire) && writer.write_all(&buf[..n]).is_err() {
                        break;
                    }
                }
                Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(_) => break,
            }
        }
        let _ = writer.shutdown(Shutdown::Both);
    });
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

fn start_logging_pty_publisher(hub: &horizon_hub::HubHandle, log_path: &Path) -> (SyncPublisher, Terminal) {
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

#[test]
fn sync_dead_link_probe_reconnects_on_blackhole_without_losing_or_repeating_input() {
    let dir = tempdir().expect("tempdir");
    let pty_log = dir.path().join("pty-received.log");
    let hub_db = dir.path().join("hub.sqlite");
    let hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), hub_db);
    let hub = start_hub(&hub_cfg).expect("start hub");

    let proxy = BlackholeProxy::start(hub.local_addr());
    let (mut publisher, _pty) = start_logging_pty_publisher(&hub, &pty_log);

    let sub_tok = hub
        .with_store(|st| st.issue_device("dev-away", "Away", DeviceRole::Full, "", unix_now_ms()))
        .expect("issue sub")
        .bearer_token;
    // Keep production default ping_interval (10 s), silence_timeout (25 s), and reconnect_min (500 ms).
    let sub_cfg = SyncSubscriberConfig::new(
        &format!("ws://{}/sync", proxy.addr),
        SyncSubscriberAuth::bearer(&sub_tok),
        dir.path().join("sub.sqlite"),
        "dev-away",
        "Away",
        DeviceRole::Full,
    );
    let mut sub = SyncSubscriber::start(sub_cfg).expect("start subscriber");

    let (mirror_term, mirror_handle) = Terminal::spawn_synced_mirror(12, 80, 200);
    sub.attach_mirror("home-a", "p-1", &mirror_handle);
    sub.set_visible_panels(vec![PanelRef {
        node_id: "home-a".into(),
        panel_id: "p-1".into(),
    }]);

    assert!(
        wait_until(Duration::from_secs(5), || {
            sub.is_online()
                && sub.hub_latency().rtt_p95().is_some()
                && sub
                    .panel_mirror("home-a", "p-1")
                    .is_some_and(|m| m.screen().is_some_and(|s| s.lines.iter().any(|l| l.contains("READY"))))
        }),
        "initial mirror screen and hub RTT sample did not arrive"
    );

    // 1. Type before the blackhole and verify normal delivery.
    mirror_term.write_input(b"before1\n");
    assert!(
        wait_until(Duration::from_secs(5), || {
            sub.panel_mirror("home-a", "p-1").is_some_and(|m| {
                m.screen()
                    .is_some_and(|s| s.lines.iter().any(|l| l.contains("ECHO:before1")))
            })
        }),
        "ECHO:before1 did not arrive before blackhole"
    );

    // 2. Switch the proxy into blackhole mode (no TCP reset, all bytes dropped) and type more.
    let conns_before = proxy.accepted_count();
    let blackhole_started = Instant::now();
    proxy.set_blackhole(true);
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
    proxy.set_blackhole(false);
    assert!(
        wait_until(Duration::from_secs(5), || {
            sub.is_online() && proxy.accepted_count() > conns_before
        }),
        "subscriber did not reconnect after blackhole cleared"
    );

    mirror_term.write_input(b"after1\n");
    assert!(
        wait_until(Duration::from_secs(5), || {
            sub.panel_mirror("home-a", "p-1").is_some_and(|m| {
                m.screen()
                    .is_some_and(|s| s.lines.iter().any(|l| l.contains("ECHO:after1")))
            })
        }),
        "ECHO:after1 did not arrive after reconnect"
    );

    let logged = std::fs::read_to_string(&pty_log).expect("read pty log");
    let lines: Vec<&str> = logged.lines().collect();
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

    assert!(sub.shutdown(Duration::from_secs(2)));
    assert!(publisher.shutdown(Duration::from_secs(2)));
    drop(hub);
}
