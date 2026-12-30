use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};

use horizon_core::sync::{
    SyncActivePrompt, SyncAttention, SyncNodeCatalog, SyncPanelKind, SyncPanelRegistration, SyncPublisher,
    SyncPublisherConfig, SyncWorkspaceSummary,
};
use horizon_core::{SyncTerminalHandle, Terminal, TerminalSpawnOptions};
use horizon_hub::{HubConfig, HubHandle, build_bearer_ws_request, start_hub, unix_now_ms, ws_transport_config};
use horizon_sync_protocol::{
    ClientInput, ClientInputPayload, DeviceRole, EnvelopePayload, Hello, InputOutcome, PROTOCOL_VERSION,
    PanelMirrorState, PanelRef, Pong, PromptAction, RetentionPolicy, SetSubscription, SyncEnvelope,
    decode_and_sanitize_envelope, encode_envelope,
};
use tungstenite::client::client_with_config;
use tungstenite::{Error as WsErr, Message, WebSocket};

pub(crate) type Ws = WebSocket<TcpStream>;
type ViewPair = (Ws, PanelMirrorState);

pub(crate) const fn ms(val: u64) -> Duration {
    Duration::from_millis(val)
}

pub(crate) struct FaultProxy(pub(crate) SocketAddr, Arc<(AtomicBool, Mutex<Vec<TcpStream>>)>);

impl FaultProxy {
    pub(crate) fn start(target: SocketAddr) -> Self {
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
                    let [cr, uw, cw, ur] =
                        [inc.try_clone(), u.try_clone(), inc.try_clone(), u.try_clone()].map(|r| r.expect("clone"));
                    bg.1.lock().expect("lock").extend([inc, u]);
                    for (mut rx, mut tx) in [(cr, uw), (ur, cw)] {
                        std::thread::spawn(move || {
                            let _ = (std::io::copy(&mut rx, &mut tx), tx.shutdown(Shutdown::Both));
                        });
                    }
                }
            }
        });
        Self(addr, inner)
    }

    pub(crate) fn set_down(&self, down: bool) {
        self.1.0.store(down, Ordering::Release);
        if down {
            for s in self.1.1.lock().expect("lock").drain(..) {
                let _ = s.shutdown(Shutdown::Both);
            }
        }
    }
}

pub(crate) fn issue(hub: &HubHandle, id: &str, role: DeviceRole, node: &str) -> String {
    let res = hub.with_store(|s| s.issue_device(id, id, role, node, unix_now_ms()));
    res.expect("issue").bearer_token.to_string()
}

pub(crate) fn connect_client(addr: SocketAddr, token: &str, id: &str, role: DeviceRole) -> Ws {
    let stream = TcpStream::connect(addr).expect("tcp");
    let _ = (stream.set_nodelay(true), stream.set_read_timeout(Some(ms(35))));
    let req = build_bearer_ws_request(&format!("ws://{addr}/sync"), token).expect("req");
    let (mut ws, _) = client_with_config(req, stream, Some(ws_transport_config())).expect("ws");
    let mut hello = Hello::default();
    (hello.protocol_version, hello.role, hello.device_id, hello.display_name) =
        (PROTOCOL_VERSION, role as i32, id.into(), id.into());
    send_env(&mut ws, EnvelopePayload::Hello(hello));
    assert!(recv_until(&mut ws, ms(2_000), |p| matches!(p, EnvelopePayload::Welcome(_))).is_some());
    ws
}

pub(crate) fn send_env(ws: &mut Ws, payload: EnvelopePayload) {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    ws.send(Message::Binary(bytes.into())).expect("send");
}

pub(crate) fn recv_until(
    ws: &mut Ws,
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
                    send_env(
                        ws,
                        EnvelopePayload::Pong(Pong {
                            seq,
                            sent_at_ms,
                            node_health: Vec::new(),
                        }),
                    );
                }
                if pred(&payload) {
                    return Some(payload);
                }
            }
            Ok(Message::Ping(_)) => _ = ws.flush(),
            Err(WsErr::Io(ref e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Ok(Message::Close(_)) | Err(_) => return None,
            Ok(_) => {}
        }
    }
    None
}

fn spawn_shell(boot: &str) -> Terminal {
    let sh = format!("stty -echo; printf '{boot}\\n'; while IFS= read -r c; do eval \"$c\"; done");
    Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), sh],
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
    .expect("spawn pty")
}

pub(crate) fn start_pub(proxy_addr: SocketAddr, tok_node: &str) -> SyncPublisher {
    let url = format!("ws://{proxy_addr}/sync");
    let mut cfg = SyncPublisherConfig::new(&url, tok_node, "dev-node", "node-a", "Node A");
    (cfg.ping_interval, cfg.silence_timeout, cfg.poll_interval) = (ms(250), ms(5_000), ms(15));
    (cfg.reconnect_min, cfg.reconnect_max) = (ms(40), ms(160));
    SyncPublisher::start(cfg).expect("start publisher")
}

fn stop_pair(mut pub_h: SyncPublisher, mut term: Terminal) {
    assert!(pub_h.shutdown(ms(2_000)));
    term.write_input(b"exit\n");
    assert!(term.shutdown_with_timeout(ms(2_000)));
}

fn catalog_for(term: &Terminal, prompt: Option<SyncActivePrompt>) -> SyncNodeCatalog {
    let mut ws = SyncWorkspaceSummary::default();
    (ws.workspace_id, ws.name, ws.cwd, ws.color_idx) = ("ws-a".into(), "Main".into(), "/tmp".into(), 1);
    let mut pn = SyncPanelRegistration::new("pa-1", "ws-a", "Shell", SyncPanelKind::Shell, Some(term.sync_handle()));
    let att = [SyncAttention::Working, SyncAttention::NeedsYou][usize::from(prompt.is_some())];
    (pn.summary.title, pn.summary.attention, pn.active_prompt) = ("pty-shell".into(), att as i32, prompt);
    let mut cat = SyncNodeCatalog::default();
    (cat.workspaces, cat.panels) = (vec![ws], vec![pn]);
    cat
}

fn has_line(m: &PanelMirrorState, s: &str) -> bool {
    let scr = m.screen().into_iter().flat_map(|x| &x.lines);
    m.scrollback().iter().chain(scr).any(|l| l.contains(s))
}

fn synced_with(m: &PanelMirrorState, s: &str) -> bool {
    m.needs_catch_up().is_none() && has_line(m, s)
}

fn pump((ws, mirror): &mut ViewPair, mut done: impl FnMut(&PanelMirrorState) -> bool) {
    let deadline = Instant::now() + ms(4_000);
    while Instant::now() < deadline && !done(mirror) {
        match recv_until(ws, ms(50), |_| true) {
            Some(EnvelopePayload::LineLogBatch(b)) if b.panel_id == "pa-1" => _ = mirror.apply_line_log_batch(&b),
            Some(EnvelopePayload::ScreenSnapshot(s)) if s.panel_id == "pa-1" => _ = mirror.apply_screen_snapshot(&s),
            _ => {}
        }
    }
    assert!(done(mirror), "mirror did not converge before deadline");
}

fn expect_input(ws: &mut Ws, dev: &str, seq: u64, payload: ClientInputPayload, exp: InputOutcome) {
    let mut inp = ClientInput::default();
    (inp.device_id, inp.input_seq, inp.ttl_ms) = (dev.into(), seq, 5_000);
    (inp.target_node_id, inp.target_panel_id) = ("node-a".into(), "pa-1".into());
    (inp.created_at_ms, inp.payload) = (unix_now_ms(), Some(payload));
    send_env(ws, EnvelopePayload::ClientInput(inp));
    let ok = |p: &EnvelopePayload| matches!(p, EnvelopePayload::InputStatus(s) if s.input_seq == seq && s.outcome == exp as i32);
    assert!(recv_until(ws, ms(2_000), ok).is_some());
}

#[test]
fn real_pty_publisher_recovers_mid_output_sever_rotates_scrollback_resizes_and_routes_inputs() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let ret = RetentionPolicy::new(500, 131_072);
    let mut hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    (hub_cfg.ping_interval, hub_cfg.silence_timeout) = (ms(250), ms(5_000));
    (hub_cfg.flush_interval, hub_cfg.retention) = (ms(20), ret);
    let hub = start_hub(&hub_cfg).expect("start hub");
    let proxy = FaultProxy::start(hub.local_addr());

    let tok_node = issue(&hub, "dev-node", DeviceRole::Full, "node-a");
    let tok_view = issue(&hub, "dev-view", DeviceRole::Full, "");
    let mut ws_view = connect_client(hub.local_addr(), &tok_view, "dev-view", DeviceRole::Full);
    let (mut p_ref, mut sub) = (PanelRef::default(), SetSubscription::default());
    (p_ref.node_id, p_ref.panel_id) = ("node-a".into(), "pa-1".into());
    sub.visible_panels.push(p_ref);
    send_env(&mut ws_view, EnvelopePayload::SetSubscription(sub));
    let mut vm = (ws_view, PanelMirrorState::with_retention("node-a", "pa-1", ret));

    let term1 = spawn_shell("BOOT");
    let (h1, pub1) = (term1.sync_handle(), start_pub(proxy.0, &tok_node));
    pub1.set_catalog(catalog_for(&term1, None));
    pump(&mut vm, |m| has_line(m, "BOOT"));

    term1.write_input(b"i=0;while [ $i -lt 20 ];do printf '\\033[32mrow-%02d\\033[0m\\n' $i;i=$((i+1));done\n");
    pump(&mut vm, |m| m.tail_line_no() >= 13);

    proxy.set_down(true);
    term1.write_input(b"i=20;while [ $i -lt 60 ];do printf '\\033[1;34mrow-%02d\\033[0m\\n' $i;i=$((i+1));done\n");
    sleep(ms(75));
    proxy.set_down(false);
    term1.write_input(b"i=60;while [ $i -lt 68 ];do printf 'row-%02d\\n' $i;i=$((i+1));done\n");
    pump(&mut vm, |m| m.tail_line_no() >= 50);
    term1.write_input(b"i=68;while [ $i -lt 80 ];do printf 'row-%02d\\n' $i;i=$((i+1));done;printf 'READY>\\n'\n");
    pump(&mut vm, |m| synced_with(m, "READY>"));
    assert!((0..80).all(|idx| has_line(&vm.1, &format!("row-{idx:02}"))));
    assert!(has_line(&vm.1, "\x1b[0;32mrow-00\x1b[0m") && has_line(&vm.1, "\x1b[0;1;34mrow-20\x1b[0m"));
    assert!(vm.1.base_line_no() == 0 && vm.1.tail_line_no() > 50);

    verify_alt_and_rot(&proxy, &term1, &h1, &mut vm);
    stop_pair(pub1, term1);
    verify_restarts_and_inputs(&hub, &proxy, &tok_node, &mut vm);
}

fn verify_alt_and_rot(proxy: &FaultProxy, term: &Terminal, h: &SyncTerminalHandle, vm: &mut ViewPair) {
    sleep(ms(35));
    proxy.set_down(true);
    term.write_input(b"for i in 1 2 3 4 5;do printf 'pre-alt-%s\\n' $i;done\n");
    sleep(ms(55));
    term.write_input(b"printf '\\033[?1049h\\033[HALT-SCR'\n");
    sleep(ms(40));
    proxy.set_down(false);
    pump(vm, |m| has_line(m, "ALT-SCR"));
    sleep(ms(35));
    let c0 = h.export_count();
    sleep(ms(120));
    assert_eq!(h.export_count(), c0, "idle ALT_SCREEN must not poll-export");

    term.write_input(b"printf '\\033[?1049lPOST-ALT\\n'\n");
    pump(vm, |m| synced_with(m, "POST-ALT"));
    assert!(has_line(&vm.1, "pre-alt-1") && has_line(&vm.1, "pre-alt-5"));

    proxy.set_down(true);
    term.write_input(b"i=0;while [ $i -lt 70 ];do printf 'ovr-%02d\\n' $i;i=$((i+1));done;printf 'OVR-DONE\\n'\n");
    sleep(ms(85));
    proxy.set_down(false);
    pump(vm, |m| synced_with(m, "OVR-DONE"));
    assert!(vm.1.epoch() == 1 && vm.1.base_line_no() > 0 && vm.1.needs_catch_up().is_none());
}

fn verify_restarts_and_inputs(hub: &HubHandle, proxy: &FaultProxy, tok_node: &str, vm: &mut ViewPair) {
    let mut term2 = spawn_shell("S2-BOOT");
    term2.write_input(b"for i in 0 1 2 3;do printf 's2-%s\\n' $i;done\n");
    let pub2 = start_pub(proxy.0, tok_node);
    pub2.set_catalog(catalog_for(&term2, None));
    pump(vm, |m| m.epoch() == 2 && synced_with(m, "s2-3"));
    assert!(has_line(&vm.1, "S2-BOOT") && has_line(&vm.1, "s2-0") && !has_line(&vm.1, "row-00"));

    term2.resize_immediately(14, 90, 8, 16);
    pub2.notify_output();
    let resized = |m: &PanelMirrorState| m.epoch() == 3 && m.screen().is_some_and(|s| s.rows == 14 && s.cols == 90);
    pump(vm, resized);

    let prompt = SyncActivePrompt {
        prompt_id: "prompt-42".into(),
        label: "Approve step?".into(),
        approve_bytes: b"printf 'APPROVED-42\\n'\n".to_vec(),
        reject_bytes: b"printf 'REJECTED\\n'\n".to_vec(),
    };
    pub2.set_catalog(catalog_for(&term2, Some(prompt)));
    let has_prompt = |p: &EnvelopePayload| matches!(p, EnvelopePayload::BoardSummary(b) if b.panels.iter().any(|pn| pn.active_prompt_id == "prompt-42"));
    assert!(recv_until(&mut vm.0, ms(2_000), has_prompt).is_some());

    let tok_apr = issue(hub, "dev-apr", DeviceRole::ViewAndApprove, "");
    let mut ws_apr = connect_client(hub.local_addr(), &tok_apr, "dev-apr", DeviceRole::ViewAndApprove);
    let stale = ClientInputPayload::PromptAction(PromptAction::approve("prompt-stale"));
    expect_input(&mut ws_apr, "dev-apr", 1, stale, InputOutcome::PromptStale);
    assert!(!has_line(&vm.1, "APPROVED-42"));
    let valid = ClientInputPayload::PromptAction(PromptAction::approve("prompt-42"));
    expect_input(&mut ws_apr, "dev-apr", 2, valid, InputOutcome::Delivered);
    pump(vm, |m| has_line(m, "APPROVED-42"));
    let raw = ClientInputPayload::RawBytes(b"printf 'RAW-OK\\n'\n".to_vec());
    expect_input(&mut vm.0, "dev-view", 1, raw, InputOutcome::Delivered);
    pump(vm, |m| has_line(m, "RAW-OK"));

    pub2.set_catalog(SyncNodeCatalog::default());
    let empty_board = |p: &EnvelopePayload| matches!(p, EnvelopePayload::BoardSummary(b) if b.panels.is_empty());
    assert!(recv_until(&mut vm.0, ms(2_000), empty_board).is_some());
    pub2.set_catalog(catalog_for(&term2, None));
    pump(vm, |m| m.epoch() == 4 && has_line(m, "RAW-OK"));
    stop_pair(pub2, term2);

    proxy.set_down(true);
    let (term3, pub3) = (spawn_shell("S3-BOOT"), start_pub(proxy.0, tok_node));
    term3.write_input(b"for i in 0 1 2;do printf 's3-%s\\n' $i;done\n");
    pub3.set_catalog(catalog_for(&term3, None));
    sleep(ms(55));
    proxy.set_down(false);
    pump(vm, |m| m.epoch() == 5 && synced_with(m, "s3-2"));
    assert!(has_line(&vm.1, "S3-BOOT") && has_line(&vm.1, "s3-0") && !has_line(&vm.1, "RAW-OK"));
    stop_pair(pub3, term3);
}

fn mk_layout_ws(id: &str, name: &str, sort_order: u32, pos: [f32; 2], color_idx: u32) -> SyncWorkspaceSummary {
    SyncWorkspaceSummary {
        workspace_id: id.into(),
        name: name.into(),
        color_idx,
        position_x: pos[0],
        position_y: pos[1],
        sort_order,
        ..Default::default()
    }
}

fn mk_layout_panel(
    id: &str,
    ws: &str,
    name: &str,
    kind: SyncPanelKind,
    sort_order: u32,
    rect: ([f32; 2], [f32; 2]),
) -> SyncPanelRegistration {
    let mut reg = SyncPanelRegistration::new(id, ws, name, kind, None);
    reg.summary.sort_order = sort_order;
    (reg.summary.position_x, reg.summary.position_y) = (rect.0[0], rect.0[1]);
    (reg.summary.width, reg.summary.height) = (rect.1[0], rect.1[1]);
    reg
}

fn recv_summary_matching(
    ws: &mut Ws,
    mut pred: impl FnMut(&horizon_sync_protocol::BoardSummary) -> bool,
) -> horizon_sync_protocol::BoardSummary {
    match recv_until(
        ws,
        ms(2_000),
        |p| matches!(p, EnvelopePayload::BoardSummary(b) if pred(b)),
    ) {
        Some(EnvelopePayload::BoardSummary(b)) => b,
        other => panic!("expected matching BoardSummary, got {other:?}"),
    }
}

fn sample_layout_catalog(updated: bool) -> SyncNodeCatalog {
    if !updated {
        return SyncNodeCatalog {
            workspaces: vec![
                mk_layout_ws("ws-z", "Zeta", 0, [0.0, 0.0], 3),
                mk_layout_ws("ws-a", "Alpha", 1, [0.0, 800.0], 0),
                mk_layout_ws("ws-empty", "Empty", 2, [1_500.0, 0.0], 2),
            ],
            panels: vec![
                mk_layout_panel(
                    "p-2",
                    "ws-z",
                    "colors",
                    SyncPanelKind::Command,
                    0,
                    ([20.0, 60.0], [900.0, 420.0]),
                ),
                mk_layout_panel(
                    "p-1",
                    "ws-z",
                    "scroll",
                    SyncPanelKind::Command,
                    1,
                    ([940.0, 60.0], [420.0, 600.0]),
                ),
                mk_layout_panel(
                    "p-vnc",
                    "ws-a",
                    "lab-vnc",
                    SyncPanelKind::Device,
                    0,
                    ([20.0, 860.0], [640.0, 480.0]),
                ),
            ],
            machines: Vec::new(),
            pending_restart: None,
            desktops: Vec::new(),
        };
    }
    SyncNodeCatalog {
        workspaces: vec![
            mk_layout_ws("ws-a", "Alpha", 0, [0.0, 800.0], 4),
            mk_layout_ws("ws-z", "Zeta", 1, [50.0, 100.0], 3),
            mk_layout_ws("ws-empty", "Empty", 2, [1_500.0, 0.0], 2),
        ],
        panels: vec![
            mk_layout_panel(
                "p-1",
                "ws-z",
                "scroll",
                SyncPanelKind::Command,
                0,
                ([70.0, 160.0], [600.0, 500.0]),
            ),
            mk_layout_panel(
                "p-2",
                "ws-z",
                "colors",
                SyncPanelKind::Command,
                1,
                ([700.0, 160.0], [600.0, 500.0]),
            ),
        ],
        machines: Vec::new(),
        pending_restart: None,
        desktops: Vec::new(),
    }
}

#[test]
fn publisher_republishes_sort_order_layout_and_empty_workspaces_live() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    (hub_cfg.ping_interval, hub_cfg.silence_timeout, hub_cfg.flush_interval) = (ms(250), ms(5_000), ms(20));
    let hub = start_hub(&hub_cfg).expect("start hub");
    let (tok_node, tok_view) = (
        issue(&hub, "dev-node", DeviceRole::Full, "node-a"),
        issue(&hub, "dev-view", DeviceRole::Full, ""),
    );
    let mut ws_view = connect_client(hub.local_addr(), &tok_view, "dev-view", DeviceRole::Full);
    let mut pub_h = start_pub(hub.local_addr(), &tok_node);

    pub_h.set_catalog(sample_layout_catalog(false));
    let sum1 = recv_summary_matching(&mut ws_view, |b| b.workspaces.len() == 3 && b.panels.len() == 3);
    assert_eq!(
        sum1.workspaces.iter().map(|w| w.name.as_str()).collect::<Vec<_>>(),
        vec!["Zeta", "Alpha", "Empty"]
    );
    let z1: Vec<_> = sum1
        .panels
        .iter()
        .filter(|p| p.workspace_id == "ws-z")
        .map(|p| (p.name.as_str(), [p.position_x, p.position_y], [p.width, p.height]))
        .collect();
    assert_eq!(
        z1,
        vec![
            ("colors", [20.0, 60.0], [900.0, 420.0]),
            ("scroll", [940.0, 60.0], [420.0, 600.0]),
        ]
    );

    pub_h.set_catalog(sample_layout_catalog(true));
    let sum2 = recv_summary_matching(&mut ws_view, |b| {
        b.workspaces
            .first()
            .is_some_and(|w| w.name == "Alpha" && w.color_idx == 4)
            && b.panels.len() == 2
    });
    assert_eq!(
        sum2.workspaces.iter().map(|w| w.name.as_str()).collect::<Vec<_>>(),
        vec!["Alpha", "Zeta", "Empty"]
    );
    let p2: Vec<_> = sum2
        .panels
        .iter()
        .map(|p| {
            (
                p.name.as_str(),
                p.sort_order,
                [p.position_x, p.position_y],
                [p.width, p.height],
            )
        })
        .collect();
    assert_eq!(
        p2,
        vec![
            ("scroll", 0, [70.0, 160.0], [600.0, 500.0]),
            ("colors", 1, [700.0, 160.0], [600.0, 500.0]),
        ]
    );
    assert!(pub_h.shutdown(ms(2_000)));
}
