#![cfg(unix)]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::sleep;
use std::time::{Duration, Instant};

use horizon_core::sync::{
    HubLatencyEvent, SyncNodeCatalog, SyncPanelKind, SyncPanelRegistration, SyncPublisher, SyncPublisherConfig,
    SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig, SyncWorkspaceSummary,
};
use horizon_core::{OutputWake, Terminal, TerminalSpawnOptions};
use horizon_hub::{DEFAULT_FLUSH_INTERVAL_MS, HubConfig, HubHandle, start_hub, unix_now_ms};
use horizon_netsim::{LinkProxy, ProfileName, ProxyConfig};
use horizon_sync_protocol::{
    ClientInputPayload, DeviceRole, EnvelopePayload, PanelRef, ScrollbackPageRequest, decode_and_sanitize_envelope,
};
use tempfile::tempdir;

const KEY_COUNT: usize = 20;
const KEY_SPACING: Duration = Duration::from_secs(1);
const FIXED_ONE_WAY: Duration = Duration::from_millis(75);
const PRODUCTION_POLL_INTERVAL: Duration = Duration::from_millis(35);
const HEAVY_PANEL_COUNT: usize = 25;
const HEAVY_SCROLLBACK_ROWS: usize = 24_000;
const HEAVY_STREAMING_PANELS: usize = 5;
const HEAVY_KEY_SPACING: Duration = Duration::from_secs(1);
const HEAVY_MEASURE_WINDOW: Duration = Duration::from_secs(60);
const HEAVY_KEY_TIMEOUT: Duration = Duration::from_secs(5);
const HEAVY_KEYS: &[u8; 60] = b"abcdefghijklmnopqrstuvwxyzBCFGJKLMNOPQUVWXZ!@#$%^&*()-_=+[]{";

const fn ms(val: u64) -> Duration {
    Duration::from_millis(val)
}

#[derive(Default)]
struct StageMarks {
    sent: HashMap<u8, Instant>,
    pty_write: HashMap<u8, Instant>,
    hub_fwd: HashMap<u8, Instant>,
}

struct SniffFilter {
    keys: Arc<[u8]>,
    focus_panel_id: Option<Arc<str>>,
    active: Arc<AtomicBool>,
}

struct InspectingDelayRelay {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    sockets: Arc<Mutex<Vec<TcpStream>>>,
}

impl InspectingDelayRelay {
    fn start(target: SocketAddr, one_way: Duration, marks: Arc<Mutex<StageMarks>>) -> Self {
        let keys: Vec<u8> = (0..KEY_COUNT)
            .map(|idx| b'A' + u8::try_from(idx).expect("u8"))
            .collect();
        let active = Arc::new(AtomicBool::new(true));
        Self::start_filtered(target, one_way, marks, keys, None, active)
    }

    fn start_filtered(
        target: SocketAddr,
        one_way: Duration,
        marks: Arc<Mutex<StageMarks>>,
        keys: Vec<u8>,
        focus_panel_id: Option<&str>,
        active: Arc<AtomicBool>,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind relay");
        listener.set_nonblocking(true).expect("nonblocking");
        let addr = listener.local_addr().expect("relay addr");
        let stop = Arc::new(AtomicBool::new(false));
        let sockets = Arc::new(Mutex::new(Vec::new()));
        let bg_stop = Arc::clone(&stop);
        let bg_sockets = Arc::clone(&sockets);
        let keys: Arc<[u8]> = Arc::from(keys);
        let focus_panel_id: Option<Arc<str>> = focus_panel_id.map(Arc::from);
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
                            let f_in = SniffFilter {
                                keys: Arc::clone(&keys),
                                focus_panel_id: focus_panel_id.clone(),
                                active: Arc::clone(&active),
                            };
                            let f_out = SniffFilter {
                                keys: Arc::clone(&keys),
                                focus_panel_id: focus_panel_id.clone(),
                                active: Arc::clone(&active),
                            };
                            spawn_pipe(cr, uw, one_way, Arc::clone(&bg_stop), Arc::clone(&marks), f_in, true);
                            spawn_pipe(ur, cw, one_way, Arc::clone(&bg_stop), Arc::clone(&marks), f_out, false);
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

impl Drop for InspectingDelayRelay {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        for sock in self.sockets.lock().expect("lock").drain(..) {
            let _ = sock.shutdown(Shutdown::Both);
        }
    }
}

struct WsFrameSniffer {
    http_done: bool,
    buf: Vec<u8>,
    filter: SniffFilter,
}

impl WsFrameSniffer {
    const fn new(filter: SniffFilter) -> Self {
        Self {
            http_done: false,
            buf: Vec::new(),
            filter,
        }
    }

    fn feed(&mut self, chunk: &[u8], now: Instant, marks: &Arc<Mutex<StageMarks>>, client_to_hub: bool) {
        self.buf.extend_from_slice(chunk);
        if !self.http_done {
            if let Some(pos) = self.buf.windows(4).position(|w| w == b"\r\n\r\n") {
                self.buf.drain(..pos + 4);
                self.http_done = true;
            } else {
                return;
            }
        }
        while let Some((opcode, payload)) = self.pop_frame() {
            if opcode != 2 || !self.filter.active.load(Ordering::Relaxed) {
                continue;
            }
            let Ok(env) = decode_and_sanitize_envelope(&payload) else {
                continue;
            };
            match env.payload {
                Some(EnvelopePayload::ClientInput(inp)) if client_to_hub => {
                    if let Some(ClientInputPayload::RawBytes(bytes)) = inp.payload
                        && bytes.len() == 1
                    {
                        marks.lock().expect("marks").sent.entry(bytes[0]).or_insert(now);
                    }
                }
                Some(EnvelopePayload::ScreenSnapshot(snap)) if !client_to_hub => {
                    if self
                        .filter
                        .focus_panel_id
                        .as_deref()
                        .is_some_and(|id| snap.panel_id != id)
                    {
                        continue;
                    }
                    let mut m = marks.lock().expect("marks");
                    for &key in self.filter.keys.iter() {
                        let needle = char::from(key);
                        if !m.hub_fwd.contains_key(&key)
                            && snap.lines.iter().any(|l| l.contains(needle) && !l.contains("READY"))
                        {
                            m.hub_fwd.insert(key, now);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn pop_frame(&mut self) -> Option<(u8, Vec<u8>)> {
        if self.buf.len() < 2 {
            return None;
        }
        let opcode = self.buf[0] & 0x0f;
        let masked = (self.buf[1] & 0x80) != 0;
        let len_code = self.buf[1] & 0x7f;
        let (mut offset, payload_len) = match len_code {
            126 => {
                if self.buf.len() < 4 {
                    return None;
                }
                (4usize, usize::from(u16::from_be_bytes([self.buf[2], self.buf[3]])))
            }
            127 => {
                if self.buf.len() < 10 {
                    return None;
                }
                let raw = u64::from_be_bytes(self.buf[2..10].try_into().ok()?);
                (10usize, usize::try_from(raw).ok()?)
            }
            n => (2usize, usize::from(n)),
        };
        let mask = if masked {
            if self.buf.len() < offset + 4 {
                return None;
            }
            let m = [
                self.buf[offset],
                self.buf[offset + 1],
                self.buf[offset + 2],
                self.buf[offset + 3],
            ];
            offset += 4;
            Some(m)
        } else {
            None
        };
        if self.buf.len() < offset + payload_len {
            return None;
        }
        let mut payload = self.buf[offset..offset + payload_len].to_vec();
        self.buf.drain(..offset + payload_len);
        if let Some(m) = mask {
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= m[i & 3];
            }
        }
        Some((opcode, payload))
    }
}

fn spawn_pipe(
    mut reader: TcpStream,
    mut writer: TcpStream,
    delay: Duration,
    stop: Arc<AtomicBool>,
    marks: Arc<Mutex<StageMarks>>,
    filter: SniffFilter,
    client_to_hub: bool,
) {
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
        let mut sniffer = WsFrameSniffer::new(filter);
        let mut buf = [0u8; 8_192];
        while !stop.load(Ordering::Acquire) {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let now = Instant::now();
                    sniffer.feed(&buf[..n], now, &marks, client_to_hub);
                    if tx.send((now + delay, buf[..n].to_vec())).is_err() {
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
        sleep(ms(5));
    }
    pred()
}

fn percentile_ms(samples: &[f64], pct: f64) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    let idx = (((sorted.len() - 1) as f64) * pct).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn dur_ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1_000.0
}

#[cfg(target_os = "linux")]
fn sample_thread_switches() -> HashMap<String, u64> {
    let mut totals: HashMap<String, u64> = HashMap::new();
    let Ok(entries) = std::fs::read_dir("/proc/self/task") else {
        return totals;
    };
    for entry in entries.flatten() {
        let base = entry.path();
        let Ok(comm) = std::fs::read_to_string(base.join("comm")) else {
            continue;
        };
        let name = comm.trim();
        let canonical = if name.starts_with("horizon-sync-su") {
            "horizon-sync-sub"
        } else if name.starts_with("horizon-sync-pu") {
            "horizon-sync-pub"
        } else if name.starts_with("horizon-hub-con") {
            "horizon-hub-conn"
        } else {
            continue;
        };
        let Ok(status) = std::fs::read_to_string(base.join("status")) else {
            continue;
        };
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("voluntary_ctxt_switches:")
                && let Ok(val) = rest.trim().parse::<u64>()
            {
                *totals.entry(canonical.to_string()).or_default() += val;
            }
        }
    }
    totals
}

#[cfg(not(target_os = "linux"))]
fn sample_thread_switches() -> HashMap<String, u64> {
    HashMap::new()
}

fn start_pty_publisher(hub: &horizon_hub::HubHandle, sock_path: &std::path::Path) -> (SyncPublisher, Terminal) {
    let py = concat!(
        "import os, socket, sys, tty\n",
        "tty.setraw(0)\n",
        "s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)\n",
        "s.connect(sys.argv[1])\n",
        "os.write(1, b'READY\\r\\n')\n",
        "while True:\n",
        "    b = os.read(0, 1)\n",
        "    if not b:\n",
        "        break\n",
        "    s.sendall(b)\n",
        "    os.write(1, b)\n",
    );
    let pty = Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec![
            "-c".into(),
            "exec python3 -u -c \"$1\" \"$2\"".into(),
            "_".into(),
            py.into(),
            sock_path.display().to_string(),
        ],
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
    pub_cfg.poll_interval = PRODUCTION_POLL_INTERVAL;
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
#[ignore = "real-time measurement; run it from the procedure sync-latency-metrics"]
fn sync_echo_stage_profile_fixed_75ms() {
    let dir = tempdir().expect("tempdir");
    let sock_path = dir.path().join("pty-mark.sock");
    let unix_listener = UnixListener::bind(&sock_path).expect("bind unix sock");

    let marks = Arc::new(Mutex::new(StageMarks::default()));
    let pty_marks = Arc::clone(&marks);
    let stop_unix = Arc::new(AtomicBool::new(false));
    let bg_stop_unix = Arc::clone(&stop_unix);
    std::thread::spawn(move || {
        if let Ok((mut conn, _)) = unix_listener.accept() {
            let mut b = [0u8; 1];
            while !bg_stop_unix.load(Ordering::Acquire) {
                match conn.read(&mut b) {
                    Ok(1) => {
                        pty_marks
                            .lock()
                            .expect("marks")
                            .pty_write
                            .entry(b[0])
                            .or_insert_with(Instant::now);
                    }
                    _ => break,
                }
            }
        }
    });

    let hub_db = dir.path().join("hub.sqlite");
    let mut hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), hub_db);
    hub_cfg.flush_interval = ms(DEFAULT_FLUSH_INTERVAL_MS);
    let hub = start_hub(&hub_cfg).expect("start hub");

    let relay = InspectingDelayRelay::start(hub.local_addr(), FIXED_ONE_WAY, Arc::clone(&marks));
    let (mut publisher, _pty) = start_pty_publisher(&hub, &sock_path);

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
    sub_cfg.poll_interval = PRODUCTION_POLL_INTERVAL;
    let mut sub = SyncSubscriber::start(sub_cfg).expect("start subscriber");

    let (mirror_term, mirror_handle) = Terminal::spawn_synced_mirror(10, 60, 200);
    let mirror_wake_pair = Arc::new((Mutex::new(0u64), Condvar::new()));
    let wake_pair_clone = Arc::clone(&mirror_wake_pair);
    let wake_cb: OutputWake = Arc::new(move |_| {
        let mut guard = wake_pair_clone.0.lock().expect("wake lock");
        *guard += 1;
        wake_pair_clone.1.notify_all();
    });
    mirror_term.attach_output_wake(&wake_cb);

    sub.attach_mirror("home-a", "p-1", &mirror_handle);
    sub.set_visible_panels(vec![PanelRef {
        node_id: "home-a".into(),
        panel_id: "p-1".into(),
    }]);

    assert!(
        wait_until(Duration::from_secs(5), || {
            sub.panel_mirror("home-a", "p-1")
                .is_some_and(|m| m.screen().is_some_and(|s| s.lines.iter().any(|l| l.contains("READY"))))
        }),
        "initial mirror screen did not arrive (pub_online={}, sub_online={}, pub_err={:?}, sub_err={:?}, screen={:?})",
        publisher.is_online(),
        sub.is_online(),
        publisher.last_error(),
        sub.last_error(),
        sub.panel_mirror("home-a", "p-1").and_then(|m| m.screen().cloned()),
    );

    measure_idle_wakeups();
    let median_total = run_keystroke_stage_samples(&mirror_term, &sub, &mirror_wake_pair, &marks);
    if let Some(echo) = sub.input_latency().typing_echo {
        println!(
            "SUBSCRIBER_METRIC typing_echo_p50_ms={:.2} typing_echo_p95_ms={:.2} count={}",
            dur_ms(echo.p50),
            dur_ms(echo.p95),
            echo.count
        );
    }

    assert!(
        median_total >= dur_ms(FIXED_ONE_WAY * 2) - 5.0,
        "median echo {median_total:.2} ms was below 150 ms RTT"
    );
    assert!(
        median_total < 500.0,
        "median echo {median_total:.2} ms exceeded loose 500 ms bound"
    );

    stop_unix.store(true, Ordering::Release);
    assert!(sub.shutdown(Duration::from_secs(2)));
    assert!(publisher.shutdown(Duration::from_secs(2)));
    drop(hub);
}

fn measure_idle_wakeups() {
    sleep(ms(300));
    let idle_before = sample_thread_switches();
    let idle_start = Instant::now();
    sleep(Duration::from_secs(2));
    let idle_elapsed = idle_start.elapsed().as_secs_f64();
    let idle_after = sample_thread_switches();
    for name in ["horizon-sync-sub", "horizon-sync-pub", "horizon-hub-conn"] {
        let delta = idle_after
            .get(name)
            .copied()
            .unwrap_or(0)
            .saturating_sub(idle_before.get(name).copied().unwrap_or(0));
        #[allow(clippy::cast_precision_loss)]
        let per_sec = (delta as f64) / idle_elapsed;
        println!("IDLE_WAKEUPS thread={name} per_sec={per_sec:.1}");
    }
}

fn run_keystroke_stage_samples(
    mirror_term: &Terminal,
    sub: &SyncSubscriber,
    mirror_wake_pair: &Arc<(Mutex<u64>, Condvar)>,
    marks: &Arc<Mutex<StageMarks>>,
) -> f64 {
    let mut stage_away_to_sock = Vec::with_capacity(KEY_COUNT);
    let mut stage_hub_pub_pty = Vec::with_capacity(KEY_COUNT);
    let mut stage_pty_to_hub_fwd = Vec::with_capacity(KEY_COUNT);
    let mut stage_hub_fwd_to_apply = Vec::with_capacity(KEY_COUNT);
    let mut stage_total_echo = Vec::with_capacity(KEY_COUNT);
    let mut stage_horizon_overhead = Vec::with_capacity(KEY_COUNT);

    for idx in 0..KEY_COUNT {
        let key = b'A' + u8::try_from(idx).expect("u8");
        let needle = char::from(key);
        let t_queued = Instant::now();
        mirror_term.write_input(&[key]);

        let deadline = t_queued + Duration::from_secs(5);
        let mut applied_at = None;
        while Instant::now() < deadline {
            if sub.panel_mirror("home-a", "p-1").is_some_and(|m| {
                m.screen()
                    .is_some_and(|s| s.lines.iter().any(|l| l.contains(needle) && !l.contains("READY")))
            }) {
                applied_at = Some(Instant::now());
                break;
            }
            let guard = mirror_wake_pair.0.lock().expect("wake lock");
            let _ = mirror_wake_pair.1.wait_timeout(guard, ms(20)).expect("wait");
        }
        let t_applied = applied_at.unwrap_or_else(|| panic!("timed out waiting for echo of {needle}"));

        let m = marks.lock().expect("marks");
        let t_sent = m.sent.get(&key).copied().expect("sent mark");
        let t_pty = m.pty_write.get(&key).copied().expect("pty mark");
        let t_fwd = m.hub_fwd.get(&key).copied().expect("hub_fwd mark");
        drop(m);

        let total_echo = dur_ms(t_applied.saturating_duration_since(t_queued));
        stage_away_to_sock.push(dur_ms(t_sent.saturating_duration_since(t_queued)));
        stage_hub_pub_pty.push(dur_ms(t_pty.saturating_duration_since(t_sent)) - dur_ms(FIXED_ONE_WAY));
        stage_pty_to_hub_fwd.push(dur_ms(t_fwd.saturating_duration_since(t_pty)));
        stage_hub_fwd_to_apply.push(dur_ms(t_applied.saturating_duration_since(t_fwd)) - dur_ms(FIXED_ONE_WAY));
        stage_total_echo.push(total_echo);
        stage_horizon_overhead.push(total_echo - dur_ms(FIXED_ONE_WAY * 2));

        if idx + 1 < KEY_COUNT {
            sleep(KEY_SPACING);
        }
    }

    for (name, samples) in [
        ("away_queue_to_socket", &stage_away_to_sock),
        ("hub_to_publisher_to_pty", &stage_hub_pub_pty),
        ("pty_echo_to_hub_forward", &stage_pty_to_hub_fwd),
        ("hub_forward_to_away_apply", &stage_hub_fwd_to_apply),
        ("total_typing_echo", &stage_total_echo),
        ("horizon_overhead_above_150ms_rtt", &stage_horizon_overhead),
    ] {
        println!(
            "STAGE {name} p50_ms={:.2} p95_ms={:.2}",
            percentile_ms(samples, 0.50),
            percentile_ms(samples, 0.95)
        );
    }
    percentile_ms(&stage_total_echo, 0.50)
}

#[test]
#[ignore = "real-time measurement; run it from the procedure sync-latency-metrics"]
fn sync_echo_long_haul_profile() {
    let dir = tempdir().expect("tempdir");
    let sock_path = dir.path().join("pty-mark.sock");
    let unix_listener = UnixListener::bind(&sock_path).expect("bind unix sock");
    let stop_unix = Arc::new(AtomicBool::new(false));
    let bg_stop_unix = Arc::clone(&stop_unix);
    std::thread::spawn(move || {
        if let Ok((mut conn, _)) = unix_listener.accept() {
            let mut b = [0u8; 1];
            while !bg_stop_unix.load(Ordering::Acquire) {
                if !matches!(conn.read(&mut b), Ok(1)) {
                    break;
                }
            }
        }
    });

    let hub_db = dir.path().join("hub.sqlite");
    let mut hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), hub_db);
    hub_cfg.flush_interval = ms(DEFAULT_FLUSH_INTERVAL_MS);
    let hub = start_hub(&hub_cfg).expect("start hub");

    let proxy =
        LinkProxy::start(ProxyConfig::for_target(hub.local_addr(), ProfileName::LongHaul.profile()).with_seed(1))
            .expect("start long-haul proxy");
    let (mut publisher, _pty) = start_pty_publisher(&hub, &sock_path);

    let sub_tok = hub
        .with_store(|st| st.issue_device("dev-away", "Away", DeviceRole::Full, "", unix_now_ms()))
        .expect("issue sub")
        .bearer_token;
    let mut sub_cfg = SyncSubscriberConfig::new(
        &format!("ws://{}/sync", proxy.local_addr()),
        SyncSubscriberAuth::bearer(&sub_tok),
        dir.path().join("sub.sqlite"),
        "dev-away",
        "Away",
        DeviceRole::Full,
    );
    sub_cfg.poll_interval = PRODUCTION_POLL_INTERVAL;
    let mut sub = SyncSubscriber::start(sub_cfg).expect("start subscriber");

    let (mirror_term, mirror_handle) = Terminal::spawn_synced_mirror(10, 60, 200);
    sub.attach_mirror("home-a", "p-1", &mirror_handle);
    sub.set_visible_panels(vec![PanelRef {
        node_id: "home-a".into(),
        panel_id: "p-1".into(),
    }]);

    assert!(
        wait_until(Duration::from_secs(10), || {
            sub.panel_mirror("home-a", "p-1")
                .is_some_and(|m| m.screen().is_some_and(|s| s.lines.iter().any(|l| l.contains("READY"))))
        }),
        "initial mirror screen did not arrive (pub_online={}, sub_online={}, pub_err={:?}, sub_err={:?}, screen={:?})",
        publisher.is_online(),
        sub.is_online(),
        publisher.last_error(),
        sub.last_error(),
        sub.panel_mirror("home-a", "p-1").and_then(|m| m.screen().cloned()),
    );

    for idx in 0..KEY_COUNT {
        let key = b'A' + u8::try_from(idx).expect("u8");
        let needle = char::from(key);
        mirror_term.write_input(&[key]);
        assert!(
            wait_until(Duration::from_secs(5), || {
                sub.panel_mirror("home-a", "p-1").is_some_and(|m| {
                    m.screen()
                        .is_some_and(|s| s.lines.iter().any(|l| l.contains(needle) && !l.contains("READY")))
                })
            }),
            "timed out waiting for echo of {needle}"
        );
        if idx + 1 < KEY_COUNT {
            sleep(KEY_SPACING);
        }
    }

    let snap = sub.input_latency();
    let echo = snap.typing_echo.expect("typing echo samples");
    println!(
        "LONG_HAUL typing_echo_p50_ms={:.2} typing_echo_p95_ms={:.2} typing_echo_max_ms={:.2} count={}",
        dur_ms(echo.p50),
        dur_ms(echo.p95),
        dur_ms(echo.max),
        echo.count
    );
    if let Some(delivery) = snap.typing_delivery {
        println!(
            "LONG_HAUL typing_delivery_p50_ms={:.2} typing_delivery_p95_ms={:.2} count={}",
            dur_ms(delivery.p50),
            dur_ms(delivery.p95),
            delivery.count
        );
    }
    assert!(echo.p50 >= ms(240), "long-haul p50 {:?} unexpectedly low", echo.p50);
    assert!(echo.p50 < ms(1_000), "long-haul p50 {:?} unexpectedly high", echo.p50);

    stop_unix.store(true, Ordering::Release);
    assert!(sub.shutdown(Duration::from_secs(2)));
    assert!(publisher.shutdown(Duration::from_secs(2)));
    drop(hub);
}

#[test]
fn sync_scrollback_catchup_wakes_after_partial_export_without_idle_delay() {
    const SCROLLBACK_TARGET: usize = 24_000;
    const BURST_LINES: usize = 24_020;

    let dir = tempdir().expect("tempdir");
    let hub_db = dir.path().join("hub.sqlite");
    let mut hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), hub_db);
    // Use a flush interval longer than the publisher's 1 s idle cap so hub
    // PanelSyncRequest replies cannot mask a missing publisher wake.
    hub_cfg.flush_interval = ms(1_200);
    let hub = start_hub(&hub_cfg).expect("start hub");

    let shell_cmd = format!("seq -f 'HIST:%05g' 1 {BURST_LINES}; printf 'DONE_BURST\\n'; exec sleep 60");
    let pty = Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), shell_cmd],
        cwd: None,
        rows: 10,
        cols: 60,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: SCROLLBACK_TARGET,
        window_id: 1,
        replay_bytes: Vec::new(),
        env: HashMap::new(),
        kitty_keyboard: false,
    })
    .expect("spawn pty");
    let pty_handle = pty.sync_handle();
    assert!(
        wait_until(Duration::from_secs(10), || pty_handle
            .contains_output_text("DONE_BURST")),
        "PTY did not finish producing initial scrollback burst"
    );
    // Let any final PTY bytes settle so the publisher sees pure silence after the first export.
    sleep(ms(100));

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
    pub_cfg.poll_interval = PRODUCTION_POLL_INTERVAL;
    let mut publisher = SyncPublisher::start(pub_cfg).expect("start publisher");
    let mut ws = SyncWorkspaceSummary::default();
    (ws.workspace_id, ws.name, ws.cwd) = ("ws-1".into(), "work".into(), "/tmp".into());
    let panel_reg = SyncPanelRegistration::new("p-1", "ws-1", "shell", SyncPanelKind::Shell, Some(pty_handle));
    let mut cat = SyncNodeCatalog::default();
    (cat.workspaces, cat.panels) = (vec![ws], vec![panel_reg]);
    publisher.set_catalog(cat);

    let sub_tok = hub
        .with_store(|st| st.issue_device("dev-away", "Away", DeviceRole::Full, "", unix_now_ms()))
        .expect("issue sub")
        .bearer_token;
    let mut sub_cfg = SyncSubscriberConfig::new(
        &format!("ws://{}/sync", hub.local_addr()),
        SyncSubscriberAuth::bearer(&sub_tok),
        dir.path().join("sub.sqlite"),
        "dev-away",
        "Away",
        DeviceRole::Full,
    );
    sub_cfg.poll_interval = PRODUCTION_POLL_INTERVAL;
    let mut sub = SyncSubscriber::start(sub_cfg).expect("start subscriber");

    let (_mirror_term, mirror_handle) = Terminal::spawn_synced_mirror(10, 60, SCROLLBACK_TARGET);
    sub.attach_mirror("home-a", "p-1", &mirror_handle);
    sub.set_visible_panels(vec![PanelRef {
        node_id: "home-a".into(),
        panel_id: "p-1".into(),
    }]);

    let started = Instant::now();
    let target_u64 = u64::try_from(SCROLLBACK_TARGET).expect("u64");
    let caught_up = wait_until(Duration::from_secs(3), || {
        sub.panel_mirror("home-a", "p-1").is_some_and(|m| {
            m.tail_line_no() >= target_u64
                && m.scrollback().back().is_some_and(|l| l.contains("HIST:240"))
                && m.screen()
                    .is_some_and(|s| s.lines.iter().any(|l| l.contains("DONE_BURST")))
        })
    });
    let elapsed = started.elapsed();
    let observed = sub
        .panel_mirror("home-a", "p-1")
        .map(|m| (m.tail_line_no(), m.scrollback().len(), m.scrollback().back().cloned()));
    println!(
        "SCROLLBACK_CATCHUP elapsed_ms={:.1} caught_up={caught_up} observed={observed:?}",
        dur_ms(elapsed)
    );
    assert!(
        caught_up,
        "scrollback mirror did not reach {SCROLLBACK_TARGET} lines within 3 s (elapsed={elapsed:?}, observed={observed:?})"
    );

    assert!(sub.shutdown(Duration::from_secs(2)));
    assert!(publisher.shutdown(Duration::from_secs(2)));
    drop(hub);
}

#[cfg(target_os = "linux")]
fn linux_clock_ticks_per_sec() -> f64 {
    std::process::Command::new("getconf")
        .arg("CLK_TCK")
        .output()
        .ok()
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .and_then(|txt| txt.trim().parse::<f64>().ok())
        .filter(|v| *v > 0.0)
        .unwrap_or(100.0)
}

#[cfg(target_os = "linux")]
fn parse_stat_cpu_ticks(stat: &str) -> Option<u64> {
    let rest = stat.rsplit_once(") ")?.1;
    let mut fields = rest.split_ascii_whitespace();
    let utime: u64 = fields.nth(11)?.parse().ok()?;
    let stime: u64 = fields.next()?.parse().ok()?;
    Some(utime.saturating_add(stime))
}

#[cfg(target_os = "linux")]
fn canonical_tracked_thread(comm: &str) -> Option<&'static str> {
    if comm.starts_with("horizon-hub-con") {
        Some("horizon-hub-conn")
    } else if comm.starts_with("horizon-hub-tic") {
        Some("horizon-hub-tick")
    } else if comm.starts_with("horizon-hub-acc") {
        Some("horizon-hub-accept")
    } else if comm == "horizon-hub-db" {
        Some("horizon-hub-db")
    } else if comm.starts_with("horizon-sync-pu") {
        Some("horizon-sync-pub")
    } else if comm.starts_with("horizon-sync-su") {
        Some("horizon-sync-sub")
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
fn read_thread_cpu_ticks() -> HashMap<u64, (&'static str, u64)> {
    let mut out = HashMap::new();
    let Ok(entries) = std::fs::read_dir("/proc/self/task") else {
        return out;
    };
    for entry in entries.flatten() {
        let Some(tid) = entry.file_name().to_str().and_then(|s| s.parse::<u64>().ok()) else {
            continue;
        };
        let base = entry.path();
        let Ok(comm) = std::fs::read_to_string(base.join("comm")) else {
            continue;
        };
        let Some(canonical) = canonical_tracked_thread(comm.trim()) else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(base.join("stat")) else {
            continue;
        };
        if let Some(ticks) = parse_stat_cpu_ticks(&stat) {
            out.insert(tid, (canonical, ticks));
        }
    }
    out
}

#[cfg(target_os = "linux")]
fn read_process_cpu_ticks() -> u64 {
    std::fs::read_to_string("/proc/self/stat")
        .ok()
        .and_then(|s| parse_stat_cpu_ticks(&s))
        .unwrap_or(0)
}

#[cfg(target_os = "linux")]
struct ThreadCpuSampler {
    stop: Arc<AtomicBool>,
    start_proc: u64,
    start_threads: HashMap<u64, (&'static str, u64)>,
    latest_threads: Arc<Mutex<HashMap<u64, (&'static str, u64)>>>,
    join: Option<std::thread::JoinHandle<()>>,
}

#[cfg(target_os = "linux")]
fn merge_cpu_ticks(dst: &mut HashMap<u64, (&'static str, u64)>, sample: HashMap<u64, (&'static str, u64)>) {
    for (tid, (name, ticks)) in sample {
        dst.entry(tid)
            .and_modify(|e| (e.0, e.1) = (name, e.1.max(ticks)))
            .or_insert((name, ticks));
    }
}

#[cfg(target_os = "linux")]
impl ThreadCpuSampler {
    fn start() -> Self {
        let (start_proc, start_threads) = (read_process_cpu_ticks(), read_thread_cpu_ticks());
        let latest_threads = Arc::new(Mutex::new(start_threads.clone()));
        let stop = Arc::new(AtomicBool::new(false));
        let (bg_stop, bg_latest) = (Arc::clone(&stop), Arc::clone(&latest_threads));
        let join = std::thread::spawn(move || {
            while !bg_stop.load(Ordering::Acquire) {
                merge_cpu_ticks(
                    &mut bg_latest.lock().expect("cpu sampler lock"),
                    read_thread_cpu_ticks(),
                );
                sleep(ms(200));
            }
        });
        Self {
            stop,
            start_proc,
            start_threads,
            latest_threads,
            join: Some(join),
        }
    }

    fn finish(mut self) -> (f64, HashMap<&'static str, (f64, f64)>) {
        self.stop.store(true, Ordering::Release);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        let end_proc = read_process_cpu_ticks();
        let mut guard = self.latest_threads.lock().expect("cpu sampler lock");
        merge_cpu_ticks(&mut guard, read_thread_cpu_ticks());
        let hz = linux_clock_ticks_per_sec();
        #[allow(clippy::cast_precision_loss)]
        let proc_secs = (end_proc.saturating_sub(self.start_proc) as f64) / hz;
        let mut by_name: HashMap<&'static str, (f64, f64)> = HashMap::new();
        for (tid, (name, end_ticks)) in guard.iter() {
            let start_ticks = self.start_threads.get(tid).map_or(0, |(_, t)| *t);
            #[allow(clippy::cast_precision_loss)]
            let secs = (end_ticks.saturating_sub(start_ticks) as f64) / hz;
            let entry = by_name.entry(*name).or_insert((0.0, 0.0));
            (entry.0, entry.1) = (entry.0 + secs, entry.1.max(secs));
        }
        (proc_secs, by_name)
    }
}

#[cfg(not(target_os = "linux"))]
struct ThreadCpuSampler;

#[cfg(not(target_os = "linux"))]
impl ThreadCpuSampler {
    fn start() -> Self {
        Self
    }

    fn finish(self) -> (f64, HashMap<&'static str, (f64, f64)>) {
        (0.0, HashMap::new())
    }
}

fn build_scrollback_seed_bytes(rows: usize) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(rows * 12);
    for idx in 1..=rows {
        let _ = write!(&mut bytes, "HIST:{idx:05}\r\n");
    }
    bytes
}

fn spawn_heavy_load_terminals(
    sock_path: &Path,
    go_path: &Path,
    stop_path: &Path,
    stream_lines_per_sec: u32,
) -> Vec<Terminal> {
    let seed = build_scrollback_seed_bytes(HEAVY_SCROLLBACK_ROWS + 20);
    let echo_py = concat!(
        "import os, socket, sys, tty\n",
        "tty.setraw(0)\n",
        "s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)\n",
        "s.connect(sys.argv[1])\n",
        "os.write(1, b'\\x1b[2J\\x1b[HREADY\\r\\n')\n",
        "while True:\n",
        "    b = os.read(0, 1)\n",
        "    if not b:\n",
        "        break\n",
        "    s.sendall(b)\n",
        "    os.write(1, b)\n",
    );
    let stream_py = concat!(
        "import os, sys, time\n",
        "go_path, stop_path, idx, rate = sys.argv[1], sys.argv[2], sys.argv[3], float(sys.argv[4])\n",
        "while not os.path.exists(go_path) and not os.path.exists(stop_path):\n",
        "    time.sleep(0.02)\n",
        "interval = 1.0 / rate\n",
        "next_t = time.monotonic()\n",
        "seq = 0\n",
        "while not os.path.exists(stop_path):\n",
        "    seq += 1\n",
        "    os.write(1, f'STREAM:{idx}:{seq:06d} synthetic load line for scrollback test\\r\\n'.encode())\n",
        "    next_t += interval\n",
        "    wait = next_t - time.monotonic()\n",
        "    if wait > 0:\n",
        "        time.sleep(wait)\n",
    );

    let mut terminals = Vec::with_capacity(HEAVY_PANEL_COUNT);
    for idx in 0..HEAVY_PANEL_COUNT {
        let args = if idx == 0 {
            vec![
                "-c".into(),
                "exec python3 -u -c \"$1\" \"$2\"".into(),
                "_".into(),
                echo_py.into(),
                sock_path.display().to_string(),
            ]
        } else if idx <= HEAVY_STREAMING_PANELS {
            vec![
                "-c".into(),
                "exec python3 -u -c \"$1\" \"$2\" \"$3\" \"$4\" \"$5\"".into(),
                "_".into(),
                stream_py.into(),
                go_path.display().to_string(),
                stop_path.display().to_string(),
                idx.to_string(),
                stream_lines_per_sec.to_string(),
            ]
        } else {
            vec!["-c".into(), "exec sleep 300".into()]
        };
        let pty = Terminal::spawn(TerminalSpawnOptions {
            program: "/bin/sh".into(),
            args,
            cwd: None,
            rows: 10,
            cols: 80,
            cell_width: 8,
            cell_height: 16,
            scrollback_limit: HEAVY_SCROLLBACK_ROWS,
            window_id: 1,
            replay_bytes: seed.clone(),
            env: HashMap::new(),
            kitty_keyboard: false,
        })
        .expect("spawn heavy load pty");
        terminals.push(pty);
    }
    terminals
}

fn start_heavy_publisher(hub: &HubHandle, terminals: &[Terminal]) -> SyncPublisher {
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
    pub_cfg.poll_interval = PRODUCTION_POLL_INTERVAL;
    let publisher = SyncPublisher::start(pub_cfg).expect("start publisher");
    let mut ws = SyncWorkspaceSummary::default();
    (ws.workspace_id, ws.name, ws.cwd) = ("ws-1".into(), "work".into(), "/tmp".into());
    let panels = terminals
        .iter()
        .enumerate()
        .map(|(idx, pty)| {
            let pid = format!("p-{}", idx + 1);
            SyncPanelRegistration::new(&pid, "ws-1", &pid, SyncPanelKind::Shell, Some(pty.sync_handle()))
        })
        .collect();
    let mut cat = SyncNodeCatalog::default();
    (cat.workspaces, cat.panels) = (vec![ws], panels);
    publisher.set_catalog(cat);
    publisher
}

fn hub_panel_stored_lines(hub: &HubHandle, panel_id: &str, epoch: u64) -> u64 {
    let req = ScrollbackPageRequest {
        node_id: "home-a".into(),
        panel_id: panel_id.into(),
        epoch,
        end_line_no_exclusive: i64::MAX as u64,
        limit: 1,
        request_id: 1,
    };
    hub.with_store(|st| st.page_scrollback(&req))
        .ok()
        .flatten()
        .map_or(0, |resp| {
            let tail = resp.start_line_no.saturating_add(resp.lines.len() as u64);
            tail.saturating_sub(resp.base_line_no)
        })
}

fn wait_for_heavy_seed(hub: &HubHandle, sub: &SyncSubscriber, focus_mirror: &Terminal) -> Duration {
    let target = u64::try_from(HEAVY_SCROLLBACK_ROWS).expect("u64");
    let started = Instant::now();
    let deadline = started + Duration::from_secs(240);
    while Instant::now() < deadline {
        let ready_screen = focus_mirror.screen_rows().iter().any(|(row, _)| row.contains("READY"));
        let hub_seeded = hub.with_store(|st| st.board_summary()).is_ok_and(|summary| {
            summary.panels.len() == HEAVY_PANEL_COUNT
                && summary
                    .panels
                    .iter()
                    .all(|panel| panel.epoch > 0 && hub_panel_stored_lines(hub, &panel.panel_id, panel.epoch) >= target)
        });
        let sub_caught_up = hub_seeded
            && (1..=HEAVY_PANEL_COUNT).all(|idx| {
                let pid = format!("p-{idx}");
                sub.panel_mirror("home-a", &pid)
                    .is_some_and(|m| m.tail_line_no() >= target)
            });
        if ready_screen && sub_caught_up {
            return started.elapsed();
        }
        sleep(ms(250));
    }
    let summary = hub.with_store(|st| st.board_summary()).ok();
    let seeded_count = summary.as_ref().map_or(0, |s| {
        s.panels
            .iter()
            .filter(|panel| panel.epoch > 0 && hub_panel_stored_lines(hub, &panel.panel_id, panel.epoch) >= target)
            .count()
    });
    panic!(
        "timed out waiting for 25x24000 seed (hub_seeded={seeded_count}/{HEAVY_PANEL_COUNT}, elapsed={:?})",
        started.elapsed()
    );
}

fn max_ms(samples: &[f64]) -> f64 {
    samples.iter().copied().fold(0.0_f64, f64::max)
}

struct HeavyStageSamples {
    away_to_sock: Vec<f64>,
    hub_pub_pty: Vec<f64>,
    pty_to_hub_fwd: Vec<f64>,
    hub_fwd_to_apply: Vec<f64>,
    total_echo: Vec<f64>,
    sent_keys: usize,
    timed_out: usize,
}

fn run_heavy_keystroke_loop(
    focus_mirror: &Terminal,
    mirror_wake_pair: &Arc<(Mutex<u64>, Condvar)>,
    marks: &Arc<Mutex<StageMarks>>,
    measure_start: Instant,
) -> HeavyStageSamples {
    let mut samples = HeavyStageSamples {
        away_to_sock: Vec::with_capacity(HEAVY_KEYS.len()),
        hub_pub_pty: Vec::with_capacity(HEAVY_KEYS.len()),
        pty_to_hub_fwd: Vec::with_capacity(HEAVY_KEYS.len()),
        hub_fwd_to_apply: Vec::with_capacity(HEAVY_KEYS.len()),
        total_echo: Vec::with_capacity(HEAVY_KEYS.len()),
        sent_keys: 0,
        timed_out: 0,
    };
    for (idx, &key) in HEAVY_KEYS.iter().enumerate() {
        if idx > 0 && measure_start.elapsed() >= HEAVY_MEASURE_WINDOW {
            break;
        }
        let needle = char::from(key);
        let t_queued = Instant::now();
        samples.sent_keys += 1;
        focus_mirror.write_input(&[key]);

        let deadline = t_queued + HEAVY_KEY_TIMEOUT;
        let mut applied_at = None;
        while Instant::now() < deadline {
            if focus_mirror
                .screen_rows()
                .iter()
                .any(|(row, _)| row.contains(needle) && !row.contains("READY"))
            {
                applied_at = Some(Instant::now());
                break;
            }
            let guard = mirror_wake_pair.0.lock().expect("wake lock");
            let _ = mirror_wake_pair.1.wait_timeout(guard, ms(20)).expect("wait");
        }
        if let Some(t_applied) = applied_at {
            samples
                .total_echo
                .push(dur_ms(t_applied.saturating_duration_since(t_queued)));
            let m = marks.lock().expect("marks");
            let t_sent = m.sent.get(&key).copied();
            let t_pty = m.pty_write.get(&key).copied();
            let t_fwd = m.hub_fwd.get(&key).copied();
            drop(m);
            if let Some(s) = t_sent {
                samples.away_to_sock.push(dur_ms(s.saturating_duration_since(t_queued)));
                if let Some(p) = t_pty {
                    samples.hub_pub_pty.push(dur_ms(p.saturating_duration_since(s)));
                }
            }
            if let (Some(p), Some(f)) = (t_pty, t_fwd) {
                samples.pty_to_hub_fwd.push(dur_ms(f.saturating_duration_since(p)));
            }
            if let Some(f) = t_fwd {
                samples
                    .hub_fwd_to_apply
                    .push(dur_ms(t_applied.saturating_duration_since(f)));
            }
        } else {
            samples.timed_out += 1;
        }
        if idx + 1 < HEAVY_KEYS.len() && measure_start.elapsed() < HEAVY_MEASURE_WINDOW {
            let next_target = t_queued + HEAVY_KEY_SPACING;
            if let Some(wait) = next_target.checked_duration_since(Instant::now()) {
                sleep(wait);
            }
        }
    }
    samples
}

struct HeavyRunReport<'a> {
    rate_lps: u32,
    samples: &'a HeavyStageSamples,
    sub: &'a SyncSubscriber,
    measure_start: Instant,
    wall_secs: f64,
    proc_cpu_s: f64,
    thread_cpu: &'a HashMap<&'static str, (f64, f64)>,
    hub_db: &'a Path,
}

fn print_heavy_load_summary(r: &HeavyRunReport<'_>) {
    let hub_history = r.sub.hub_latency();
    let dead_link_disconnects = hub_history
        .samples()
        .iter()
        .filter(|s| s.at >= r.measure_start && s.event == HubLatencyEvent::Disconnected)
        .count();
    let missed_pings = hub_history
        .samples()
        .iter()
        .filter(|s| s.at >= r.measure_start && s.event == HubLatencyEvent::Missed)
        .count();
    let sub_metrics = r.sub.input_latency();
    let db_bytes = std::fs::metadata(r.hub_db).map_or(0, |m| m.len());
    let wal_bytes = std::fs::metadata(r.hub_db.with_file_name("hub.sqlite-wal")).map_or(0, |m| m.len());
    let rate = r.rate_lps;

    println!(
        "HEAVY_LOAD rate_lps={rate} panels={HEAVY_PANEL_COUNT} rows={HEAVY_SCROLLBACK_ROWS} streaming={HEAVY_STREAMING_PANELS} keys={} echoed={} timed_out={} wall_s={:.2} db_bytes={db_bytes} wal_bytes={wal_bytes}",
        r.samples.sent_keys,
        r.samples.total_echo.len(),
        r.samples.timed_out,
        r.wall_secs,
    );
    for (name, values) in [
        ("away_queue_to_socket", &r.samples.away_to_sock),
        ("hub_to_publisher_to_pty", &r.samples.hub_pub_pty),
        ("pty_echo_to_hub_forward", &r.samples.pty_to_hub_fwd),
        ("hub_forward_to_away_apply", &r.samples.hub_fwd_to_apply),
        ("total_typing_echo", &r.samples.total_echo),
    ] {
        println!(
            "HEAVY_STAGE rate_lps={rate} stage={name} p50_ms={:.2} p95_ms={:.2} max_ms={:.2} count={}",
            percentile_ms(values, 0.50),
            percentile_ms(values, 0.95),
            max_ms(values),
            values.len(),
        );
    }
    for (metric, stat) in [
        ("typing_echo", sub_metrics.typing_echo),
        ("typing_delivery", sub_metrics.typing_delivery),
    ] {
        if let Some(v) = stat {
            println!(
                "HEAVY_SUBSCRIBER rate_lps={rate} metric={metric} p50_ms={:.2} p95_ms={:.2} max_ms={:.2} count={}",
                dur_ms(v.p50),
                dur_ms(v.p95),
                dur_ms(v.max),
                v.count,
            );
        }
    }
    println!(
        "HEAVY_DISCONNECTS rate_lps={rate} dead_link_disconnects={dead_link_disconnects} missed_pings={missed_pings} sub_online={} sub_err={:?}",
        r.sub.is_online(),
        r.sub.last_error(),
    );
    println!(
        "HEAVY_THREAD_CPU rate_lps={rate} thread=process_total cpu_s={:.2} pct_one_core={:.1}",
        r.proc_cpu_s,
        (r.proc_cpu_s / r.wall_secs.max(0.001)) * 100.0,
    );
    for name in [
        "horizon-hub-conn",
        "horizon-hub-tick",
        "horizon-hub-accept",
        "horizon-hub-db",
        "horizon-sync-pub",
        "horizon-sync-sub",
    ] {
        let (total_s, max_tid_s) = r.thread_cpu.get(name).copied().unwrap_or((0.0, 0.0));
        let share_pct = if r.proc_cpu_s > 0.0 {
            (total_s / r.proc_cpu_s) * 100.0
        } else {
            0.0
        };
        println!(
            "HEAVY_THREAD_CPU rate_lps={rate} thread={name} cpu_s={total_s:.2} max_tid_cpu_s={max_tid_s:.2} pct_one_core={:.1} share_of_process_pct={share_pct:.1}",
            (total_s / r.wall_secs.max(0.001)) * 100.0,
        );
    }
}

fn spawn_pty_mark_listener(sock_path: &Path, marks: Arc<Mutex<StageMarks>>) -> Arc<AtomicBool> {
    let unix_listener = UnixListener::bind(sock_path).expect("bind unix sock");
    let stop_unix = Arc::new(AtomicBool::new(false));
    let bg_stop = Arc::clone(&stop_unix);
    std::thread::spawn(move || {
        if let Ok((mut conn, _)) = unix_listener.accept() {
            let mut b = [0u8; 1];
            while !bg_stop.load(Ordering::Acquire) {
                if !matches!(conn.read(&mut b), Ok(1)) {
                    break;
                }
                marks
                    .lock()
                    .expect("marks")
                    .pty_write
                    .entry(b[0])
                    .or_insert_with(Instant::now);
            }
        }
    });
    stop_unix
}

type WakePair = Arc<(Mutex<u64>, Condvar)>;

struct HeavySubscriber {
    sub: SyncSubscriber,
    mirrors: Vec<Terminal>,
    wake_pair: WakePair,
}

fn start_heavy_subscriber(hub: &HubHandle, relay_addr: SocketAddr, cache_path: std::path::PathBuf) -> HeavySubscriber {
    let sub_tok = hub
        .with_store(|st| st.issue_device("dev-away", "Away", DeviceRole::Full, "", unix_now_ms()))
        .expect("issue sub")
        .bearer_token;
    let mut sub_cfg = SyncSubscriberConfig::new(
        &format!("ws://{relay_addr}/sync"),
        SyncSubscriberAuth::bearer(&sub_tok),
        cache_path,
        "dev-away",
        "Away",
        DeviceRole::Full,
    );
    sub_cfg.poll_interval = PRODUCTION_POLL_INTERVAL;
    let sub = SyncSubscriber::start(sub_cfg).expect("start subscriber");
    let mut mirrors = Vec::with_capacity(HEAVY_PANEL_COUNT);
    let mut visible = Vec::with_capacity(HEAVY_PANEL_COUNT);
    for idx in 0..HEAVY_PANEL_COUNT {
        let pid = format!("p-{}", idx + 1);
        let (mirror_term, mirror_handle) = Terminal::spawn_synced_mirror(10, 80, HEAVY_SCROLLBACK_ROWS);
        sub.attach_mirror("home-a", &pid, &mirror_handle);
        visible.push(PanelRef {
            node_id: "home-a".into(),
            panel_id: pid,
        });
        mirrors.push(mirror_term);
    }
    let wake_pair = Arc::new((Mutex::new(0u64), Condvar::new()));
    let wake_pair_clone = Arc::clone(&wake_pair);
    let wake_cb: OutputWake = Arc::new(move |_| {
        let mut guard = wake_pair_clone.0.lock().expect("wake lock");
        *guard += 1;
        wake_pair_clone.1.notify_all();
    });
    mirrors[0].attach_output_wake(&wake_cb);
    sub.set_visible_panels(visible);
    HeavySubscriber {
        sub,
        mirrors,
        wake_pair,
    }
}

fn run_heavy_scrollback_case(stream_lines_per_sec: u32) {
    let dir = tempdir().expect("tempdir");
    let sock_path = dir.path().join("pty-mark.sock");
    let go_path = dir.path().join("stream-go");
    let stop_path = dir.path().join("stream-stop");
    let marks = Arc::new(Mutex::new(StageMarks::default()));
    let stop_unix = spawn_pty_mark_listener(&sock_path, Arc::clone(&marks));

    let hub_db = dir.path().join("hub.sqlite");
    let mut hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), hub_db.clone());
    hub_cfg.flush_interval = ms(DEFAULT_FLUSH_INTERVAL_MS);
    let hub = start_hub(&hub_cfg).expect("start hub");

    let sniff_active = Arc::new(AtomicBool::new(false));
    let relay = InspectingDelayRelay::start_filtered(
        hub.local_addr(),
        Duration::ZERO,
        Arc::clone(&marks),
        HEAVY_KEYS.to_vec(),
        Some("p-1"),
        Arc::clone(&sniff_active),
    );
    let terminals = spawn_heavy_load_terminals(&sock_path, &go_path, &stop_path, stream_lines_per_sec);
    let mut publisher = start_heavy_publisher(&hub, &terminals);
    let mut heavy_sub = start_heavy_subscriber(&hub, relay.addr, dir.path().join("sub.sqlite"));

    let seed_elapsed = wait_for_heavy_seed(&hub, &heavy_sub.sub, &heavy_sub.mirrors[0]);
    let seed_db_bytes = std::fs::metadata(&hub_db).map_or(0, |m| m.len());
    let seed_wal_bytes = std::fs::metadata(dir.path().join("hub.sqlite-wal")).map_or(0, |m| m.len());
    println!(
        "HEAVY_SEED rate_lps={stream_lines_per_sec} panels={HEAVY_PANEL_COUNT} rows={HEAVY_SCROLLBACK_ROWS} elapsed_ms={:.1} db_bytes={seed_db_bytes} wal_bytes={seed_wal_bytes}",
        dur_ms(seed_elapsed)
    );
    sleep(ms(500));
    std::fs::write(&go_path, b"go").expect("write stream trigger");
    sleep(Duration::from_secs(1));

    sniff_active.store(true, Ordering::Release);
    let measure_start = Instant::now();
    let cpu_sampler = ThreadCpuSampler::start();
    let samples = run_heavy_keystroke_loop(&heavy_sub.mirrors[0], &heavy_sub.wake_pair, &marks, measure_start);
    let wall_secs = measure_start.elapsed().as_secs_f64();
    let (proc_cpu_s, thread_cpu) = cpu_sampler.finish();
    let _ = std::fs::write(&stop_path, b"stop");

    print_heavy_load_summary(&HeavyRunReport {
        rate_lps: stream_lines_per_sec,
        samples: &samples,
        sub: &heavy_sub.sub,
        measure_start,
        wall_secs,
        proc_cpu_s,
        thread_cpu: &thread_cpu,
        hub_db: &hub_db,
    });

    stop_unix.store(true, Ordering::Release);
    assert!(
        samples.sent_keys > 0,
        "no keystroke attempted during 25-panel heavy load at {stream_lines_per_sec} lines/s"
    );
    assert!(heavy_sub.sub.shutdown(Duration::from_secs(15)));
    assert!(publisher.shutdown(Duration::from_secs(15)));
    drop(hub);
    drop(terminals);
}

#[test]
#[ignore = "real-time measurement; 25 panels x 24k rows x 5 streaming hub load profile"]
fn sync_echo_heavy_scrollback_profile() {
    run_heavy_scrollback_case(4);
    run_heavy_scrollback_case(20);
}
