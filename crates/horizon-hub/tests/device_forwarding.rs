use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use horizon_hub::{HubConfig, HubHandle, build_bearer_ws_request, start_hub, unix_now_ms};
use horizon_sync_protocol::{
    CAPABILITY_DEVICE_FRAMES_V1, CAPABILITY_DEVICE_VIDEO_V1, ClientInput, ClientInputPayload, DeviceAction,
    DeviceActionKind, DeviceFrame, DeviceFrameAck, DeviceFrameFormat, DeviceKeyAction, DevicePanelMeta,
    DevicePointerAction, DeviceRole, DeviceWatch, DeviceWatchDemand, DeviceWatchTarget, EnvelopePayload, Hello,
    InputOutcome, LineLogBatch, MAX_DEVICE_ACTION_TTL_MS, NodePublish, PROTOCOL_VERSION, PanelKind, PanelRef,
    PanelSummary, Ping, Pong, ScreenSnapshot, SetSubscription, SyncEnvelope, WorkspaceSummary,
    decode_and_sanitize_envelope, encode_envelope,
};
use tempfile::TempDir;
use tungstenite::{Message, WebSocket, stream::MaybeTlsStream};

type ClientWs = WebSocket<MaybeTlsStream<TcpStream>>;

struct FaultProxy {
    addr: SocketAddr,
    blackout: Arc<AtomicBool>,
    sever: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

impl FaultProxy {
    fn start(target: SocketAddr) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind proxy");
        let addr = listener.local_addr().expect("addr");
        let blackout = Arc::new(AtomicBool::new(false));
        let sever = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let (b, sv, st) = (Arc::clone(&blackout), Arc::clone(&sever), Arc::clone(&stop));
        std::thread::spawn(move || {
            let _ = listener.set_nonblocking(true);
            while !st.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((client, _)) => {
                        let Ok(upstream) = TcpStream::connect(target) else {
                            continue;
                        };
                        let (b1, sv1, st1) = (Arc::clone(&b), Arc::clone(&sv), Arc::clone(&st));
                        let (b2, sv2, st2) = (Arc::clone(&b), Arc::clone(&sv), Arc::clone(&st));
                        let (c_r, c_w) = (client.try_clone().expect("c"), client);
                        let (u_r, u_w) = (upstream.try_clone().expect("u"), upstream);
                        std::thread::spawn(move || pump(c_r, u_w, &b1, &sv1, &st1));
                        std::thread::spawn(move || pump(u_r, c_w, &b2, &sv2, &st2));
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(5)),
                    Err(_) => break,
                }
            }
        });
        Self {
            addr,
            blackout,
            sever,
            stop,
        }
    }

    fn set_blackout(&self, on: bool) {
        self.blackout.store(on, Ordering::Release);
    }

    fn sever_active(&self) {
        self.sever.store(true, Ordering::Release);
        std::thread::sleep(Duration::from_millis(40));
        self.sever.store(false, Ordering::Release);
    }
}

impl Drop for FaultProxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

fn pump(mut src: TcpStream, mut dst: TcpStream, blackout: &AtomicBool, sever: &AtomicBool, stop: &AtomicBool) {
    let _ = src.set_read_timeout(Some(Duration::from_millis(15)));
    let _ = dst.set_write_timeout(Some(Duration::from_millis(50)));
    let mut buf = [0u8; 8_192];
    while !stop.load(Ordering::Acquire) && !sever.load(Ordering::Acquire) {
        if blackout.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        match src.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if dst.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => break,
        }
    }
    let _ = src.shutdown(std::net::Shutdown::Both);
    let _ = dst.shutdown(std::net::Shutdown::Both);
}

fn send_payload(ws: &mut ClientWs, payload: EnvelopePayload) {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    ws.send(Message::Binary(bytes.into())).expect("send");
}

fn connect_client(addr: SocketAddr, token: &str, hello: Hello) -> (ClientWs, Vec<String>) {
    let req = build_bearer_ws_request(&format!("ws://{addr}/sync"), token).expect("req");
    let (mut ws, _) = tungstenite::connect(req).expect("connect");
    if let MaybeTlsStream::Plain(s) = ws.get_ref() {
        let _ = s.set_read_timeout(Some(Duration::from_millis(20)));
    }
    send_payload(&mut ws, EnvelopePayload::Hello(hello));
    let Some(EnvelopePayload::Welcome(w)) = recv_until(&mut ws, Duration::from_secs(10), |p| {
        matches!(p, EnvelopePayload::Welcome(_))
    }) else {
        panic!("expected Welcome");
    };
    (ws, w.capabilities)
}

fn ping_pong_barrier(ws: &mut ClientWs, seq: u64) {
    send_payload(
        ws,
        EnvelopePayload::Ping(Ping {
            seq,
            sent_at_ms: 0,
            node_health: None,
        }),
    );
    assert!(
        recv_until(ws, Duration::from_secs(10), |p| {
            matches!(p, EnvelopePayload::Pong(pong) if pong.seq == seq)
        })
        .is_some(),
        "expected Pong barrier seq={seq}"
    );
}

fn recv_until<F>(ws: &mut ClientWs, timeout: Duration, mut pred: F) -> Option<EnvelopePayload>
where
    F: FnMut(&EnvelopePayload) -> bool,
{
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        match ws.read() {
            Ok(Message::Binary(b)) => {
                let Ok(env) = decode_and_sanitize_envelope(&b) else {
                    continue;
                };
                let Some(payload) = env.payload else { continue };
                if let EnvelopePayload::Ping(p) = &payload {
                    send_payload(
                        ws,
                        EnvelopePayload::Pong(Pong {
                            seq: p.seq,
                            sent_at_ms: p.sent_at_ms,
                            node_health: Vec::new(),
                        }),
                    );
                    continue;
                }
                if pred(&payload) {
                    return Some(payload);
                }
            }
            Err(tungstenite::Error::Io(ref e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            _ => return None,
        }
    }
    None
}

fn mk_hello(device_id: &str, node_id: &str, role: DeviceRole) -> Hello {
    Hello {
        protocol_version: PROTOCOL_VERSION,
        device_id: device_id.into(),
        node_id: node_id.into(),
        display_name: device_id.into(),
        color_idx: 0,
        role: role as i32,
        capabilities: vec![CAPABILITY_DEVICE_FRAMES_V1.into()],
        known_store_id: String::new(),
        ..Default::default()
    }
}

fn device_panel(node_id: &str, panel_id: &str) -> PanelSummary {
    PanelSummary {
        node_id: node_id.into(),
        panel_id: panel_id.into(),
        workspace_id: "ws-1".into(),
        name: "Device".into(),
        title: "Desktop".into(),
        kind: PanelKind::Device as i32,
        device_meta: Some(DevicePanelMeta {
            framebuffer_width: 1_920,
            framebuffer_height: 1_080,
            connected: true,
            desktop_name: "Lab desktop".into(),
            desktop_control: false,
            view_only: false,
        }),
        ..Default::default()
    }
}

fn device_publish(node_id: &str, panels: Vec<PanelSummary>) -> NodePublish {
    NodePublish {
        node_id: node_id.into(),
        catalog_rev: 1,
        workspaces: vec![WorkspaceSummary {
            node_id: node_id.into(),
            workspace_id: "ws-1".into(),
            name: "Main".into(),
            ..Default::default()
        }],
        panels,
        machines: Vec::new(),
        agent_models: Vec::new(),
        pending_restart: None,
        health: None,
        desktops: Vec::new(),
        ..Default::default()
    }
}

fn jpeg_frame(node_id: &str, panel_id: &str, rev: u64, size: usize) -> DeviceFrame {
    let mut data = vec![0xFF, 0xD8, 0xFF, 0xE0];
    data.resize(size.max(64), u8::try_from(rev % 251).unwrap_or(1));
    DeviceFrame {
        node_id: node_id.into(),
        panel_id: panel_id.into(),
        frame_rev: rev,
        framebuffer_width: 1_920,
        framebuffer_height: 1_080,
        encoded_width: 1_280,
        encoded_height: 720,
        format: DeviceFrameFormat::Jpeg as i32,
        data,
        captured_at_ms: unix_now_ms(),
        key_frame: false,
        stream_id: 0,
    }
}

fn sqlite_footprint_bytes(db_path: &Path) -> u64 {
    let mut total = std::fs::metadata(db_path).map_or(0, |m| m.len());
    for ext in ["-wal", "-shm"] {
        let mut p = db_path.as_os_str().to_os_string();
        p.push(ext);
        total = total.saturating_add(std::fs::metadata(p).map_or(0, |m| m.len()));
    }
    total
}

fn send_watch(ws: &mut ClientWs, node_id: &str, panel_id: &str, dims: (u32, u32), fps: u32, quality: u32) {
    send_payload(
        ws,
        EnvelopePayload::DeviceWatch(DeviceWatch {
            targets: vec![DeviceWatchTarget {
                node_id: node_id.into(),
                panel_id: panel_id.into(),
                max_width: dims.0,
                max_height: dims.1,
                max_fps: fps,
                quality,
                preferred_format: DeviceFrameFormat::Jpeg as i32,
                key_frame_epoch: 0,
            }],
        }),
    );
}

fn send_ack(ws: &mut ClientWs, node_id: &str, panel_id: &str, rev: u64) {
    send_payload(
        ws,
        EnvelopePayload::DeviceFrameAck(DeviceFrameAck {
            node_id: node_id.into(),
            panel_id: panel_id.into(),
            frame_rev: rev,
        }),
    );
}

fn issue_tok(hub: &HubHandle, id: &str, name: &str, role: DeviceRole, node: &str) -> String {
    hub.with_store(|s| {
        s.issue_device(id, name, role, node, unix_now_ms())
            .expect("issue")
            .bearer_token
            .to_string()
    })
}

fn recv_demand(ws: &mut ClientWs, expected: u32) -> DeviceWatchDemand {
    let Some(EnvelopePayload::DeviceWatchDemand(d)) = recv_until(
        ws,
        Duration::from_secs(2),
        |p| matches!(p, EnvelopePayload::DeviceWatchDemand(d) if d.active_watchers == expected),
    ) else {
        panic!("expected demand={expected}");
    };
    d
}

fn recv_frame(ws: &mut ClientWs) -> DeviceFrame {
    let Some(EnvelopePayload::DeviceFrame(f)) = recv_until(ws, Duration::from_secs(2), |p| {
        matches!(p, EnvelopePayload::DeviceFrame(_))
    }) else {
        panic!("expected DeviceFrame");
    };
    f
}

fn no_frame_within(ws: &mut ClientWs, dur: Duration) -> bool {
    recv_until(ws, dur, |p| matches!(p, EnvelopePayload::DeviceFrame(_))).is_none()
}

fn start_test_hub() -> (TempDir, std::path::PathBuf, HubHandle) {
    let tmp = TempDir::new().expect("tmp");
    let db_path = tmp.path().join("hub.sqlite");
    let mut cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), db_path.clone());
    cfg.flush_interval = Duration::from_millis(40);
    let hub = start_hub(&cfg).expect("hub");
    (tmp, db_path, hub)
}

#[test]
fn device_demand_aggregation_zero_sqlite_growth_and_owner_isolation() {
    let (_tmp, db_path, hub) = start_test_hub();
    let tok_a = issue_tok(&hub, "dev-a", "Node A", DeviceRole::Full, "node-a");
    let tok_b = issue_tok(&hub, "dev-b", "Node B", DeviceRole::Full, "node-b");
    let tok_v1 = issue_tok(&hub, "dev-v1", "Viewer 1", DeviceRole::Full, "");
    let tok_v2 = issue_tok(&hub, "dev-v2", "Viewer 2", DeviceRole::ViewAndApprove, "");

    let (mut ws_a, caps) = connect_client(hub.local_addr(), &tok_a, mk_hello("dev-a", "node-a", DeviceRole::Full));
    assert!(caps.iter().any(|c| c == CAPABILITY_DEVICE_FRAMES_V1));
    send_payload(
        &mut ws_a,
        EnvelopePayload::NodePublish(device_publish("node-a", vec![device_panel("node-a", "dev-1")])),
    );

    let (mut ws_v1, _) = connect_client(hub.local_addr(), &tok_v1, mk_hello("dev-v1", "", DeviceRole::Full));
    let (mut ws_v2, _) = connect_client(
        hub.local_addr(),
        &tok_v2,
        mk_hello("dev-v2", "", DeviceRole::ViewAndApprove),
    );
    assert!(
        recv_until(&mut ws_v1, Duration::from_secs(2), |p| {
            matches!(p, EnvelopePayload::BoardSummary(b) if b.panels.iter().any(|pn| pn.panel_id == "dev-1" && pn.device_meta.is_some()))
        })
        .is_some()
    );

    std::thread::sleep(Duration::from_millis(100));
    let db_bytes_before = sqlite_footprint_bytes(&db_path);

    send_watch(&mut ws_v1, "node-a", "dev-1", (800, 600), 4, 55);
    let d1 = recv_demand(&mut ws_a, 1);
    assert_eq!((d1.max_width, d1.max_height, d1.max_fps, d1.quality), (800, 600, 4, 55));

    send_watch(&mut ws_v2, "node-a", "dev-1", (1_280, 720), 12, 85);
    let d2 = recv_demand(&mut ws_a, 2);
    assert_eq!(
        (d2.max_width, d2.max_height, d2.max_fps, d2.quality),
        (1_280, 720, 12, 85)
    );

    for rev in 1..=60u64 {
        send_payload(
            &mut ws_a,
            EnvelopePayload::DeviceFrame(jpeg_frame("node-a", "dev-1", rev, 16_384)),
        );
        let f = recv_frame(&mut ws_v1);
        assert_eq!(f.frame_rev, rev);
        send_ack(&mut ws_v1, &f.node_id, &f.panel_id, f.frame_rev);
    }
    std::thread::sleep(Duration::from_millis(120));
    assert_eq!(sqlite_footprint_bytes(&db_path), db_bytes_before);
    assert_eq!(hub.device_frame_cache_bytes(), 16_384);

    // Non-owning node sending a DeviceFrame for node-a is rejected fatally.
    let (mut ws_b, _) = connect_client(hub.local_addr(), &tok_b, mk_hello("dev-b", "node-b", DeviceRole::Full));
    send_payload(
        &mut ws_b,
        EnvelopePayload::DeviceFrame(jpeg_frame("node-a", "dev-1", 99, 128)),
    );
    assert!(
        recv_until(
            &mut ws_b,
            Duration::from_secs(2),
            |p| matches!(p, EnvelopePayload::Error(e) if e.fatal)
        )
        .is_some()
    );

    // Unwatching v1 and disconnecting v2 emits active_watchers = 0.
    send_payload(
        &mut ws_v1,
        EnvelopePayload::DeviceWatch(DeviceWatch { targets: Vec::new() }),
    );
    let _ = ws_v2.close(None);
    drop(ws_v2);
    assert_eq!(recv_demand(&mut ws_a, 0).panel_id, "dev-1");
}

#[test]
fn fault_proxy_1_in_flight_coalescing_and_blackout_recovery() {
    let (_tmp, _, hub) = start_test_hub();
    let proxy = FaultProxy::start(hub.local_addr());
    let tok_a = issue_tok(&hub, "dev-a", "Node A", DeviceRole::Full, "node-a");
    let tok_view = issue_tok(&hub, "dev-view", "Viewer", DeviceRole::ViewAndApprove, "");

    let (mut ws_a, _) = connect_client(hub.local_addr(), &tok_a, mk_hello("dev-a", "node-a", DeviceRole::Full));
    send_payload(
        &mut ws_a,
        EnvelopePayload::NodePublish(device_publish("node-a", vec![device_panel("node-a", "dev-1")])),
    );

    let (mut ws_view, _) = connect_client(
        proxy.addr,
        &tok_view,
        mk_hello("dev-view", "", DeviceRole::ViewAndApprove),
    );
    send_watch(&mut ws_view, "node-a", "dev-1", (1_280, 720), 10, 75);
    let _ = recv_demand(&mut ws_a, 1);

    // 1-in-flight ACK pacing coalesces intermediate frames 2..=14 and delivers rev 15.
    send_payload(
        &mut ws_a,
        EnvelopePayload::DeviceFrame(jpeg_frame("node-a", "dev-1", 1, 2_048)),
    );
    assert_eq!(recv_frame(&mut ws_view).frame_rev, 1);
    for rev in 2..=15u64 {
        send_payload(
            &mut ws_a,
            EnvelopePayload::DeviceFrame(jpeg_frame("node-a", "dev-1", rev, 2_048)),
        );
    }
    // Wait until the hub has processed frame 15 from ws_a before releasing ws_view's ACK.
    ping_pong_barrier(&mut ws_a, 1);
    assert!(no_frame_within(&mut ws_view, Duration::from_millis(180)));

    send_ack(&mut ws_view, "node-a", "dev-1", 1);
    assert_eq!(recv_frame(&mut ws_view).frame_rev, 15);

    // Blackout + sever: frames 16..=30 arrive at hub; reconnect receives only rev 30.
    proxy.set_blackout(true);
    proxy.sever_active();
    for rev in 16..=30u64 {
        send_payload(
            &mut ws_a,
            EnvelopePayload::DeviceFrame(jpeg_frame("node-a", "dev-1", rev, 2_048)),
        );
    }
    ping_pong_barrier(&mut ws_a, 2);
    proxy.set_blackout(false);

    let (mut ws_reconn, _) = connect_client(
        proxy.addr,
        &tok_view,
        mk_hello("dev-view", "", DeviceRole::ViewAndApprove),
    );
    send_watch(&mut ws_reconn, "node-a", "dev-1", (1_280, 720), 10, 75);
    assert_eq!(recv_frame(&mut ws_reconn).frame_rev, 30);
    assert!(no_frame_within(&mut ws_reconn, Duration::from_millis(150)));
}

#[test]
fn device_action_role_enforcement_ttl_and_expiry() {
    let (_tmp, _, hub) = start_test_hub();
    let tok_a = issue_tok(&hub, "dev-a", "Node A", DeviceRole::Full, "node-a");
    let tok_view = issue_tok(&hub, "dev-view", "Viewer", DeviceRole::ViewAndApprove, "");
    let tok_full = issue_tok(&hub, "dev-full", "Operator", DeviceRole::Full, "");

    let (mut ws_a, _) = connect_client(hub.local_addr(), &tok_a, mk_hello("dev-a", "node-a", DeviceRole::Full));
    send_payload(
        &mut ws_a,
        EnvelopePayload::NodePublish(device_publish("node-a", vec![device_panel("node-a", "dev-1")])),
    );

    let mk_act = |dev: &str, seq: u64, created_at_ms: u64, ttl: u32, act: DeviceActionKind| {
        EnvelopePayload::ClientInput(ClientInput {
            device_id: dev.into(),
            input_seq: seq,
            target_node_id: "node-a".into(),
            target_panel_id: "dev-1".into(),
            created_at_ms,
            ttl_ms: ttl,
            payload: Some(ClientInputPayload::DeviceAction(DeviceAction { action: Some(act) })),
            ..ClientInput::default()
        })
    };

    // ViewAndApprove peer is denied immediately with InputOutcome::RoleDenied.
    let (mut ws_view, _) = connect_client(
        hub.local_addr(),
        &tok_view,
        mk_hello("dev-view", "", DeviceRole::ViewAndApprove),
    );
    let click = DeviceActionKind::Pointer(DevicePointerAction {
        x: 0.5,
        y: 0.5,
        button_mask: 1,
    });
    send_payload(&mut ws_view, mk_act("dev-view", 1, unix_now_ms(), 2_000, click));
    assert!(recv_until(&mut ws_view, Duration::from_secs(2), |p| {
        matches!(p, EnvelopePayload::InputStatus(s) if s.input_seq == 1 && s.outcome == InputOutcome::RoleDenied as i32)
    }).is_some());

    // Full peer action is delivered with TTL clamped to MAX_DEVICE_ACTION_TTL_MS (5000 ms).
    let (mut ws_full, _) = connect_client(hub.local_addr(), &tok_full, mk_hello("dev-full", "", DeviceRole::Full));
    let key = DeviceActionKind::Key(DeviceKeyAction {
        keysym: 0xff0d,
        down: true,
    });
    send_payload(&mut ws_full, mk_act("dev-full", 1, unix_now_ms(), 60_000, key.clone()));
    let Some(EnvelopePayload::ClientInput(delivered_inp)) = recv_until(
        &mut ws_a,
        Duration::from_secs(2),
        |p| matches!(p, EnvelopePayload::ClientInput(i) if i.device_id == "dev-full" && i.input_seq == 1),
    ) else {
        panic!("expected DeviceAction delivered to node-a");
    };
    assert_eq!(delivered_inp.ttl_ms, MAX_DEVICE_ACTION_TTL_MS);

    // Already-expired DeviceAction receives InputOutcome::Expired without reaching node-a.
    let stale_created = unix_now_ms().saturating_sub(u64::from(MAX_DEVICE_ACTION_TTL_MS) + 1_000);
    send_payload(&mut ws_full, mk_act("dev-full", 2, stale_created, 5_000, key));
    assert!(recv_until(&mut ws_full, Duration::from_secs(2), |p| {
        matches!(p, EnvelopePayload::InputStatus(s) if s.input_seq == 2 && s.outcome == InputOutcome::Expired as i32)
    }).is_some());
}

#[test]
fn takeover_reconnect_resets_device_frame_revisions() {
    let (_tmp, _, hub) = start_test_hub();
    let tok_a = issue_tok(&hub, "dev-a", "Node A", DeviceRole::Full, "node-a");
    let tok_v = issue_tok(&hub, "dev-v", "Viewer", DeviceRole::Full, "");

    let (mut ws_old, _) = connect_client(hub.local_addr(), &tok_a, mk_hello("dev-a", "node-a", DeviceRole::Full));
    send_payload(
        &mut ws_old,
        EnvelopePayload::NodePublish(device_publish("node-a", vec![device_panel("node-a", "dev-1")])),
    );

    let (mut ws_v, _) = connect_client(hub.local_addr(), &tok_v, mk_hello("dev-v", "", DeviceRole::Full));
    send_watch(&mut ws_v, "node-a", "dev-1", (1_280, 720), 8, 70);
    let _ = recv_demand(&mut ws_old, 1);

    send_payload(
        &mut ws_old,
        EnvelopePayload::DeviceFrame(jpeg_frame("node-a", "dev-1", 500, 1_024)),
    );
    assert_eq!(recv_frame(&mut ws_v).frame_rev, 500);
    send_ack(&mut ws_v, "node-a", "dev-1", 500);

    // Reconnect node-a while ws_old is still open (takeover path).
    let (mut ws_new, _) = connect_client(hub.local_addr(), &tok_a, mk_hello("dev-a", "node-a", DeviceRole::Full));
    let _ = recv_demand(&mut ws_new, 1);

    // Restarted node begins numbering frames from rev 1 again.
    send_payload(
        &mut ws_new,
        EnvelopePayload::DeviceFrame(jpeg_frame("node-a", "dev-1", 1, 1_024)),
    );
    assert_eq!(recv_frame(&mut ws_v).frame_rev, 1);
    drop(ws_old);
}

#[test]
fn terminal_traffic_has_priority_over_device_frame_bursts() {
    let (_tmp, _, hub) = start_test_hub();
    let tok_a = issue_tok(&hub, "dev-a", "Node A", DeviceRole::Full, "node-a");
    let tok_v = issue_tok(&hub, "dev-v", "Viewer", DeviceRole::Full, "");

    let (mut ws_a, _) = connect_client(hub.local_addr(), &tok_a, mk_hello("dev-a", "node-a", DeviceRole::Full));
    let term_panel = PanelSummary {
        node_id: "node-a".into(),
        panel_id: "term-1".into(),
        workspace_id: "ws-1".into(),
        name: "Shell".into(),
        kind: PanelKind::Shell as i32,
        rows: 24,
        cols: 80,
        ..Default::default()
    };
    send_payload(
        &mut ws_a,
        EnvelopePayload::NodePublish(device_publish(
            "node-a",
            vec![term_panel, device_panel("node-a", "dev-1")],
        )),
    );

    let (mut ws_v, _) = connect_client(hub.local_addr(), &tok_v, mk_hello("dev-v", "", DeviceRole::Full));
    send_payload(
        &mut ws_v,
        EnvelopePayload::SetSubscription(SetSubscription {
            visible_panels: vec![PanelRef {
                node_id: "node-a".into(),
                panel_id: "term-1".into(),
            }],
            cursors: Vec::new(),
        }),
    );
    send_watch(&mut ws_v, "node-a", "dev-1", (1_280, 720), 15, 75);
    let _ = recv_demand(&mut ws_a, 1);

    // Prime 1-in-flight on dev-1 and hold ACK while flooding frames + sending terminal traffic.
    send_payload(
        &mut ws_a,
        EnvelopePayload::DeviceFrame(jpeg_frame("node-a", "dev-1", 1, 4_096)),
    );
    assert_eq!(recv_frame(&mut ws_v).frame_rev, 1);

    for rev in 2..=20u64 {
        send_payload(
            &mut ws_a,
            EnvelopePayload::DeviceFrame(jpeg_frame("node-a", "dev-1", rev, 4_096)),
        );
    }
    send_payload(
        &mut ws_a,
        EnvelopePayload::LineLogBatch(LineLogBatch {
            node_id: "node-a".into(),
            panel_id: "term-1".into(),
            epoch: 1,
            base_line_no: 0,
            start_line_no: 0,
            lines: vec!["priority-line".into()],
        }),
    );
    send_payload(
        &mut ws_a,
        EnvelopePayload::ScreenSnapshot(ScreenSnapshot {
            node_id: "node-a".into(),
            panel_id: "term-1".into(),
            epoch: 1,
            screen_rev: 1,
            base_line_no: 0,
            tail_line_no: 1,
            rows: 24,
            cols: 80,
            cursor_row: 0,
            cursor_col: 13,
            cursor_visible: true,
            lines: vec!["priority-line".into()],
            input_modes: 0,
        }),
    );

    // Terminal snapshot and line batch arrive while dev-1 is flooded and waiting on ACK.
    recv_terminal_priority_pair(&mut ws_v, "term-1", 1, "priority-line", Duration::from_secs(10));

    // Releasing ACK delivers the single coalesced latest device frame (rev 20).
    send_ack(&mut ws_v, "node-a", "dev-1", 1);
    assert_eq!(recv_frame(&mut ws_v).frame_rev, 20);
}

fn recv_terminal_priority_pair(ws: &mut ClientWs, panel_id: &str, screen_rev: u64, line: &str, timeout: Duration) {
    // Either order is valid because ScreenSnapshot uses coalesced_screens while LineLogBatch
    // waits for the store flush, so collect both without letting a second DeviceFrame sneak in.
    let (mut saw_screen, mut saw_log) = (false, false);
    let deadline = Instant::now() + timeout;
    while !(saw_screen && saw_log) {
        let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        let Some(payload) = recv_until(ws, rem, |p| {
            matches!(
                p,
                EnvelopePayload::ScreenSnapshot(_) | EnvelopePayload::LineLogBatch(_) | EnvelopePayload::DeviceFrame(_)
            )
        }) else {
            break;
        };
        match payload {
            EnvelopePayload::ScreenSnapshot(s) if s.panel_id == panel_id && s.screen_rev == screen_rev => {
                saw_screen = true;
            }
            EnvelopePayload::LineLogBatch(b) if b.panel_id == panel_id && b.lines == [line] => {
                saw_log = true;
            }
            EnvelopePayload::DeviceFrame(f) => {
                panic!(
                    "unexpected device frame rev {} while waiting for terminal priority traffic",
                    f.frame_rev
                );
            }
            _ => {}
        }
    }
    assert!(saw_screen, "expected ScreenSnapshot while dev-1 is flooded");
    assert!(saw_log, "expected LineLogBatch while dev-1 is flooded");
}

fn mk_video_hello(device_id: &str, node_id: &str, role: DeviceRole) -> Hello {
    let mut h = mk_hello(device_id, node_id, role);
    h.capabilities.push(CAPABILITY_DEVICE_VIDEO_V1.into());
    h
}

fn h264_frame(node_id: &str, panel_id: &str, rev: u64, stream_id: u64, key_frame: bool, size: usize) -> DeviceFrame {
    let mut data = vec![0x00, 0x00, 0x00, 0x01, if key_frame { 0x65 } else { 0x41 }];
    data.resize(size.max(16), u8::try_from(rev % 251).unwrap_or(1));
    DeviceFrame {
        node_id: node_id.into(),
        panel_id: panel_id.into(),
        frame_rev: rev,
        framebuffer_width: 1_920,
        framebuffer_height: 1_080,
        encoded_width: 1_280,
        encoded_height: 720,
        format: DeviceFrameFormat::H264 as i32,
        data,
        captured_at_ms: unix_now_ms(),
        key_frame,
        stream_id,
    }
}

fn send_h264_watch(ws: &mut ClientWs, node_id: &str, panel_id: &str, key_frame_epoch: u64) {
    send_payload(
        ws,
        EnvelopePayload::DeviceWatch(DeviceWatch {
            targets: vec![DeviceWatchTarget {
                node_id: node_id.into(),
                panel_id: panel_id.into(),
                max_width: 1_280,
                max_height: 720,
                max_fps: 15,
                quality: 75,
                preferred_format: DeviceFrameFormat::H264 as i32,
                key_frame_epoch,
            }],
        }),
    );
}

#[test]
fn h264_relay_join_window_and_key_frame_rewind() {
    let (_tmp, _, hub) = start_test_hub();
    let tok_a = issue_tok(&hub, "dev-a", "Node A", DeviceRole::Full, "node-a");
    let tok_v1 = issue_tok(&hub, "dev-v1", "Viewer 1", DeviceRole::Full, "");
    let tok_v2 = issue_tok(&hub, "dev-v2", "Viewer 2", DeviceRole::Full, "");

    let (mut ws_a, caps) = connect_client(
        hub.local_addr(),
        &tok_a,
        mk_video_hello("dev-a", "node-a", DeviceRole::Full),
    );
    assert!(caps.iter().any(|c| c == CAPABILITY_DEVICE_VIDEO_V1));
    send_payload(
        &mut ws_a,
        EnvelopePayload::NodePublish(device_publish("node-a", vec![device_panel("node-a", "dev-1")])),
    );

    // 1. H.264 watcher gets H.264 demand and receives key frame + deltas in order within the 8-frame window.
    let (mut ws_v1, _) = connect_client(
        hub.local_addr(),
        &tok_v1,
        mk_video_hello("dev-v1", "", DeviceRole::Full),
    );
    send_h264_watch(&mut ws_v1, "node-a", "dev-1", 0);
    let d_h264 = recv_demand(&mut ws_a, 1);
    assert_eq!(d_h264.format, DeviceFrameFormat::H264 as i32);

    send_payload(
        &mut ws_a,
        EnvelopePayload::DeviceFrame(h264_frame("node-a", "dev-1", 1, 1, true, 512)),
    );
    for rev in 2..=10u64 {
        send_payload(
            &mut ws_a,
            EnvelopePayload::DeviceFrame(h264_frame("node-a", "dev-1", rev, 1, false, 256)),
        );
    }
    // Window of 8 delivers revs 1..=8 in order without skipping, then pauses until ACK.
    let mut got_v1 = Vec::new();
    for _ in 0..8 {
        got_v1.push(recv_frame(&mut ws_v1).frame_rev);
    }
    assert_eq!(got_v1, (1..=8).collect::<Vec<_>>());
    assert!(no_frame_within(&mut ws_v1, Duration::from_millis(120)));

    // Acking rev 8 delivers revs 9 and 10 in order.
    send_ack(&mut ws_v1, "node-a", "dev-1", 8);
    assert_eq!(recv_frame(&mut ws_v1).frame_rev, 9);
    assert_eq!(recv_frame(&mut ws_v1).frame_rev, 10);
    send_ack(&mut ws_v1, "node-a", "dev-1", 10);

    // 2. Late-joining H.264 watcher starts at the cached key frame (rev 1) and gets deltas in order.
    let (mut ws_v2, _) = connect_client(
        hub.local_addr(),
        &tok_v2,
        mk_video_hello("dev-v2", "", DeviceRole::Full),
    );
    send_h264_watch(&mut ws_v2, "node-a", "dev-1", 0);
    let _ = recv_demand(&mut ws_a, 2);
    let first_v2 = recv_frame(&mut ws_v2);
    assert_eq!((first_v2.frame_rev, first_v2.key_frame), (1, true));
    assert_eq!(recv_frame(&mut ws_v2).frame_rev, 2);
    send_ack(&mut ws_v2, "node-a", "dev-1", 2);

    // 3. Subscriber key frame request rewinds only that subscriber when hub holds a group (node not asked).
    send_h264_watch(&mut ws_v1, "node-a", "dev-1", 1);
    let rewound = recv_frame(&mut ws_v1);
    assert_eq!((rewound.frame_rev, rewound.key_frame), (1, true));
    send_ack(&mut ws_v1, "node-a", "dev-1", 1);
    assert!(
        recv_until(&mut ws_a, Duration::from_millis(150), |p| {
            matches!(p, EnvelopePayload::DeviceWatchDemand(d) if d.key_frame_epoch > 0)
        })
        .is_none(),
        "node must not be asked when hub still holds a key frame"
    );
}

#[test]
fn h264_relay_delta_flood_rate_limit_mixed_caps_and_disconnect() {
    let (_tmp, _, hub) = start_test_hub();
    let tok_a = issue_tok(&hub, "dev-a", "Node A", DeviceRole::Full, "node-a");
    let tok_v1 = issue_tok(&hub, "dev-v1", "Viewer 1", DeviceRole::Full, "");
    let tok_jpeg = issue_tok(&hub, "dev-jpeg", "Legacy Viewer", DeviceRole::ViewAndApprove, "");

    let (mut ws_a, _) = connect_client(
        hub.local_addr(),
        &tok_a,
        mk_video_hello("dev-a", "node-a", DeviceRole::Full),
    );
    send_payload(
        &mut ws_a,
        EnvelopePayload::NodePublish(device_publish("node-a", vec![device_panel("node-a", "dev-1")])),
    );

    let (mut ws_v1, _) = connect_client(
        hub.local_addr(),
        &tok_v1,
        mk_video_hello("dev-v1", "", DeviceRole::Full),
    );
    send_h264_watch(&mut ws_v1, "node-a", "dev-1", 0);
    assert_eq!(recv_demand(&mut ws_a, 1).format, DeviceFrameFormat::H264 as i32);

    // Prime group with key frame, then flood > 120 deltas to trigger group drop and rate-limited key frame request.
    send_payload(
        &mut ws_a,
        EnvelopePayload::DeviceFrame(h264_frame("node-a", "dev-1", 1, 1, true, 512)),
    );
    for rev in 2..=135u64 {
        send_payload(
            &mut ws_a,
            EnvelopePayload::DeviceFrame(h264_frame("node-a", "dev-1", rev, 1, false, 64)),
        );
    }
    let Some(EnvelopePayload::DeviceWatchDemand(kf_req1)) = recv_until(
        &mut ws_a,
        Duration::from_secs(2),
        |p| matches!(p, EnvelopePayload::DeviceWatchDemand(d) if d.key_frame_epoch == 1),
    ) else {
        panic!("expected hub to request key frame epoch 1 after delta flood");
    };
    assert_eq!(kf_req1.format, DeviceFrameFormat::H264 as i32);
    assert_eq!(hub.device_frame_cache_bytes(), 0);
    // Additional subscriber key frame request within 1s while hub has no group is rate-limited.
    send_h264_watch(&mut ws_v1, "node-a", "dev-1", 1);
    assert!(
        recv_until(&mut ws_a, Duration::from_millis(250), |p| {
            matches!(p, EnvelopePayload::DeviceWatchDemand(d) if d.key_frame_epoch > 1)
        })
        .is_none(),
        "key frame requests must be rate-limited to at most once per second"
    );
    // The held-back request is sent when the interval ends: it is not lost.
    assert!(
        recv_until(&mut ws_a, Duration::from_secs(3), |p| {
            matches!(p, EnvelopePayload::DeviceWatchDemand(d) if d.key_frame_epoch == 2)
        })
        .is_some(),
        "a rate-limited key frame request must reach the node after the interval"
    );

    // Mixed-capability watcher (without device-video-v1) forces JPEG demand and never gets H.264.
    let (mut ws_jpeg, _) = connect_client(
        hub.local_addr(),
        &tok_jpeg,
        mk_hello("dev-jpeg", "", DeviceRole::ViewAndApprove),
    );
    send_watch(&mut ws_jpeg, "node-a", "dev-1", (1_280, 720), 10, 75);
    let Some(EnvelopePayload::DeviceWatchDemand(d_mixed)) = recv_until(
        &mut ws_a,
        Duration::from_secs(2),
        |p| matches!(p, EnvelopePayload::DeviceWatchDemand(d) if d.active_watchers == 2),
    ) else {
        panic!("expected mixed demand with 2 watchers");
    };
    assert_eq!(d_mixed.format, DeviceFrameFormat::Jpeg as i32);
    // Even if node sends an H.264 frame, legacy viewer never receives it.
    send_payload(
        &mut ws_a,
        EnvelopePayload::DeviceFrame(h264_frame("node-a", "dev-1", 200, 2, true, 512)),
    );
    assert!(no_frame_within(&mut ws_jpeg, Duration::from_millis(150)));
    assert!(hub.device_frame_cache_bytes() > 0);

    // Node disconnect clears cached H.264 group and state.
    let _ = ws_a.close(None);
    drop(ws_a);
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline && hub.device_frame_cache_bytes() != 0 {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(hub.device_frame_cache_bytes(), 0);
}

#[test]
fn h264_key_frame_epoch_keeps_rising_after_the_last_watcher_leaves() {
    let (_tmp, _, hub) = start_test_hub();
    let tok_a = issue_tok(&hub, "dev-a", "Node A", DeviceRole::Full, "node-a");
    let tok_v1 = issue_tok(&hub, "dev-v1", "Viewer 1", DeviceRole::Full, "");

    let (mut ws_a, _) = connect_client(
        hub.local_addr(),
        &tok_a,
        mk_video_hello("dev-a", "node-a", DeviceRole::Full),
    );
    send_payload(
        &mut ws_a,
        EnvelopePayload::NodePublish(device_publish("node-a", vec![device_panel("node-a", "dev-1")])),
    );
    let (mut ws_v1, _) = connect_client(
        hub.local_addr(),
        &tok_v1,
        mk_video_hello("dev-v1", "", DeviceRole::Full),
    );
    send_h264_watch(&mut ws_v1, "node-a", "dev-1", 0);
    assert_eq!(recv_demand(&mut ws_a, 1).format, DeviceFrameFormat::H264 as i32);

    // A delta frame with no key frame in the hub makes the hub ask the node.
    send_payload(
        &mut ws_a,
        EnvelopePayload::DeviceFrame(h264_frame("node-a", "dev-1", 1, 1, false, 64)),
    );
    assert!(
        recv_until(&mut ws_a, Duration::from_secs(2), |p| {
            matches!(p, EnvelopePayload::DeviceWatchDemand(d) if d.key_frame_epoch == 1)
        })
        .is_some(),
        "expected the first key frame request"
    );

    // The last watcher leaves and comes back on the same node connection.
    send_payload(
        &mut ws_v1,
        EnvelopePayload::DeviceWatch(DeviceWatch { targets: Vec::new() }),
    );
    let _ = recv_demand(&mut ws_a, 0);
    send_h264_watch(&mut ws_v1, "node-a", "dev-1", 0);
    let back = recv_demand(&mut ws_a, 1);
    assert_eq!(back.format, DeviceFrameFormat::H264 as i32);
    assert!(back.key_frame_epoch >= 1, "the epoch must not start again");

    send_payload(
        &mut ws_a,
        EnvelopePayload::DeviceFrame(h264_frame("node-a", "dev-1", 2, 1, false, 64)),
    );
    assert!(
        recv_until(&mut ws_a, Duration::from_secs(2), |p| {
            matches!(p, EnvelopePayload::DeviceWatchDemand(d) if d.key_frame_epoch == 2)
        })
        .is_some(),
        "the next request must carry a larger epoch than each earlier one"
    );
}

#[test]
fn h264_device_frames_and_acks_wake_watchers_promptly_across_multiple_windows() {
    let (_tmp, _, hub) = start_test_hub();
    let tok_a = issue_tok(&hub, "dev-a", "Node A", DeviceRole::Full, "node-a");
    let tok_v1 = issue_tok(&hub, "dev-v1", "Viewer 1", DeviceRole::Full, "");

    let (mut ws_a, _) = connect_client(
        hub.local_addr(),
        &tok_a,
        mk_video_hello("dev-a", "node-a", DeviceRole::Full),
    );
    send_payload(
        &mut ws_a,
        EnvelopePayload::NodePublish(device_publish("node-a", vec![device_panel("node-a", "dev-1")])),
    );
    let (mut ws_v1, _) = connect_client(
        hub.local_addr(),
        &tok_v1,
        mk_video_hello("dev-v1", "", DeviceRole::Full),
    );
    send_h264_watch(&mut ws_v1, "node-a", "dev-1", 0);
    assert_eq!(recv_demand(&mut ws_a, 1).format, DeviceFrameFormat::H264 as i32);

    // Let the viewer's hub session settle into mio::Poll before streaming frames.
    std::thread::sleep(Duration::from_millis(30));

    // Stream 20 H.264 frames one by one, ACKing each frame before pushing the next.
    // Without watcher wakeup on ingest, 20 frames would stall up to 20 * 15 ms = 300 ms.
    let started = Instant::now();
    for rev in 1..=20u64 {
        send_payload(
            &mut ws_a,
            EnvelopePayload::DeviceFrame(h264_frame("node-a", "dev-1", rev, 1, rev == 1, 256)),
        );
        let got = recv_frame(&mut ws_v1);
        assert_eq!(got.frame_rev, rev);
        send_ack(&mut ws_v1, "node-a", "dev-1", rev);
    }
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(200),
        "20 sequential H.264 frames + ACKs took {elapsed:?}; watcher wakeup or ACK drain stalled"
    );

    // Push a burst of 12 frames (exceeding the 8-frame window) and verify the first 8 arrive in
    // one wake burst, then one ACK immediately unblocks the remaining 4 without poll sleep.
    for rev in 21..=32u64 {
        send_payload(
            &mut ws_a,
            EnvelopePayload::DeviceFrame(h264_frame("node-a", "dev-1", rev, 1, false, 256)),
        );
    }
    let burst_start = Instant::now();
    for expected in 21..=28u64 {
        assert_eq!(recv_frame(&mut ws_v1).frame_rev, expected);
    }
    send_ack(&mut ws_v1, "node-a", "dev-1", 28);
    for expected in 29..=32u64 {
        assert_eq!(recv_frame(&mut ws_v1).frame_rev, expected);
    }
    let burst_elapsed = burst_start.elapsed();
    assert!(
        burst_elapsed < Duration::from_millis(120),
        "12-frame burst + window reopen took {burst_elapsed:?}"
    );
}

#[path = "device_forwarding/direct.rs"]
mod direct;
