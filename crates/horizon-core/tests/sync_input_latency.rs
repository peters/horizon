#![cfg(unix)]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::sleep;
use std::time::{Duration, Instant};

use horizon_core::sync::{
    SyncNodeCatalog, SyncPanelKind, SyncPanelRegistration, SyncPublisher, SyncPublisherConfig, SyncSubscriber,
    SyncSubscriberAuth, SyncSubscriberConfig, SyncWorkspaceSummary,
};
use horizon_core::{Terminal, TerminalSpawnOptions};
use horizon_hub::{HubConfig, start_hub, unix_now_ms};
use horizon_sync_protocol::{DeviceRole, PanelRef};
use tempfile::tempdir;

const fn ms(val: u64) -> Duration {
    Duration::from_millis(val)
}

struct DelayRelay {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    sockets: Arc<Mutex<Vec<TcpStream>>>,
}

impl DelayRelay {
    fn start(target: SocketAddr, one_way: Duration) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind relay");
        listener.set_nonblocking(true).expect("nonblocking");
        let addr = listener.local_addr().expect("relay addr");
        let stop = Arc::new(AtomicBool::new(false));
        let sockets = Arc::new(Mutex::new(Vec::new()));
        let bg_stop = Arc::clone(&stop);
        let bg_sockets = Arc::clone(&sockets);
        std::thread::spawn(move || {
            while !bg_stop.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((client, _)) => {
                        let _ = client.set_nonblocking(false);
                        let _ = client.set_nodelay(true);
                        if let Ok(upstream) = TcpStream::connect(target) {
                            let _ = upstream.set_nodelay(true);
                            let cr = client.try_clone().expect("clone client");
                            let cw = client.try_clone().expect("clone client");
                            let ur = upstream.try_clone().expect("clone upstream");
                            let uw = upstream.try_clone().expect("clone upstream");
                            bg_sockets.lock().expect("lock").extend([client, upstream]);
                            spawn_delayed_pipe(cr, uw, one_way, Arc::clone(&bg_stop));
                            spawn_delayed_pipe(ur, cw, one_way, Arc::clone(&bg_stop));
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => sleep(ms(5)),
                    Err(_) => break,
                }
            }
        });
        Self { addr, stop, sockets }
    }
}

impl Drop for DelayRelay {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        for sock in self.sockets.lock().expect("lock").drain(..) {
            let _ = sock.shutdown(Shutdown::Both);
        }
    }
}

fn spawn_delayed_pipe(mut reader: TcpStream, mut writer: TcpStream, delay: Duration, stop: Arc<AtomicBool>) {
    let (tx, rx) = mpsc::channel::<(Instant, Vec<u8>)>();
    let w_stop = Arc::clone(&stop);
    std::thread::spawn(move || {
        while let Ok((release_at, chunk)) = rx.recv() {
            if w_stop.load(Ordering::Acquire) {
                break;
            }
            if let Some(wait) = release_at.checked_duration_since(Instant::now()) {
                sleep(wait);
            }
            if writer.write_all(&chunk).is_err() {
                break;
            }
        }
        let _ = writer.shutdown(Shutdown::Both);
    });
    std::thread::spawn(move || {
        let mut buf = [0u8; 8_192];
        while !stop.load(Ordering::Acquire) {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send((Instant::now() + delay, buf[..n].to_vec())).is_err() {
                        break;
                    }
                }
            }
        }
    });
}

fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        sleep(ms(15));
    }
    pred()
}

/// Waits up to 15 s until the mirror of panel `p-1` on `home-a` shows a line with `text`.
fn mirror_shows(sub: &SyncSubscriber, text: &str) -> bool {
    wait_until(Duration::from_secs(15), || {
        sub.panel_mirror("home-a", "p-1")
            .is_some_and(|m| m.screen().is_some_and(|s| s.lines.iter().any(|l| l.contains(text))))
    })
}

fn start_echo_publisher(hub: &horizon_hub::HubHandle) -> (SyncPublisher, Terminal) {
    let shell_cmd = "stty -echo; printf 'READY\\n'; while IFS= read -r line; do printf 'ECHO:%s\\n' \"$line\"; done";
    let pty = Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), shell_cmd.into()],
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
    (pub_cfg.ping_interval, pub_cfg.silence_timeout, pub_cfg.poll_interval) = (ms(500), ms(5_000), ms(15));
    let publisher = SyncPublisher::start(pub_cfg).expect("start publisher");
    let mut ws = SyncWorkspaceSummary::default();
    (ws.workspace_id, ws.name, ws.cwd) = ("ws-1".into(), "work".into(), "/tmp".into());
    let panel_reg = SyncPanelRegistration::new("p-1", "ws-1", "shell", SyncPanelKind::Shell, Some(pty.sync_handle()));
    let mut cat = SyncNodeCatalog::default();
    (cat.workspaces, cat.panels) = (vec![ws], vec![panel_reg]);
    publisher.set_catalog(cat);
    (publisher, pty)
}

fn send_spaced_echo_probes(sub: &SyncSubscriber, mirror_term: &mut Terminal, tokens: &[&str]) {
    for (idx, token) in tokens.iter().enumerate() {
        let expected_count = idx + 1;
        if idx > 0 {
            // SYNC-107 starts a typing echo probe only after a quiet gap of at least the
            // current median echo time. If an earlier token echoed slower than the next one,
            // sending immediately after `mirror_shows` can land below `p50`, so wait one
            // extra median echo time plus margin before the next probe.
            let quiet_gap = sub
                .input_latency()
                .typing_echo
                .map_or(ms(500), |echo| echo.p50)
                .saturating_add(ms(100));
            sleep(quiet_gap);
        }
        let expected = format!("ECHO:{token}");
        mirror_term.write_input(format!("{token}\n").as_bytes());
        assert!(mirror_shows(sub, &expected), "timed out waiting for {expected}");
        assert!(
            wait_until(Duration::from_secs(15), || {
                sub.input_latency()
                    .typing_echo
                    .is_some_and(|echo| echo.count >= expected_count)
            }),
            "timed out waiting for typing echo sample {expected_count} after {token}, got {:?}",
            sub.input_latency()
        );
    }
}

#[test]
fn sync_typing_echo_and_delivery_reflect_injected_round_trip_delay() {
    let dir = tempdir().expect("tempdir");
    let hub_db = dir.path().join("hub.sqlite");
    let mut hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), hub_db);
    (hub_cfg.ping_interval, hub_cfg.silence_timeout, hub_cfg.flush_interval) = (ms(500), ms(5_000), ms(20));
    let hub = start_hub(&hub_cfg).expect("start hub");

    let one_way = ms(60);
    let injected_rtt = one_way * 2;
    let relay = DelayRelay::start(hub.local_addr(), one_way);
    let (mut publisher, _pty) = start_echo_publisher(&hub);

    // Start subscriber through the delaying TCP relay.
    let sub_tok = hub
        .with_store(|st| st.issue_device("dev-away", "Away", DeviceRole::Full, "", unix_now_ms()))
        .expect("issue sub")
        .bearer_token;
    let mut sub_cfg = SyncSubscriberConfig::new(
        &format!("ws://{}/sync", relay.addr),
        SyncSubscriberAuth::bearer(&sub_tok),
        dir.path().join("sub.sqlite"),
        "dev-away",
        "Away",
        DeviceRole::Full,
    );
    (sub_cfg.ping_interval, sub_cfg.silence_timeout, sub_cfg.poll_interval) = (ms(500), ms(5_000), ms(15));
    let mut sub = SyncSubscriber::start(sub_cfg).expect("start subscriber");

    let (mut mirror_term, mirror_handle) = Terminal::spawn_synced_mirror(10, 60, 200);
    sub.attach_mirror("home-a", "p-1", &mirror_handle);
    sub.set_visible_panels(vec![PanelRef {
        node_id: "home-a".into(),
        panel_id: "p-1".into(),
    }]);

    assert!(mirror_shows(&sub, "READY"), "initial mirror screen did not arrive");

    // Before typing, no typing echo or delivery samples exist.
    assert!(sub.input_latency().typing_echo.is_none());

    send_spaced_echo_probes(&sub, &mut mirror_term, &["alpha", "beta", "gamma"]);

    // The first burst key starts an echo probe only after the panel was quiet for the
    // current median echo time: wait two median echo times before the burst.
    sleep(
        sub.input_latency()
            .typing_echo
            .map_or(ms(500), |echo| echo.p50)
            .saturating_mul(2)
            .saturating_add(ms(100)),
    );

    // Type a fast burst of individual keystrokes faster than the round trip.
    for byte in b"burst0123\n" {
        mirror_term.write_input(&[*byte]);
        sleep(ms(10));
    }
    assert!(
        mirror_shows(&sub, "ECHO:burst0123"),
        "timed out waiting for ECHO:burst0123"
    );

    assert!(
        wait_until(Duration::from_secs(15), || {
            let snap = sub.input_latency();
            snap.typing_echo.is_some_and(|e| e.count >= 4) && snap.typing_delivery.is_some_and(|d| d.count >= 13)
        }),
        "expected >= 4 typing echo and >= 13 delivery samples, got {:?}",
        sub.input_latency()
    );

    let snap = sub.input_latency();
    let echo = snap.typing_echo.expect("typing echo");
    let delivery = snap.typing_delivery.expect("typing delivery");
    let max_expected = injected_rtt + Duration::from_secs(1);
    assert!(
        echo.p50 >= injected_rtt,
        "typing echo p50 {:?} was below injected round trip {:?}",
        echo.p50,
        injected_rtt
    );
    assert!(
        echo.p50 < max_expected,
        "typing echo p50 {:?} exceeded injected round trip + 1s {:?}",
        echo.p50,
        max_expected
    );
    assert!(
        echo.p95 >= echo.p50 && echo.max >= echo.p95,
        "invalid echo percentile ordering: {echo:?}"
    );
    assert!(
        delivery.p50 >= injected_rtt,
        "typing delivery p50 {:?} was below injected round trip {:?}",
        delivery.p50,
        injected_rtt
    );

    assert!(sub.shutdown(Duration::from_secs(2)));
    assert!(publisher.shutdown(Duration::from_secs(2)));
    drop(hub);
}
