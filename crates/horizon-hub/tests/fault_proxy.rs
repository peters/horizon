use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use horizon_hub::{HubConfig, HubError, build_bearer_ws_request, start_hub, unix_now_ms, ws_transport_config};
use horizon_sync_protocol::{
    Attention, BoardSummary, DeviceRole, EnvelopePayload, Hello, LineLogBatch, NodePublish, PROTOCOL_VERSION,
    PanelKind, PanelMirrorState, PanelPublisherState, PanelRef, PanelSummary, Pong, RetentionPolicy, ScreenSnapshot,
    ScrollbackPageRequest, SetSubscription, SyncEnvelope, WorkspaceSummary, decode_and_sanitize_envelope,
    encode_envelope,
};
use socket2::{Domain, Socket, Type};
use tungstenite::client::client_with_config;
use tungstenite::{Message, WebSocket};

#[path = "fault_proxy/back_pressure.rs"]
mod back_pressure;
#[path = "fault_proxy/board_delivery.rs"]
mod board_delivery;
#[path = "fault_proxy/new_epoch.rs"]
mod new_epoch;
#[path = "fault_proxy/urgent_first.rs"]
mod urgent_first;

/// Small, so that a stalled link fills after few bytes on each platform.
const PROXY_RECEIVE_BUFFER: usize = 64 * 1024;

#[derive(Default)]
struct ProxyControl {
    stall_upstream: AtomicBool,
    stall_downstream: AtomicBool,
    delay_ms: AtomicU64,
    /// Speed toward the client in kbit/s. 0 = no limit.
    downstream_kbit: AtomicU64,
    stop: AtomicBool,
    hub_closed: AtomicBool,
    held_sockets: Mutex<Vec<Arc<TcpStream>>>,
}

struct FaultProxy {
    listen_addr: SocketAddr,
    ctrl: Arc<ProxyControl>,
}

impl FaultProxy {
    fn start(target: SocketAddr) -> Self {
        Self::with_receive_buffer(target, PROXY_RECEIVE_BUFFER)
    }

    fn with_receive_buffer(target: SocketAddr, receive_buffer: usize) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fault proxy");
        let listen_addr = listener.local_addr().expect("proxy local_addr");
        let ctrl = Arc::new(ProxyControl::default());
        let bg = Arc::clone(&ctrl);
        std::thread::spawn(move || {
            for incoming in listener.incoming() {
                if bg.stop.load(Ordering::Acquire) {
                    break;
                }
                let (Ok(c), Ok(u)) = (incoming, connect_with_small_buffer(target, receive_buffer)) else {
                    continue;
                };
                // Shared and not cloned: a process on macOS can have only 256 open files.
                let (c, u) = (Arc::new(c), Arc::new(u));
                if let Ok(mut g) = bg.held_sockets.lock() {
                    g.extend([Arc::clone(&c), Arc::clone(&u)]);
                }
                spawn_pipe(Arc::clone(&c), Arc::clone(&u), Arc::clone(&bg), true);
                spawn_pipe(u, c, Arc::clone(&bg), false);
            }
        });
        Self { listen_addr, ctrl }
    }

    fn set_half_open(&self, stalled: bool) {
        self.ctrl.stall_upstream.store(stalled, Ordering::Release);
        self.ctrl.stall_downstream.store(stalled, Ordering::Release);
    }

    fn sever_active(&self) {
        if let Ok(mut guard) = self.ctrl.held_sockets.lock() {
            for sock in guard.drain(..) {
                let _ = sock.shutdown(std::net::Shutdown::Both);
            }
        }
    }
}

impl Drop for FaultProxy {
    fn drop(&mut self) {
        self.ctrl.stop.store(true, Ordering::Release);
        self.sever_active();
        let _ = TcpStream::connect_timeout(&self.listen_addr, Duration::from_millis(20));
    }
}

fn connect_with_small_buffer(target: SocketAddr, receive_buffer: usize) -> std::io::Result<TcpStream> {
    let socket = Socket::new(Domain::for_address(target), Type::STREAM, None)?;
    socket.set_recv_buffer_size(receive_buffer)?;
    socket.connect(&target.into())?;
    Ok(socket.into())
}

fn spawn_pipe(rx: Arc<TcpStream>, tx: Arc<TcpStream>, ctrl: Arc<ProxyControl>, upstream: bool) {
    let _ = rx.set_read_timeout(Some(Duration::from_millis(15)));
    let _ = tx.set_nodelay(true);
    std::thread::spawn(move || {
        let (mut rx, mut tx) = (&*rx, &*tx);
        let stall = if upstream {
            &ctrl.stall_upstream
        } else {
            &ctrl.stall_downstream
        };
        let mut buf = [0u8; 8192];
        while !ctrl.stop.load(Ordering::Acquire) {
            if stall.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(15));
                continue;
            }
            match rx.read(&mut buf) {
                Ok(0) => {
                    let _ = tx.shutdown(std::net::Shutdown::Both);
                    break;
                }
                Ok(n) => {
                    // A link that stands still keeps the bytes that are on the way.
                    while stall.load(Ordering::Acquire) && !ctrl.stop.load(Ordering::Acquire) {
                        std::thread::sleep(Duration::from_millis(15));
                    }
                    let d = ctrl.delay_ms.load(Ordering::Relaxed);
                    if d > 0 {
                        std::thread::sleep(Duration::from_millis(d));
                    }
                    let kbit = ctrl.downstream_kbit.load(Ordering::Relaxed);
                    if !upstream && kbit > 0 {
                        std::thread::sleep(Duration::from_micros(n as u64 * 8_000 / kbit));
                    }
                    if tx.write_all(&buf[..n]).is_err() || tx.flush().is_err() {
                        if upstream {
                            ctrl.hub_closed.store(true, Ordering::Release);
                        }
                        break;
                    }
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(_) => {
                    let _ = tx.shutdown(std::net::Shutdown::Both);
                    break;
                }
            }
        }
    });
}

fn fast_hub_config(db_path: std::path::PathBuf) -> HubConfig {
    let mut cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), db_path);
    cfg.ping_interval = Duration::from_millis(250);
    cfg.silence_timeout = Duration::from_secs(5);
    cfg.hello_timeout = Duration::from_secs(5);
    cfg.flush_interval = Duration::from_millis(30);
    cfg.retention = RetentionPolicy::new(25, 16_384);
    cfg
}

fn connect_peer(
    addr: SocketAddr,
    token: &str,
    id: &str,
    role: DeviceRole,
    node_id: &str,
) -> (WebSocket<TcpStream>, String) {
    connect_capable_peer(addr, token, id, role, node_id, &[])
}

fn connect_capable_peer(
    addr: SocketAddr,
    token: &str,
    id: &str,
    role: DeviceRole,
    node_id: &str,
    capabilities: &[&str],
) -> (WebSocket<TcpStream>, String) {
    let stream = TcpStream::connect(addr).expect("connect tcp");
    stream.set_nodelay(true).expect("nodelay");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("handshake read timeout");
    let req = build_bearer_ws_request(&format!("ws://{addr}/sync"), token).expect("bearer req");
    let (mut ws, _) = client_with_config(req, stream, Some(ws_transport_config())).expect("ws handshake");
    ws.get_ref()
        .set_read_timeout(Some(Duration::from_millis(40)))
        .expect("read timeout");
    let hello = Hello {
        protocol_version: PROTOCOL_VERSION,
        device_id: id.into(),
        display_name: id.into(),
        role: role as i32,
        node_id: node_id.into(),
        capabilities: capabilities.iter().map(ToString::to_string).collect(),
        ..Default::default()
    };
    send_payload(&mut ws, EnvelopePayload::Hello(hello));
    let Some(EnvelopePayload::Welcome(w)) = recv_until(&mut ws, Duration::from_secs(10), |p| {
        matches!(p, EnvelopePayload::Welcome(_))
    }) else {
        panic!("expected Welcome frame");
    };
    assert_eq!(w.protocol_version, PROTOCOL_VERSION);
    (ws, w.store_id)
}

fn send_payload(ws: &mut WebSocket<TcpStream>, payload: EnvelopePayload) {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    ws.send(Message::Binary(bytes.into())).expect("ws send");
}

fn recv_until(
    ws: &mut WebSocket<TcpStream>,
    timeout: Duration,
    mut pred: impl FnMut(&EnvelopePayload) -> bool,
) -> Option<EnvelopePayload> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        match ws.read() {
            Ok(Message::Binary(bytes)) => {
                let payload = decode_and_sanitize_envelope(&bytes).expect("valid envelope").payload?;
                if let EnvelopePayload::Ping(p) = &payload {
                    let pong = encode_envelope(&SyncEnvelope {
                        payload: Some(EnvelopePayload::Pong(Pong {
                            seq: p.seq,
                            sent_at_ms: p.sent_at_ms,
                            node_health: Vec::new(),
                        })),
                    })
                    .expect("pong");
                    let _ = ws.send(Message::Binary(pong.into()));
                }
                if pred(&payload) {
                    return Some(payload);
                }
            }
            Ok(Message::Ping(_)) => {
                let _ = ws.flush();
            }
            Ok(Message::Close(_)) => return None,
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => return None,
        }
    }
    None
}

fn sample_publish(node_id: &str, ws_id: &str, panel_ids: &[&str], rev: u64) -> NodePublish {
    let ws = WorkspaceSummary {
        node_id: node_id.into(),
        workspace_id: ws_id.into(),
        name: ws_id.into(),
        cwd: "/work".into(),
        ..Default::default()
    };
    let panels = panel_ids
        .iter()
        .map(|&pid| PanelSummary {
            node_id: node_id.into(),
            panel_id: pid.into(),
            workspace_id: ws_id.into(),
            title: pid.into(),
            kind: PanelKind::Claude as i32,
            attention: Attention::NeedsYou as i32,
            active_prompt_id: "prompt-7".into(),
            ..Default::default()
        })
        .collect();
    NodePublish {
        node_id: node_id.into(),
        catalog_rev: rev,
        workspaces: vec![ws],
        panels,
        machines: Vec::new(),
        agent_models: Vec::new(),
        pending_restart: None,
        health: None,
        desktops: Vec::new(),
        ..Default::default()
    }
}

fn sample_screen(node_id: &str, panel_id: &str, epoch: u64, rev: u64, text: &str) -> ScreenSnapshot {
    ScreenSnapshot {
        node_id: node_id.into(),
        panel_id: panel_id.into(),
        epoch,
        screen_rev: rev,
        rows: 24,
        cols: 80,
        cursor_visible: true,
        lines: vec![text.into()],
        ..Default::default()
    }
}

fn issue_trio(hub: &horizon_hub::HubHandle) -> (String, String, String) {
    hub.with_store(|s| {
        let now = unix_now_ms();
        Ok::<_, HubError>((
            s.issue_device("dev-a", "Node A", DeviceRole::Full, "node-a", now)?
                .bearer_token
                .to_string(),
            s.issue_device("dev-b", "Node B", DeviceRole::Full, "node-b", now)?
                .bearer_token
                .to_string(),
            s.issue_device("dev-v", "Viewer", DeviceRole::Full, "", now)?
                .bearer_token
                .to_string(),
        ))
    })
    .expect("issue tokens")
}

#[test]
fn half_open_node_times_out_while_sibling_and_offline_reads_survive() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("hub.sqlite");
    let mut cfg = fast_hub_config(db_path.clone());
    (cfg.ping_interval, cfg.silence_timeout) = (Duration::from_millis(80), Duration::from_millis(650));
    let hub = start_hub(&cfg).expect("start hub");
    let proxy_a = FaultProxy::start(hub.local_addr());
    let (tok_a, tok_b, tok_v) = issue_trio(&hub);

    let (mut ws_a, store_id) = connect_peer(proxy_a.listen_addr, &tok_a, "dev-a", DeviceRole::Full, "node-a");
    let (mut ws_b, _) = connect_peer(hub.local_addr(), &tok_b, "dev-b", DeviceRole::Full, "node-b");
    let (mut ws_v, _) = connect_peer(hub.local_addr(), &tok_v, "dev-v", DeviceRole::Full, "");

    send_payload(
        &mut ws_a,
        EnvelopePayload::NodePublish(sample_publish("node-a", "ws-a", &["pa-1"], 1)),
    );
    send_payload(
        &mut ws_b,
        EnvelopePayload::NodePublish(sample_publish("node-b", "ws-b", &["pb-1"], 1)),
    );
    let raw_lines = vec![
        "\x1b]52;c;c2VjcmV0\x07\x1b[32mbuild-ok\x1b[0m".into(),
        "line-two".into(),
    ];
    let batch = LineLogBatch {
        node_id: "node-a".into(),
        panel_id: "pa-1".into(),
        epoch: 1,
        base_line_no: 0,
        start_line_no: 0,
        lines: raw_lines,
    };
    send_payload(&mut ws_a, EnvelopePayload::LineLogBatch(batch));
    send_payload(
        &mut ws_a,
        EnvelopePayload::ScreenSnapshot(sample_screen("node-a", "pa-1", 1, 2, "prompt>")),
    );
    assert!(
        recv_until(
            &mut ws_a,
            Duration::from_secs(2),
            |p| matches!(p, EnvelopePayload::PanelSyncRequest(r) if r.cursors.iter().any(|c| c.acked_line_no == 2))
        )
        .is_some()
    );

    proxy_a.set_half_open(true);
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut saw_a_offline_b_online = false;
    while Instant::now() < deadline && !saw_a_offline_b_online {
        let _ = recv_until(&mut ws_b, Duration::from_millis(20), |_| false);
        saw_a_offline_b_online = recv_until(&mut ws_v, Duration::from_millis(30), |p| {
            matches!(p, EnvelopePayload::BoardSummary(b)
                if b.nodes.iter().any(|n| n.node_id == "node-a" && !n.online)
                && b.nodes.iter().any(|n| n.node_id == "node-b" && n.online))
        })
        .is_some();
    }
    assert!(
        saw_a_offline_b_online,
        "half-open node-a must time out while node-b stays online"
    );

    verify_offline_reads_and_restart(hub, &tok_v, &store_id, db_path);
}

fn verify_offline_reads_and_restart(
    hub: horizon_hub::HubHandle,
    tok_v: &str,
    store_id: &str,
    db_path: std::path::PathBuf,
) {
    let (mut ws_v2, store_id_2) = connect_peer(hub.local_addr(), tok_v, "dev-v", DeviceRole::Full, "");
    assert_eq!(store_id, store_id_2);
    let vis = vec![PanelRef {
        node_id: "node-a".into(),
        panel_id: "pa-1".into(),
    }];
    send_payload(
        &mut ws_v2,
        EnvelopePayload::SetSubscription(SetSubscription {
            visible_panels: vis,
            cursors: Vec::new(),
        }),
    );
    assert!(
        recv_until(
            &mut ws_v2,
            Duration::from_secs(2),
            |p| matches!(p, EnvelopePayload::ScreenSnapshot(s) if s.screen_rev == 2)
        )
        .is_some()
    );

    let page_req = ScrollbackPageRequest {
        node_id: "node-a".into(),
        panel_id: "pa-1".into(),
        epoch: 1,
        end_line_no_exclusive: u64::MAX,
        limit: 10,
        request_id: 99,
    };
    send_payload(&mut ws_v2, EnvelopePayload::ScrollbackPageRequest(page_req));
    let Some(EnvelopePayload::ScrollbackPageResponse(page)) = recv_until(&mut ws_v2, Duration::from_secs(2), |p| {
        matches!(p, EnvelopePayload::ScrollbackPageResponse(_))
    }) else {
        panic!("expected ScrollbackPageResponse while node-a is offline");
    };
    assert_eq!(page.lines, vec!["\x1b[32mbuild-ok\x1b[0m", "line-two"]);
    drop(hub);

    let hub2 = start_hub(&fast_hub_config(db_path)).expect("restart hub");
    assert_eq!(hub2.store_id(), store_id);
    let summary: BoardSummary = hub2.with_store(|s| s.board_summary()).expect("summary");
    assert_eq!(summary.panels.len(), 2);
}

#[test]
fn cross_node_isolation_and_stalled_subscriber_catch_up_converge() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_hub(&fast_hub_config(tmp.path().join("hub.sqlite"))).expect("start hub");
    let sub_proxy = FaultProxy::start(hub.local_addr());
    let (tok_a, tok_b, tok_v) = issue_trio(&hub);

    let (mut ws_a, _) = connect_peer(hub.local_addr(), &tok_a, "dev-a", DeviceRole::Full, "node-a");
    let (mut ws_b, _) = connect_peer(hub.local_addr(), &tok_b, "dev-b", DeviceRole::Full, "node-b");
    send_payload(
        &mut ws_a,
        EnvelopePayload::NodePublish(sample_publish("node-a", "ws-a", &["pa-1", "pa-temp"], 1)),
    );
    send_payload(
        &mut ws_b,
        EnvelopePayload::NodePublish(sample_publish("node-b", "ws-b", &["pb-1"], 1)),
    );

    let (mut ws_a_bad, _) = connect_peer(hub.local_addr(), &tok_a, "dev-a", DeviceRole::Full, "node-a");
    send_payload(
        &mut ws_a_bad,
        EnvelopePayload::NodePublish(sample_publish("node-b", "ws-b", &[], 99)),
    );
    assert!(
        recv_until(
            &mut ws_a_bad,
            Duration::from_secs(1),
            |p| matches!(p, EnvelopePayload::Error(e) if e.fatal)
        )
        .is_some()
    );

    let (mut ws_a, _) = connect_peer(hub.local_addr(), &tok_a, "dev-a", DeviceRole::Full, "node-a");
    let (mut ws_v, _) = connect_peer(sub_proxy.listen_addr, &tok_v, "dev-v", DeviceRole::Full, "");
    let mut mirror_a = PanelMirrorState::with_retention("node-a", "pa-1", RetentionPolicy::new(25, 16_384));
    let vis = vec![PanelRef {
        node_id: "node-a".into(),
        panel_id: "pa-1".into(),
    }];
    send_payload(
        &mut ws_v,
        EnvelopePayload::SetSubscription(SetSubscription {
            visible_panels: vis.clone(),
            cursors: vec![mirror_a.sync_cursor()],
        }),
    );

    sub_proxy.ctrl.delay_ms.store(10, Ordering::Relaxed);
    sub_proxy.set_half_open(true);
    let mut pub_a = PanelPublisherState::with_retention("node-a", "pa-1", RetentionPolicy::new(25, 16_384));
    let lines: Vec<String> = (0..40).map(|i| format!("row-{i:03}")).collect();
    for batch in pub_a.push_scrollback_lines(&lines) {
        send_payload(&mut ws_a, EnvelopePayload::LineLogBatch(batch));
    }
    for rev in 1..=6 {
        send_payload(
            &mut ws_a,
            EnvelopePayload::ScreenSnapshot(sample_screen("node-a", "pa-1", 1, rev, &format!("scr-{rev}"))),
        );
    }
    send_payload(
        &mut ws_a,
        EnvelopePayload::NodePublish(sample_publish("node-a", "ws-a", &["pa-1"], 2)),
    );
    let _ = recv_until(
        &mut ws_a,
        Duration::from_secs(2),
        |p| matches!(p, EnvelopePayload::PanelSyncRequest(r) if r.cursors.iter().any(|c| c.acked_line_no == 40)),
    );

    sub_proxy.sever_active();
    sub_proxy.ctrl.delay_ms.store(0, Ordering::Relaxed);
    sub_proxy.set_half_open(false);

    let (mut ws_v2, _) = connect_peer(sub_proxy.listen_addr, &tok_v, "dev-v", DeviceRole::Full, "");
    send_payload(
        &mut ws_v2,
        EnvelopePayload::SetSubscription(SetSubscription {
            visible_panels: vis,
            cursors: vec![mirror_a.sync_cursor()],
        }),
    );
    drain_into_mirror(&mut ws_v2, &mut mirror_a);
    assert_eq!(mirror_a.scrollback(), pub_a.scrollback());
    assert_eq!(mirror_a.known_screen_rev(), 6);
    let summary = hub.with_store(|s| s.board_summary()).expect("summary");
    assert!(
        summary
            .panels
            .iter()
            .any(|p| p.node_id == "node-b" && p.panel_id == "pb-1")
    );
    assert!(!summary.panels.iter().any(|p| p.panel_id == "pa-temp"));
    drop(ws_b);
}

fn drain_into_mirror(ws: &mut WebSocket<TcpStream>, mirror: &mut PanelMirrorState) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline && (mirror.tail_line_no() < 40 || mirror.known_screen_rev() < 6) {
        if let Some(p) = recv_until(ws, Duration::from_millis(120), |_| true) {
            match p {
                EnvelopePayload::LineLogBatch(b) if b.panel_id == "pa-1" => {
                    let _ = mirror.apply_line_log_batch(&b);
                }
                EnvelopePayload::ScreenSnapshot(s) if s.panel_id == "pa-1" => {
                    let _ = mirror.apply_screen_snapshot(&s);
                }
                _ => {}
            }
        }
    }
}
