use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use horizon_hub::{HubConfig, build_bearer_ws_request, start_hub, unix_now_ms};
use horizon_sync_protocol::{
    BROWSER_ACTION_MAX_TTL_MS, BrowserAction, BrowserActionKind, BrowserFrame, BrowserFrameAck, BrowserFrameFormat,
    BrowserPanelMeta, BrowserPointerEvent, BrowserWatch, BrowserWatchTarget, CAPABILITY_BROWSER_FRAMES_V1,
    CAPABILITY_BROWSER_HOST_REF_V1, CAPABILITY_BROWSER_VIDEO_V1, ClientInput, ClientInputPayload, DeviceRole,
    EnvelopePayload, Hello, InputOutcome, NodePublish, PROTOCOL_VERSION, PanelKind, PanelSummary, Ping, Pong,
    SyncEnvelope, WorkspaceSummary, decode_and_sanitize_envelope, encode_envelope,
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
        capabilities: vec![
            CAPABILITY_BROWSER_FRAMES_V1.into(),
            CAPABILITY_BROWSER_HOST_REF_V1.into(),
        ],
        known_store_id: String::new(),
        ..Default::default()
    }
}

fn browser_publish(node_id: &str, panel_id: &str, url: &str) -> NodePublish {
    NodePublish {
        node_id: node_id.into(),
        catalog_rev: 1,
        workspaces: vec![WorkspaceSummary {
            node_id: node_id.into(),
            workspace_id: "ws-1".into(),
            name: "Main".into(),
            ..Default::default()
        }],
        panels: vec![PanelSummary {
            node_id: node_id.into(),
            panel_id: panel_id.into(),
            workspace_id: "ws-1".into(),
            name: "Browser".into(),
            title: "Docs".into(),
            kind: PanelKind::Browser as i32,
            browser_meta: Some(BrowserPanelMeta {
                url: url.into(),
                page_title: "Docs".into(),
                loading: false,
                viewport_width: 1_280,
                viewport_height: 720,
                can_go_back: false,
                can_go_forward: false,
                browser_host_ref: None,
                engine: 0,
                available_engines: Vec::new(),
                viewport_control: 0,
                handoff: None,
            }),
            ..Default::default()
        }],
        machines: Vec::new(),
        agent_models: Vec::new(),
        pending_restart: None,
        health: None,
        desktops: Vec::new(),
        ..Default::default()
    }
}

fn jpeg_frame(node_id: &str, panel_id: &str, rev: u64, size: usize) -> BrowserFrame {
    let mut data = vec![0xFF, 0xD8, 0xFF, 0xE0];
    data.resize(size.max(64), u8::try_from(rev % 251).unwrap_or(1));
    BrowserFrame {
        node_id: node_id.into(),
        panel_id: panel_id.into(),
        frame_rev: rev,
        viewport_width: 1_280,
        viewport_height: 720,
        format: BrowserFrameFormat::Jpeg as i32,
        data,
        captured_at_ms: unix_now_ms(),
        dirty_rect: None,
        key_frame: false,
        stream_id: 0,
        scroll_overlay: None,
        field_focus: 0,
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
        EnvelopePayload::BrowserWatch(BrowserWatch {
            targets: vec![BrowserWatchTarget {
                node_id: node_id.into(),
                panel_id: panel_id.into(),
                max_width: dims.0,
                max_height: dims.1,
                max_fps: fps,
                quality,
                preferred_format: BrowserFrameFormat::Jpeg as i32,
                key_frame_epoch: 0,
            }],
        }),
    );
}

fn send_ack(ws: &mut ClientWs, node_id: &str, panel_id: &str, rev: u64) {
    send_payload(
        ws,
        EnvelopePayload::BrowserFrameAck(BrowserFrameAck {
            node_id: node_id.into(),
            panel_id: panel_id.into(),
            frame_rev: rev,
        }),
    );
}

fn issue_tok(hub: &horizon_hub::HubHandle, id: &str, name: &str, role: DeviceRole, node: &str) -> String {
    hub.with_store(|s| {
        s.issue_device(id, name, role, node, unix_now_ms())
            .expect("issue")
            .bearer_token
            .to_string()
    })
}

fn recv_demand(ws: &mut ClientWs, expected: u32) -> horizon_sync_protocol::BrowserWatchDemand {
    let Some(EnvelopePayload::BrowserWatchDemand(d)) = recv_until(
        ws,
        Duration::from_secs(10),
        |p| matches!(p, EnvelopePayload::BrowserWatchDemand(d) if d.active_watchers == expected),
    ) else {
        panic!("expected demand={expected}");
    };
    d
}

fn recv_frame(ws: &mut ClientWs) -> BrowserFrame {
    let Some(EnvelopePayload::BrowserFrame(f)) = recv_until(ws, Duration::from_secs(10), |p| {
        matches!(p, EnvelopePayload::BrowserFrame(_))
    }) else {
        panic!("expected BrowserFrame");
    };
    f
}

fn no_frame_within(ws: &mut ClientWs, dur: Duration) -> bool {
    recv_until(ws, dur, |p| matches!(p, EnvelopePayload::BrowserFrame(_))).is_none()
}

#[test]
fn browser_demand_aggregation_zero_sqlite_growth_and_owner_isolation() {
    let tmp = TempDir::new().expect("tmp");
    let db_path = tmp.path().join("hub.sqlite");
    let mut cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), db_path.clone());
    cfg.flush_interval = Duration::from_millis(40);
    let hub = start_hub(&cfg).expect("hub");
    let tok_a = issue_tok(&hub, "dev-a", "Node A", DeviceRole::Full, "node-a");
    let tok_b = issue_tok(&hub, "dev-b", "Node B", DeviceRole::Full, "node-b");
    let tok_v1 = issue_tok(&hub, "dev-v1", "Viewer 1", DeviceRole::Full, "");
    let tok_v2 = issue_tok(&hub, "dev-v2", "Viewer 2", DeviceRole::ViewAndApprove, "");

    let (mut ws_a, caps) = connect_client(hub.local_addr(), &tok_a, mk_hello("dev-a", "node-a", DeviceRole::Full));
    assert!(caps.iter().any(|c| c == CAPABILITY_BROWSER_FRAMES_V1));
    assert!(caps.iter().any(|c| c == CAPABILITY_BROWSER_HOST_REF_V1));
    send_payload(
        &mut ws_a,
        EnvelopePayload::NodePublish(browser_publish("node-a", "br-1", "https://example.com")),
    );

    let (mut ws_v1, _) = connect_client(hub.local_addr(), &tok_v1, mk_hello("dev-v1", "", DeviceRole::Full));
    let (mut ws_v2, _) = connect_client(
        hub.local_addr(),
        &tok_v2,
        mk_hello("dev-v2", "", DeviceRole::ViewAndApprove),
    );
    assert!(
        recv_until(&mut ws_v1, Duration::from_secs(2), |p| {
            matches!(p, EnvelopePayload::BoardSummary(b) if b.panels.iter().any(|pn| pn.panel_id == "br-1" && pn.browser_meta.is_some()))
        })
        .is_some()
    );

    std::thread::sleep(Duration::from_millis(100));
    let db_bytes_before = sqlite_footprint_bytes(&db_path);

    send_watch(&mut ws_v1, "node-a", "br-1", (800, 600), 4, 55);
    let d1 = recv_demand(&mut ws_a, 1);
    assert_eq!((d1.max_width, d1.max_height, d1.max_fps, d1.quality), (800, 600, 4, 55));

    send_watch(&mut ws_v2, "node-a", "br-1", (1_280, 720), 8, 75);
    let d2 = recv_demand(&mut ws_a, 2);
    assert_eq!(
        (d2.max_width, d2.max_height, d2.max_fps, d2.quality),
        (1_280, 720, 8, 75)
    );

    for rev in 1..=60u64 {
        send_payload(
            &mut ws_a,
            EnvelopePayload::BrowserFrame(jpeg_frame("node-a", "br-1", rev, 16_384)),
        );
        let f = recv_frame(&mut ws_v1);
        assert_eq!(f.frame_rev, rev);
        send_ack(&mut ws_v1, &f.node_id, &f.panel_id, f.frame_rev);
    }
    std::thread::sleep(Duration::from_millis(120));
    assert_eq!(sqlite_footprint_bytes(&db_path), db_bytes_before);
    assert_eq!(hub.browser_frame_cache_bytes(), 16_384);

    let (mut ws_b, _) = connect_client(hub.local_addr(), &tok_b, mk_hello("dev-b", "node-b", DeviceRole::Full));
    send_payload(
        &mut ws_b,
        EnvelopePayload::BrowserFrame(jpeg_frame("node-a", "br-1", 99, 128)),
    );
    assert!(
        recv_until(
            &mut ws_b,
            Duration::from_secs(2),
            |p| matches!(p, EnvelopePayload::Error(e) if e.fatal)
        )
        .is_some()
    );

    send_payload(
        &mut ws_v1,
        EnvelopePayload::BrowserWatch(BrowserWatch { targets: Vec::new() }),
    );
    let _ = ws_v2.close(None);
    drop(ws_v2);
    assert_eq!(recv_demand(&mut ws_a, 0).panel_id, "br-1");
}

#[test]
fn fault_proxy_1_in_flight_coalescing_blackout_recovery_and_role_enforcement() {
    let tmp = TempDir::new().expect("tmp");
    let mut cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    cfg.flush_interval = Duration::from_millis(40);
    let hub = start_hub(&cfg).expect("hub");
    let proxy = FaultProxy::start(hub.local_addr());
    let tok_a = issue_tok(&hub, "dev-a", "Node A", DeviceRole::Full, "node-a");
    let tok_view = issue_tok(&hub, "dev-view", "Viewer", DeviceRole::ViewAndApprove, "");
    let tok_full = issue_tok(&hub, "dev-full", "Operator", DeviceRole::Full, "");

    let (mut ws_a, _) = connect_client(hub.local_addr(), &tok_a, mk_hello("dev-a", "node-a", DeviceRole::Full));
    send_payload(
        &mut ws_a,
        EnvelopePayload::NodePublish(browser_publish("node-a", "br-1", "https://example.com")),
    );

    let (mut ws_view, _) = connect_client(
        proxy.addr,
        &tok_view,
        mk_hello("dev-view", "", DeviceRole::ViewAndApprove),
    );
    send_watch(&mut ws_view, "node-a", "br-1", (1_280, 720), 10, 75);
    let _ = recv_demand(&mut ws_a, 1);

    let mk_act = |dev: &str, seq: u64, ttl: u32, act: BrowserActionKind| {
        EnvelopePayload::ClientInput(ClientInput {
            device_id: dev.into(),
            input_seq: seq,
            target_node_id: "node-a".into(),
            target_panel_id: "br-1".into(),
            created_at_ms: unix_now_ms(),
            ttl_ms: ttl,
            payload: Some(ClientInputPayload::BrowserAction(BrowserAction { action: Some(act) })),
            ..ClientInput::default()
        })
    };
    let click = BrowserActionKind::Pointer(BrowserPointerEvent {
        norm_x: 0.5,
        norm_y: 0.5,
        button: 0,
        phase: 4,
        modifiers: 0,
    });
    send_payload(&mut ws_view, mk_act("dev-view", 1, 2_000, click));
    assert!(recv_until(&mut ws_view, Duration::from_secs(2), |p| {
        matches!(p, EnvelopePayload::InputStatus(s) if s.input_seq == 1 && s.outcome == InputOutcome::RoleDenied as i32)
    }).is_some());

    let (mut ws_full, _) = connect_client(hub.local_addr(), &tok_full, mk_hello("dev-full", "", DeviceRole::Full));
    send_payload(
        &mut ws_full,
        mk_act("dev-full", 1, 60_000, BrowserActionKind::Reload(true)),
    );
    let Some(EnvelopePayload::ClientInput(delivered_inp)) = recv_until(
        &mut ws_a,
        Duration::from_secs(2),
        |p| matches!(p, EnvelopePayload::ClientInput(i) if i.device_id == "dev-full" && i.input_seq == 1),
    ) else {
        panic!("expected BrowserAction delivered to node-a");
    };
    assert_eq!(delivered_inp.ttl_ms, BROWSER_ACTION_MAX_TTL_MS);

    send_payload(
        &mut ws_a,
        EnvelopePayload::BrowserFrame(jpeg_frame("node-a", "br-1", 1, 2_048)),
    );
    assert_eq!(recv_frame(&mut ws_view).frame_rev, 1);
    for rev in 2..=15u64 {
        send_payload(
            &mut ws_a,
            EnvelopePayload::BrowserFrame(jpeg_frame("node-a", "br-1", rev, 2_048)),
        );
    }
    // Wait until the hub has processed frame 15 from ws_a before releasing ws_view's ACK,
    // so ACK pacing coalesces all of 2..=15 deterministically regardless of scheduling.
    ping_pong_barrier(&mut ws_a, 1);
    assert!(no_frame_within(&mut ws_view, Duration::from_millis(180)));

    send_ack(&mut ws_view, "node-a", "br-1", 1);
    assert_eq!(recv_frame(&mut ws_view).frame_rev, 15);

    proxy.set_blackout(true);
    proxy.sever_active();
    for rev in 16..=30u64 {
        send_payload(
            &mut ws_a,
            EnvelopePayload::BrowserFrame(jpeg_frame("node-a", "br-1", rev, 2_048)),
        );
    }
    ping_pong_barrier(&mut ws_a, 2);
    proxy.set_blackout(false);

    let (mut ws_reconn, _) = connect_client(
        proxy.addr,
        &tok_view,
        mk_hello("dev-view", "", DeviceRole::ViewAndApprove),
    );
    send_watch(&mut ws_reconn, "node-a", "br-1", (1_280, 720), 10, 75);
    assert_eq!(recv_frame(&mut ws_reconn).frame_rev, 30);
    assert!(no_frame_within(&mut ws_reconn, Duration::from_millis(150)));
}

#[test]
fn takeover_reconnect_resets_browser_frame_revisions() {
    let tmp = TempDir::new().expect("tmp");
    let mut cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    cfg.flush_interval = Duration::from_millis(40);
    let hub = start_hub(&cfg).expect("hub");
    let tok_a = issue_tok(&hub, "dev-a", "Node A", DeviceRole::Full, "node-a");
    let tok_v = issue_tok(&hub, "dev-v", "Viewer", DeviceRole::Full, "");

    let (mut ws_old, _) = connect_client(hub.local_addr(), &tok_a, mk_hello("dev-a", "node-a", DeviceRole::Full));
    send_payload(
        &mut ws_old,
        EnvelopePayload::NodePublish(browser_publish("node-a", "br-1", "https://example.com")),
    );

    let (mut ws_v, _) = connect_client(hub.local_addr(), &tok_v, mk_hello("dev-v", "", DeviceRole::Full));
    send_watch(&mut ws_v, "node-a", "br-1", (1_280, 720), 8, 70);
    let _ = recv_demand(&mut ws_old, 1);

    send_payload(
        &mut ws_old,
        EnvelopePayload::BrowserFrame(jpeg_frame("node-a", "br-1", 500, 1_024)),
    );
    assert_eq!(recv_frame(&mut ws_v).frame_rev, 500);
    send_ack(&mut ws_v, "node-a", "br-1", 500);

    // Reconnect node-a while ws_old is still open (takeover path).
    let (mut ws_new, _) = connect_client(hub.local_addr(), &tok_a, mk_hello("dev-a", "node-a", DeviceRole::Full));
    let _ = recv_demand(&mut ws_new, 1);

    // Restarted node begins numbering frames from rev 1 again.
    send_payload(
        &mut ws_new,
        EnvelopePayload::BrowserFrame(jpeg_frame("node-a", "br-1", 1, 1_024)),
    );
    assert_eq!(recv_frame(&mut ws_v).frame_rev, 1);
    drop(ws_old);
}

fn mk_video_hello(device_id: &str, node_id: &str, role: DeviceRole) -> Hello {
    let mut h = mk_hello(device_id, node_id, role);
    h.capabilities.push(CAPABILITY_BROWSER_VIDEO_V1.into());
    h
}

fn h264_frame(node_id: &str, panel_id: &str, rev: u64, stream_id: u64, key_frame: bool, size: usize) -> BrowserFrame {
    let mut data = vec![0x00, 0x00, 0x00, 0x01, if key_frame { 0x65 } else { 0x41 }];
    data.resize(size.max(16), u8::try_from(rev % 251).unwrap_or(1));
    BrowserFrame {
        node_id: node_id.into(),
        panel_id: panel_id.into(),
        frame_rev: rev,
        viewport_width: 1_280,
        viewport_height: 720,
        format: BrowserFrameFormat::H264 as i32,
        data,
        captured_at_ms: unix_now_ms(),
        dirty_rect: None,
        key_frame,
        stream_id,
        scroll_overlay: None,
        field_focus: 0,
    }
}

fn send_h264_watch(ws: &mut ClientWs, node_id: &str, panel_id: &str, key_frame_epoch: u64) {
    send_payload(
        ws,
        EnvelopePayload::BrowserWatch(BrowserWatch {
            targets: vec![BrowserWatchTarget {
                node_id: node_id.into(),
                panel_id: panel_id.into(),
                max_width: 1_280,
                max_height: 720,
                max_fps: 20,
                quality: 75,
                preferred_format: BrowserFrameFormat::H264 as i32,
                key_frame_epoch,
            }],
        }),
    );
}

fn start_browser_test_hub() -> (TempDir, horizon_hub::HubHandle) {
    let tmp = TempDir::new().expect("tmp");
    let mut cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    cfg.flush_interval = Duration::from_millis(40);
    let hub = start_hub(&cfg).expect("hub");
    (tmp, hub)
}

#[test]
fn browser_h264_relay_join_window_and_key_frame_rewind() {
    let (_tmp, hub) = start_browser_test_hub();
    let tok_a = issue_tok(&hub, "dev-a", "Node A", DeviceRole::Full, "node-a");
    let tok_v1 = issue_tok(&hub, "dev-v1", "Viewer 1", DeviceRole::Full, "");
    let tok_v2 = issue_tok(&hub, "dev-v2", "Viewer 2", DeviceRole::Full, "");

    let (mut ws_a, caps) = connect_client(
        hub.local_addr(),
        &tok_a,
        mk_video_hello("dev-a", "node-a", DeviceRole::Full),
    );
    assert!(caps.iter().any(|c| c == CAPABILITY_BROWSER_VIDEO_V1));
    send_payload(
        &mut ws_a,
        EnvelopePayload::NodePublish(browser_publish("node-a", "br-1", "https://example.com")),
    );

    // 1. H.264 watcher gets H.264 demand and receives key frame + deltas in order within the 8-frame window.
    let (mut ws_v1, _) = connect_client(
        hub.local_addr(),
        &tok_v1,
        mk_video_hello("dev-v1", "", DeviceRole::Full),
    );
    send_h264_watch(&mut ws_v1, "node-a", "br-1", 0);
    let d_h264 = recv_demand(&mut ws_a, 1);
    assert_eq!(d_h264.format, BrowserFrameFormat::H264 as i32);

    send_payload(
        &mut ws_a,
        EnvelopePayload::BrowserFrame(h264_frame("node-a", "br-1", 1, 1, true, 512)),
    );
    for rev in 2..=10u64 {
        send_payload(
            &mut ws_a,
            EnvelopePayload::BrowserFrame(h264_frame("node-a", "br-1", rev, 1, false, 256)),
        );
    }
    let mut got_v1 = Vec::new();
    for _ in 0..8 {
        got_v1.push(recv_frame(&mut ws_v1).frame_rev);
    }
    assert_eq!(got_v1, (1..=8).collect::<Vec<_>>());
    assert!(no_frame_within(&mut ws_v1, Duration::from_millis(120)));

    // Acking rev 8 delivers revs 9 and 10 in order.
    send_ack(&mut ws_v1, "node-a", "br-1", 8);
    assert_eq!(recv_frame(&mut ws_v1).frame_rev, 9);
    assert_eq!(recv_frame(&mut ws_v1).frame_rev, 10);
    send_ack(&mut ws_v1, "node-a", "br-1", 10);

    // 2. Late-joining H.264 watcher starts at the cached key frame (rev 1) and gets deltas in order.
    let (mut ws_v2, _) = connect_client(
        hub.local_addr(),
        &tok_v2,
        mk_video_hello("dev-v2", "", DeviceRole::Full),
    );
    send_h264_watch(&mut ws_v2, "node-a", "br-1", 0);
    let _ = recv_demand(&mut ws_a, 2);
    let first_v2 = recv_frame(&mut ws_v2);
    assert_eq!((first_v2.frame_rev, first_v2.key_frame), (1, true));
    assert_eq!(recv_frame(&mut ws_v2).frame_rev, 2);
    send_ack(&mut ws_v2, "node-a", "br-1", 2);

    // 3. Subscriber key frame request rewinds only that subscriber when hub holds a group (node not asked).
    send_h264_watch(&mut ws_v1, "node-a", "br-1", 1);
    let rewound = recv_frame(&mut ws_v1);
    assert_eq!((rewound.frame_rev, rewound.key_frame), (1, true));
    send_ack(&mut ws_v1, "node-a", "br-1", 1);
    assert!(
        recv_until(&mut ws_a, Duration::from_millis(150), |p| {
            matches!(p, EnvelopePayload::BrowserWatchDemand(d) if d.key_frame_epoch > 0)
        })
        .is_none(),
        "node must not be asked when hub still holds a key frame"
    );
}

#[test]
fn browser_h264_relay_delta_flood_rate_limit_mixed_caps_prune_and_disconnect() {
    let (_tmp, hub) = start_browser_test_hub();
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
        EnvelopePayload::NodePublish(browser_publish("node-a", "br-1", "https://example.com")),
    );

    let (mut ws_v1, _) = connect_client(
        hub.local_addr(),
        &tok_v1,
        mk_video_hello("dev-v1", "", DeviceRole::Full),
    );
    send_h264_watch(&mut ws_v1, "node-a", "br-1", 0);
    assert_eq!(recv_demand(&mut ws_a, 1).format, BrowserFrameFormat::H264 as i32);

    // Prime group with key frame, then flood > 120 deltas to trigger group drop and rate-limited key frame request.
    send_payload(
        &mut ws_a,
        EnvelopePayload::BrowserFrame(h264_frame("node-a", "br-1", 1, 1, true, 512)),
    );
    for rev in 2..=135u64 {
        send_payload(
            &mut ws_a,
            EnvelopePayload::BrowserFrame(h264_frame("node-a", "br-1", rev, 1, false, 64)),
        );
    }
    let Some(EnvelopePayload::BrowserWatchDemand(kf_req1)) = recv_until(
        &mut ws_a,
        Duration::from_secs(2),
        |p| matches!(p, EnvelopePayload::BrowserWatchDemand(d) if d.key_frame_epoch == 1),
    ) else {
        panic!("expected hub to request key frame epoch 1 after delta flood");
    };
    assert_eq!(kf_req1.format, BrowserFrameFormat::H264 as i32);
    assert_eq!(hub.browser_frame_cache_bytes(), 0);

    // Additional subscriber key frame request within 1s while hub has no group is rate-limited.
    send_h264_watch(&mut ws_v1, "node-a", "br-1", 1);
    assert!(
        recv_until(&mut ws_a, Duration::from_millis(250), |p| {
            matches!(p, EnvelopePayload::BrowserWatchDemand(d) if d.key_frame_epoch > 1)
        })
        .is_none(),
        "key frame requests must be rate-limited to at most once per second"
    );
    // The held-back request is sent when the interval ends: it is not lost.
    assert!(
        recv_until(&mut ws_a, Duration::from_secs(3), |p| {
            matches!(p, EnvelopePayload::BrowserWatchDemand(d) if d.key_frame_epoch == 2)
        })
        .is_some(),
        "a rate-limited key frame request must reach the node after the interval"
    );

    // Mixed-capability watcher (without browser-video-v1) forces JPEG demand and never gets H.264.
    let (mut ws_jpeg, _) = connect_client(
        hub.local_addr(),
        &tok_jpeg,
        mk_hello("dev-jpeg", "", DeviceRole::ViewAndApprove),
    );
    send_watch(&mut ws_jpeg, "node-a", "br-1", (1_280, 720), 10, 75);
    let Some(EnvelopePayload::BrowserWatchDemand(d_mixed)) = recv_until(
        &mut ws_a,
        Duration::from_secs(2),
        |p| matches!(p, EnvelopePayload::BrowserWatchDemand(d) if d.active_watchers == 2),
    ) else {
        panic!("expected mixed demand with 2 watchers");
    };
    assert_eq!(d_mixed.format, BrowserFrameFormat::Jpeg as i32);
    send_payload(
        &mut ws_a,
        EnvelopePayload::BrowserFrame(h264_frame("node-a", "br-1", 200, 2, true, 512)),
    );
    assert!(no_frame_within(&mut ws_jpeg, Duration::from_millis(150)));
    assert!(hub.browser_frame_cache_bytes() > 0);

    // Panel prune and node disconnect clear cached H.264 group.
    assert_prune_and_disconnect_clear_browser_cache(&hub, ws_a, &mut ws_v1);
}

fn wait_for_cache_bytes(hub: &horizon_hub::HubHandle, pred: impl Fn(usize) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline && !pred(hub.browser_frame_cache_bytes()) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(pred(hub.browser_frame_cache_bytes()));
}

fn assert_prune_and_disconnect_clear_browser_cache(
    hub: &horizon_hub::HubHandle,
    mut ws_a: ClientWs,
    ws_v1: &mut ClientWs,
) {
    send_payload(
        &mut ws_a,
        EnvelopePayload::NodePublish(NodePublish {
            node_id: "node-a".into(),
            catalog_rev: 2,
            workspaces: Vec::new(),
            panels: Vec::new(),
            machines: Vec::new(),
            agent_models: Vec::new(),
            pending_restart: None,
            health: None,
            desktops: Vec::new(),
            ..Default::default()
        }),
    );
    wait_for_cache_bytes(hub, |b| b == 0);

    let mut repub = browser_publish("node-a", "br-1", "https://example.com");
    repub.catalog_rev = 3;
    send_payload(&mut ws_a, EnvelopePayload::NodePublish(repub));
    assert!(
        recv_until(ws_v1, Duration::from_secs(2), |p| {
            matches!(p, EnvelopePayload::BoardSummary(b) if b.panels.iter().any(|pn| pn.panel_id == "br-1"))
        })
        .is_some()
    );
    send_payload(
        &mut ws_a,
        EnvelopePayload::BrowserFrame(h264_frame("node-a", "br-1", 201, 3, true, 512)),
    );
    wait_for_cache_bytes(hub, |b| b > 0);

    let _ = ws_a.close(None);
    drop(ws_a);
    wait_for_cache_bytes(hub, |b| b == 0);
}

#[test]
fn browser_h264_key_frame_epoch_keeps_rising_after_the_last_watcher_leaves() {
    let (_tmp, hub) = start_browser_test_hub();
    let tok_a = issue_tok(&hub, "dev-a", "Node A", DeviceRole::Full, "node-a");
    let tok_v1 = issue_tok(&hub, "dev-v1", "Viewer 1", DeviceRole::Full, "");

    let (mut ws_a, _) = connect_client(
        hub.local_addr(),
        &tok_a,
        mk_video_hello("dev-a", "node-a", DeviceRole::Full),
    );
    send_payload(
        &mut ws_a,
        EnvelopePayload::NodePublish(browser_publish("node-a", "br-1", "https://example.com")),
    );
    let (mut ws_v1, _) = connect_client(
        hub.local_addr(),
        &tok_v1,
        mk_video_hello("dev-v1", "", DeviceRole::Full),
    );
    send_h264_watch(&mut ws_v1, "node-a", "br-1", 0);
    assert_eq!(recv_demand(&mut ws_a, 1).format, BrowserFrameFormat::H264 as i32);

    // A delta frame with no key frame in the hub makes the hub ask the node.
    send_payload(
        &mut ws_a,
        EnvelopePayload::BrowserFrame(h264_frame("node-a", "br-1", 1, 1, false, 64)),
    );
    assert!(
        recv_until(&mut ws_a, Duration::from_secs(2), |p| {
            matches!(p, EnvelopePayload::BrowserWatchDemand(d) if d.key_frame_epoch == 1)
        })
        .is_some(),
        "expected the first key frame request"
    );

    // The last watcher leaves and comes back on the same node connection.
    send_payload(
        &mut ws_v1,
        EnvelopePayload::BrowserWatch(BrowserWatch { targets: Vec::new() }),
    );
    let _ = recv_demand(&mut ws_a, 0);
    send_h264_watch(&mut ws_v1, "node-a", "br-1", 0);
    let back = recv_demand(&mut ws_a, 1);
    assert_eq!(back.format, BrowserFrameFormat::H264 as i32);
    assert!(back.key_frame_epoch >= 1, "the epoch must not start again");

    send_payload(
        &mut ws_a,
        EnvelopePayload::BrowserFrame(h264_frame("node-a", "br-1", 2, 1, false, 64)),
    );
    assert!(
        recv_until(&mut ws_a, Duration::from_secs(2), |p| {
            matches!(p, EnvelopePayload::BrowserWatchDemand(d) if d.key_frame_epoch == 2)
        })
        .is_some(),
        "the next request must carry a larger epoch than each earlier one"
    );
}

#[test]
fn h264_browser_frames_and_acks_wake_watchers_promptly_across_multiple_windows() {
    let (_tmp, hub) = start_browser_test_hub();
    let tok_a = issue_tok(&hub, "dev-a", "Node A", DeviceRole::Full, "node-a");
    let tok_v1 = issue_tok(&hub, "dev-v1", "Viewer 1", DeviceRole::Full, "");

    let (mut ws_a, _) = connect_client(
        hub.local_addr(),
        &tok_a,
        mk_video_hello("dev-a", "node-a", DeviceRole::Full),
    );
    send_payload(
        &mut ws_a,
        EnvelopePayload::NodePublish(browser_publish("node-a", "br-1", "https://example.com")),
    );
    let (mut ws_v1, _) = connect_client(
        hub.local_addr(),
        &tok_v1,
        mk_video_hello("dev-v1", "", DeviceRole::Full),
    );
    send_h264_watch(&mut ws_v1, "node-a", "br-1", 0);
    assert_eq!(recv_demand(&mut ws_a, 1).format, BrowserFrameFormat::H264 as i32);

    std::thread::sleep(Duration::from_millis(30));

    let started = Instant::now();
    for rev in 1..=20u64 {
        send_payload(
            &mut ws_a,
            EnvelopePayload::BrowserFrame(h264_frame("node-a", "br-1", rev, 1, rev == 1, 256)),
        );
        let got = recv_frame(&mut ws_v1);
        assert_eq!(got.frame_rev, rev);
        send_ack(&mut ws_v1, "node-a", "br-1", rev);
    }
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(200),
        "20 sequential browser H.264 frames + ACKs took {elapsed:?}; watcher wakeup or ACK drain stalled"
    );

    for rev in 21..=32u64 {
        send_payload(
            &mut ws_a,
            EnvelopePayload::BrowserFrame(h264_frame("node-a", "br-1", rev, 1, false, 256)),
        );
    }
    let burst_start = Instant::now();
    for expected in 21..=28u64 {
        assert_eq!(recv_frame(&mut ws_v1).frame_rev, expected);
    }
    send_ack(&mut ws_v1, "node-a", "br-1", 28);
    for expected in 29..=32u64 {
        assert_eq!(recv_frame(&mut ws_v1).frame_rev, expected);
    }
    let burst_elapsed = burst_start.elapsed();
    assert!(
        burst_elapsed < Duration::from_millis(120),
        "12-frame browser burst + window reopen took {burst_elapsed:?}"
    );
}
