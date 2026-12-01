#![cfg(unix)]

use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use horizon_core::sync::{
    SyncActivePrompt, SyncAttention, SyncNodeCatalog, SyncPanelKind, SyncPanelRegistration, SyncPublisher,
    SyncPublisherConfig, SyncWorkspaceSummary,
};
use horizon_core::{Terminal, TerminalSpawnOptions};
use horizon_hub::{HubConfig, HubHandle, build_bearer_ws_request, start_hub, unix_now_ms, ws_transport_config};
use horizon_sync_protocol::{
    ClientInput, ClientInputPayload, DeviceRole, EnvelopePayload, Hello, InputOutcome, PROTOCOL_VERSION,
    PanelMirrorState, PanelRef, Pong, PromptAction, RetentionPolicy, SetSubscription, SyncEnvelope,
    decode_and_sanitize_envelope, encode_envelope,
};
use tungstenite::client::client_with_config;
use tungstenite::{Message, WebSocket};

struct FaultProxy(SocketAddr, Arc<(AtomicBool, Mutex<Vec<TcpStream>>)>);

impl FaultProxy {
    fn start(target: SocketAddr) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind proxy");
        let addr = listener.local_addr().expect("proxy addr");
        let inner = Arc::new((AtomicBool::new(false), Mutex::new(Vec::new())));
        let bg = Arc::clone(&inner);
        std::thread::spawn(move || {
            for inc in listener.incoming().flatten() {
                if !bg.0.load(Ordering::Acquire)
                    && let Ok(u) = TcpStream::connect(target)
                {
                    let _ = (inc.set_nodelay(true), u.set_nodelay(true));
                    if let (Ok(cr), Ok(uw), Ok(cw), Ok(ur)) =
                        (inc.try_clone(), u.try_clone(), inc.try_clone(), u.try_clone())
                    {
                        bg.1.lock().expect("lock").extend([inc, u]);
                        for (mut rx, mut tx) in [(cr, uw), (ur, cw)] {
                            std::thread::spawn(move || {
                                let _ = (std::io::copy(&mut rx, &mut tx), tx.shutdown(Shutdown::Both));
                            });
                        }
                    }
                }
            }
        });
        Self(addr, inner)
    }

    fn set_down(&self, down: bool) {
        self.1.0.store(down, Ordering::Release);
        if down {
            for s in self.1.1.lock().expect("lock").drain(..) {
                let _ = s.shutdown(Shutdown::Both);
            }
        }
    }
}

fn issue(hub: &HubHandle, id: &str, role: DeviceRole, node: &str) -> String {
    let res = hub.with_store(|s| s.issue_device(id, id, role, node, unix_now_ms()));
    res.expect("issue").bearer_token.to_string()
}

fn connect_client(addr: SocketAddr, token: &str, id: &str, role: DeviceRole) -> WebSocket<TcpStream> {
    let stream = TcpStream::connect(addr).expect("tcp");
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(35)));
    let req = build_bearer_ws_request(&format!("ws://{addr}/sync"), token).expect("req");
    let (mut ws, _) = client_with_config(req, stream, Some(ws_transport_config())).expect("ws");
    let hello = Hello {
        protocol_version: PROTOCOL_VERSION,
        device_id: id.into(),
        display_name: id.into(),
        role: role as i32,
        ..Default::default()
    };
    send_env(&mut ws, EnvelopePayload::Hello(hello));
    let is_welcome = |p: &EnvelopePayload| matches!(p, EnvelopePayload::Welcome(_));
    assert!(recv_until(&mut ws, Duration::from_secs(2), is_welcome).is_some());
    ws
}

fn send_env(ws: &mut WebSocket<TcpStream>, payload: EnvelopePayload) {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    ws.send(Message::Binary(bytes.into())).expect("send");
}

fn recv_until(
    ws: &mut WebSocket<TcpStream>,
    to: Duration,
    mut pred: impl FnMut(&EnvelopePayload) -> bool,
) -> Option<EnvelopePayload> {
    let deadline = Instant::now() + to;
    while Instant::now() < deadline {
        match ws.read() {
            Ok(Message::Binary(bytes)) => {
                let payload = decode_and_sanitize_envelope(&bytes).expect("decode").payload?;
                if let EnvelopePayload::Ping(p) = &payload {
                    let (seq, sent_at_ms) = (p.seq, p.sent_at_ms);
                    send_env(ws, EnvelopePayload::Pong(Pong { seq, sent_at_ms }));
                }
                if pred(&payload) {
                    return Some(payload);
                }
            }
            Ok(Message::Ping(_)) => {
                let _ = ws.flush();
            }
            Err(tungstenite::Error::Io(ref e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Ok(Message::Close(_)) | Err(_) => return None,
            Ok(_) => {}
        }
    }
    None
}

fn catalog_for(term: &Terminal, prompt: Option<SyncActivePrompt>) -> SyncNodeCatalog {
    let ws = SyncWorkspaceSummary {
        workspace_id: "ws-a".into(),
        name: "Main".into(),
        cwd: "/tmp".into(),
        color_idx: 1,
        ..Default::default()
    };
    let mut pn = SyncPanelRegistration::new("pa-1", "ws-a", "Shell", SyncPanelKind::Claude, Some(term.sync_handle()));
    let att = match &prompt {
        Some(_) => SyncAttention::NeedsYou,
        None => SyncAttention::Working,
    };
    (pn.summary.title, pn.summary.attention, pn.active_prompt) = ("pty-shell".into(), att as i32, prompt);
    SyncNodeCatalog {
        workspaces: vec![ws],
        panels: vec![pn],
    }
}

fn has_line(m: &PanelMirrorState, s: &str) -> bool {
    let scr = m.screen().into_iter().flat_map(|x| &x.lines);
    m.scrollback().iter().chain(scr).any(|l| l.contains(s))
}

fn pump(ws: &mut WebSocket<TcpStream>, mirror: &mut PanelMirrorState, mut done: impl FnMut(&PanelMirrorState) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline && !done(mirror) {
        match recv_until(ws, Duration::from_millis(50), |_| true) {
            Some(EnvelopePayload::LineLogBatch(b)) if b.panel_id == "pa-1" => {
                let _ = mirror.apply_line_log_batch(&b);
            }
            Some(EnvelopePayload::ScreenSnapshot(s)) if s.panel_id == "pa-1" => {
                let _ = mirror.apply_screen_snapshot(&s);
            }
            _ => {}
        }
    }
    assert!(done(mirror), "mirror did not converge before deadline");
}

fn expect_input(ws: &mut WebSocket<TcpStream>, dev: &str, seq: u64, payload: ClientInputPayload, exp: InputOutcome) {
    let inp = ClientInput {
        device_id: dev.into(),
        input_seq: seq,
        target_node_id: "node-a".into(),
        target_panel_id: "pa-1".into(),
        created_at_ms: unix_now_ms(),
        ttl_ms: 5_000,
        payload: Some(payload),
    };
    send_env(ws, EnvelopePayload::ClientInput(inp));
    let ok = |p: &EnvelopePayload| matches!(p, EnvelopePayload::InputStatus(s) if s.input_seq == seq && s.outcome == exp as i32);
    assert!(recv_until(ws, Duration::from_secs(2), ok).is_some());
}

#[test]
fn real_pty_publisher_recovers_mid_output_sever_rotates_scrollback_resizes_and_routes_inputs() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    (hub_cfg.ping_interval, hub_cfg.silence_timeout) = (Duration::from_millis(250), Duration::from_secs(5));
    (hub_cfg.flush_interval, hub_cfg.retention) = (Duration::from_millis(20), RetentionPolicy::new(500, 131_072));
    let hub = start_hub(&hub_cfg).expect("start hub");
    let proxy = FaultProxy::start(hub.local_addr());

    let tok_node = issue(&hub, "dev-node", DeviceRole::Full, "node-a");
    let tok_view = issue(&hub, "dev-view", DeviceRole::Full, "");

    let sh = "stty -echo; printf 'BOOT\\n'; while IFS= read -r c; do eval \"$c\"; done";
    let mut terminal = Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), sh.into()],
        cwd: None,
        rows: 8,
        cols: 60,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 50,
        window_id: 7,
        replay_bytes: Vec::new(),
        env: HashMap::new(),
        kitty_keyboard: false,
    })
    .expect("spawn pty");

    let url = format!("ws://{}/sync", proxy.0);
    let mut pub_cfg = SyncPublisherConfig::new(url, tok_node, "dev-node", "node-a", "Node A");
    (pub_cfg.ping_interval, pub_cfg.silence_timeout) = (Duration::from_millis(250), Duration::from_secs(5));
    pub_cfg.poll_interval = Duration::from_millis(15);
    (pub_cfg.reconnect_min, pub_cfg.reconnect_max) = (Duration::from_millis(40), Duration::from_millis(160));

    let mut publisher = SyncPublisher::start(pub_cfg).expect("start publisher");
    publisher.set_catalog(catalog_for(&terminal, None));

    let mut ws_view = connect_client(hub.local_addr(), &tok_view, "dev-view", DeviceRole::Full);
    let p_ref = PanelRef {
        node_id: "node-a".into(),
        panel_id: "pa-1".into(),
    };
    let sub = SetSubscription {
        visible_panels: vec![p_ref],
        cursors: vec![],
    };
    send_env(&mut ws_view, EnvelopePayload::SetSubscription(sub));
    let mut mirror = PanelMirrorState::with_retention("node-a", "pa-1", RetentionPolicy::new(500, 131_072));
    pump(&mut ws_view, &mut mirror, |m| has_line(m, "BOOT"));

    terminal.write_input(b"i=0;while [ $i -lt 20 ];do printf '\\033[32mrow-%02d\\033[0m\\n' $i;i=$((i+1));done\n");
    pump(&mut ws_view, &mut mirror, |m| m.tail_line_no() >= 13);

    proxy.set_down(true);
    terminal.write_input(b"i=20;while [ $i -lt 60 ];do printf '\\033[1;34mrow-%02d\\033[0m\\n' $i;i=$((i+1));done\n");
    std::thread::sleep(Duration::from_millis(75));
    proxy.set_down(false);
    terminal.write_input(b"i=60;while [ $i -lt 68 ];do printf 'row-%02d\\n' $i;i=$((i+1));done\n");
    pump(&mut ws_view, &mut mirror, |m| m.tail_line_no() >= 50);
    terminal.write_input(b"i=68;while [ $i -lt 80 ];do printf 'row-%02d\\n' $i;i=$((i+1));done;printf 'READY>\\n'\n");

    pump(&mut ws_view, &mut mirror, |m| {
        m.needs_catch_up().is_none() && has_line(m, "READY>")
    });
    assert!((0..80).all(|idx| has_line(&mirror, &format!("row-{idx:02}"))));
    assert!(has_line(&mirror, "\x1b[0;32mrow-00\x1b[0m") && has_line(&mirror, "\x1b[0;1;34mrow-20\x1b[0m"));
    assert!(mirror.base_line_no() == 0 && mirror.tail_line_no() > 50);

    verify_tail(&hub, &proxy, &mut publisher, &mut terminal, &mut ws_view, &mut mirror);
    assert!(publisher.shutdown(Duration::from_secs(2)));
    terminal.write_input(b"exit\n");
    assert!(terminal.shutdown_with_timeout(Duration::from_secs(2)));
}

fn verify_tail(
    hub: &HubHandle,
    proxy: &FaultProxy,
    pub_h: &mut SyncPublisher,
    term: &mut Terminal,
    view: &mut WebSocket<TcpStream>,
    mirror: &mut PanelMirrorState,
) {
    term.resize_immediately(14, 90, 8, 16);
    pub_h.notify_output();
    pump(view, mirror, |m| {
        m.epoch() == 2 && m.screen().is_some_and(|s| s.rows == 14 && s.cols == 90)
    });

    let prompt = SyncActivePrompt {
        prompt_id: "prompt-42".into(),
        label: "Approve step?".into(),
        approve_bytes: b"printf 'APPROVED-42\\n'\n".to_vec(),
        reject_bytes: b"printf 'REJECTED\\n'\n".to_vec(),
    };
    pub_h.set_catalog(catalog_for(term, Some(prompt)));
    let has_prompt = |p: &EnvelopePayload| matches!(p, EnvelopePayload::BoardSummary(b) if b.panels.iter().any(|pn| pn.active_prompt_id == "prompt-42"));
    assert!(recv_until(view, Duration::from_secs(2), has_prompt).is_some());

    let tok_apr = issue(hub, "dev-apr", DeviceRole::ViewAndApprove, "");
    let mut ws_apr = connect_client(hub.local_addr(), &tok_apr, "dev-apr", DeviceRole::ViewAndApprove);
    let stale = ClientInputPayload::PromptAction(PromptAction::approve("prompt-stale"));
    expect_input(&mut ws_apr, "dev-apr", 1, stale, InputOutcome::PromptStale);
    assert!(!has_line(mirror, "APPROVED-42"));

    let valid = ClientInputPayload::PromptAction(PromptAction::approve("prompt-42"));
    expect_input(&mut ws_apr, "dev-apr", 2, valid, InputOutcome::Delivered);
    pump(view, mirror, |m| has_line(m, "APPROVED-42"));

    let raw = ClientInputPayload::RawBytes(b"printf 'RAW-OK\\n'\n".to_vec());
    expect_input(view, "dev-view", 1, raw, InputOutcome::Delivered);
    pump(view, mirror, |m| has_line(m, "RAW-OK"));

    proxy.set_down(true);
    term.write_input(b"i=0;while [ $i -lt 70 ];do printf 'ovr-%02d\\n' $i;i=$((i+1));done;printf 'OVR-DONE\\n'\n");
    std::thread::sleep(Duration::from_millis(85));
    proxy.set_down(false);
    pump(view, mirror, |m| {
        m.needs_catch_up().is_none() && has_line(m, "OVR-DONE")
    });
    assert!(mirror.base_line_no() > 0 && mirror.needs_catch_up().is_none());
}
