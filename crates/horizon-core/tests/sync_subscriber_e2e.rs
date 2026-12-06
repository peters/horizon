#![cfg(unix)]

#[path = "sync_subscriber_e2e/input_status.rs"]
mod input_status;

use std::collections::HashMap;
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};

use horizon_core::sync::{
    HubLatencyEvent, ParsedPairingInput, SyncActivePrompt, SyncAttention, SyncConnectionFailure, SyncError,
    SyncInputRecord, SyncNodeCatalog, SyncPanelKind, SyncPanelRegistration, SyncPublisher, SyncPublisherConfig,
    SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig, SyncWorkspaceSummary, parse_pairing_input,
};
use horizon_core::{Terminal, TerminalSpawnOptions};
use horizon_hub::{DEFAULT_HUB_PORT, HubConfig, HubHandle, HubStore, start_hub, unix_now_ms};
use horizon_sync_protocol::{
    BoardSummary, ClientInputPayload, DeviceRole, InputOutcome, PanelMirrorState, PanelRef, PromptAction,
    ProtocolValidationError,
};

const fn ms(val: u64) -> Duration {
    Duration::from_millis(val)
}

fn pipe(mut r: TcpStream, mut w: TcpStream) {
    std::thread::spawn(move || _ = (std::io::copy(&mut r, &mut w), w.shutdown(Shutdown::Both)));
}

struct FaultProxy(SocketAddr, Arc<(AtomicBool, Mutex<SocketAddr>, Mutex<Vec<TcpStream>>)>);

impl FaultProxy {
    fn start(target: SocketAddr) -> Self {
        let l = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = l.local_addr().expect("addr");
        let st = Arc::new((AtomicBool::new(false), Mutex::new(target), Mutex::new(Vec::new())));
        let bg = Arc::clone(&st);
        std::thread::spawn(move || {
            for inc in l.incoming().flatten() {
                if !bg.0.load(Ordering::Acquire)
                    && let Ok(u) = TcpStream::connect(*bg.1.lock().expect("dst"))
                {
                    pipe(inc.try_clone().expect("c"), u.try_clone().expect("c"));
                    pipe(u.try_clone().expect("c"), inc.try_clone().expect("c"));
                    bg.2.lock().expect("l").extend([inc, u]);
                }
            }
        });
        Self(addr, st)
    }

    fn set_down(&self, down: bool) {
        self.1.0.store(down, Ordering::Release);
        for s in self.1.2.lock().expect("l").drain(..).filter(|_| down) {
            let _ = s.shutdown(Shutdown::Both);
        }
    }
}

fn start_node(hub: &HubHandle, s: (&str, &str, &str), prompt: Option<SyncActivePrompt>) -> (SyncPublisher, Terminal) {
    let (nid, pid, boot) = s;
    let sh = format!("stty -echo; printf '{boot}\\n'; while IFS= read -r c; do eval \"$c\"; done");
    start_node_command(hub, nid, pid, sh, None, prompt)
}

fn start_node_command(
    hub: &HubHandle,
    nid: &str,
    pid: &str,
    command: String,
    cwd: Option<&Path>,
    prompt: Option<SyncActivePrompt>,
) -> (SyncPublisher, Terminal) {
    let term = Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), command],
        cwd: cwd.map(Path::to_path_buf),
        rows: 8,
        cols: 60,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 120,
        window_id: 9,
        replay_bytes: Vec::new(),
        env: HashMap::new(),
        kitty_keyboard: false,
    })
    .expect("pty");
    let (dev, wid) = (format!("dev-{nid}"), format!("ws-{nid}"));
    let r = hub.with_store(|st| st.issue_device(&dev, nid, DeviceRole::Full, nid, unix_now_ms()));
    let url = format!("ws://{}/sync", hub.local_addr());
    let mut cfg = SyncPublisherConfig::new(&url, &r.expect("tok").bearer_token, &dev, nid, nid);
    (cfg.ping_interval, cfg.silence_timeout, cfg.poll_interval) = (ms(250), ms(5_000), ms(15));
    (cfg.reconnect_min, cfg.reconnect_max) = (ms(40), ms(150));
    let pub_h = SyncPublisher::start(cfg).expect("pub");
    let mut ws = SyncWorkspaceSummary::default();
    (ws.workspace_id, ws.name, ws.cwd) = (wid.clone(), nid.into(), "/tmp".into());
    let mut pn = SyncPanelRegistration::new(pid, &wid, pid, SyncPanelKind::Shell, Some(term.sync_handle()));
    pn.summary.attention = [SyncAttention::Working, SyncAttention::NeedsYou][usize::from(prompt.is_some())] as i32;
    pn.active_prompt = prompt;
    let mut cat = SyncNodeCatalog::default();
    (cat.workspaces, cat.panels) = (vec![ws], vec![pn]);
    pub_h.set_catalog(cat);
    (pub_h, term)
}

fn start_sub(addr: SocketAddr, (sec, pair): (&str, bool), db: &Path, role: DeviceRole) -> SyncSubscriber {
    let auth = [SyncSubscriberAuth::bearer, SyncSubscriberAuth::pairing_code][usize::from(pair)](sec);
    let mut c = SyncSubscriberConfig::new(&format!("ws://{addr}/sync"), auth, db.into(), "dev-sub", "M", role);
    (c.ping_interval, c.silence_timeout, c.poll_interval) = (ms(250), ms(5_000), ms(15));
    (c.reconnect_min, c.reconnect_max, c.initial_catchup_lines) = (ms(40), ms(150), 10);
    SyncSubscriber::start(c).expect("sub")
}

fn attach_new(sub: &SyncSubscriber, nid: &str, pid: &str) -> Terminal {
    let (term, h) = Terminal::spawn_synced_mirror(8, 60, 200);
    sub.attach_mirror(nid, pid, &h);
    term
}

fn pref(nid: &str, pid: &str) -> PanelRef {
    let mut r = PanelRef::default();
    (r.node_id, r.panel_id) = (nid.into(), pid.into());
    r
}

fn m_cnt(m: &PanelMirrorState, needle: &str) -> usize {
    let scr = m.screen().into_iter().flat_map(|s| &s.lines);
    m.scrollback().iter().chain(scr).filter(|l| l.contains(needle)).count()
}

fn term_has(term: &mut Terminal, needle: &str) -> bool {
    let _ = term.process_events();
    term.full_text_lines(300).0.iter().any(|l| l.contains(needle))
}

fn wait_until(desc: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + ms(5_000);
    while !cond() {
        assert!(Instant::now() < deadline, "timed out waiting for {desc}");
        sleep(ms(15));
    }
}

fn new_hub(db: &Path) -> HubHandle {
    let mut cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), db.into());
    (cfg.ping_interval, cfg.silence_timeout, cfg.flush_interval) = (ms(250), ms(5_000), ms(20));
    start_hub(&cfg).expect("hub")
}

fn status_of(rs: &[SyncInputRecord], seq: u64) -> Option<InputOutcome> {
    rs.iter().find(|r| r.input_seq == seq).and_then(|r| r.outcome)
}

#[test]
fn sync_hub_latency_observes_real_pongs_and_retains_the_outage_after_retry() {
    let tmp = tempfile::tempdir().expect("private state");
    let hub = new_hub(&tmp.path().join("hub.sqlite"));
    let role = DeviceRole::ViewAndApprove;
    let token = hub
        .with_store(|store| store.issue_device("dev-sub", "Away", role, "", unix_now_ms()))
        .expect("test device")
        .bearer_token;
    let proxy = FaultProxy::start(hub.local_addr());
    let mut sub = start_sub(proxy.0, (&token, false), &tmp.path().join("away.sqlite"), role);
    let has_reply = || {
        matches!(
            sub.hub_latency().current(Instant::now()),
            Some(HubLatencyEvent::Reply(_))
        )
    };
    wait_until("first heartbeat reply", has_reply);
    proxy.set_down(true);
    wait_until("subscriber recorded disconnect", || {
        sub.hub_latency().current(Instant::now()) == Some(HubLatencyEvent::Disconnected)
    });
    wait_until("interrupted handshake is reported as unreachable", || {
        sub.last_failure() == Some(SyncConnectionFailure::Unreachable)
    });
    proxy.set_down(false);
    sub.retry_now();
    wait_until("first reply on new connection", has_reply);
    let history = sub.hub_latency();
    assert!(
        history
            .samples()
            .iter()
            .any(|s| s.event == HubLatencyEvent::Disconnected)
    );
    assert!(sub.shutdown(Duration::from_secs(2)));
}

#[test]
fn two_node_subscriber_mirrors_visibility_offline_outbox_paging_and_store_rollover() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub1 = new_hub(&tmp.path().join("hub1.sqlite"));
    let proxy = FaultProxy::start(hub1.local_addr());
    let mut prompt = SyncActivePrompt::default();
    (prompt.prompt_id, prompt.approve_bytes) = ("prompt-ok".into(), b"printf 'PROMPT-EXEC-OK\\n'\n".to_vec());
    let (mut pub_a, mut pty_a) = start_node(&hub1, ("node-a", "pa-1", "A-BOOT"), Some(prompt));
    let (mut pub_b, mut pty_b) = start_node(&hub1, ("node-b", "pb-1", "B-BOOT"), None);
    pty_a.write_input(b"i=0;while [ $i -lt 32 ];do printf '\\033[32ma-row-%02d\\033[0m\\n' $i;i=$((i+1));done\n");
    pty_b.write_input(b"printf '\\033[35mb-row-01\\033[0m\\n'\n");
    let has_p = |s: &mut HubStore| {
        let ps = s.board_summary().expect("b").panels;
        ps.iter().any(|p| p.tail_line_no >= 24) && ps.iter().any(|p| p.panel_id == "pb-1" && p.screen_rev > 0)
    };
    wait_until("hub1 scrollback", || hub1.with_store(has_p));
    let p_res = hub1.with_store(|s| s.create_pairing_code(DeviceRole::Full, "", 60_000, unix_now_ms()));
    let code = p_res.expect("p").pairing_code;
    let cache_db = tmp.path().join("sub-cache.sqlite");
    let mut sub1 = start_sub(proxy.0, (&code, true), &cache_db, DeviceRole::Full);
    let meta = std::fs::metadata(&cache_db).expect("m");
    assert_eq!(std::os::unix::fs::MetadataExt::mode(&meta) & 0o777, 0o600);
    let two_on = |b: BoardSummary| b.nodes.len() == 2 && b.nodes.iter().all(|n| n.online);
    wait_until("pair", || sub1.redeemed_bearer_token().is_some());
    wait_until("board", || sub1.board_summary().is_some_and(two_on));
    let redeemed = sub1.redeemed_bearer_token().expect("tok").to_string();
    let (mut term_a, mut term_b) = (attach_new(&sub1, "node-a", "pa-1"), attach_new(&sub1, "node-b", "pb-1"));
    sub1.set_visible_panels(vec![pref("node-a", "pa-1")]);
    let tail_ok = |m: PanelMirrorState| m.base_line_no() > 0 && m_cnt(&m, "a-row-31") > 0;
    wait_until("vis a", || sub1.panel_mirror("node-a", "pa-1").is_some_and(tail_ok));
    wait_until("term a", || term_has(&mut term_a, "a-row-31"));
    assert!(term_a.is_synced_mirror() && sub1.panel_mirror("node-b", "pb-1").is_none());
    term_a.set_scrollback(2);
    pty_a.write_input(b"printf 'LIVE-AFTER-SCROLL\\n'\n");
    wait_until("scrolled append", || term_has(&mut term_a, "LIVE-AFTER-SCROLL"));
    assert!(term_a.scrollback() >= 2);
    sub1.set_visible_panels(vec![pref("node-a", "pa-1"), pref("node-b", "pb-1")]);
    wait_until("visible node-b", || term_has(&mut term_b, "b-row-01"));
    proxy.set_down(true);
    wait_until("disconnect", || !sub1.is_online());
    assert!(sub1.board_summary().expect("cached").nodes.iter().all(|n| !n.online));
    let exp_p = ClientInputPayload::RawBytes(b"printf 'NEVER-EXEC\\n'\n".to_vec());
    let s_exp = sub1.enqueue_input("node-a", "pa-1", exp_p, 80).expect("exp");
    sleep(ms(110));
    assert_eq!(status_of(&sub1.input_records(), s_exp), Some(InputOutcome::Expired));
    term_a.write_input(b"printf 'MIRROR-FWD-OK\\n'\n");
    let ap_s = ClientInputPayload::PromptAction(PromptAction::approve("stale-id"));
    let ap_o = ClientInputPayload::PromptAction(PromptAction::approve("prompt-ok"));
    let s_st = sub1.enqueue_input("node-a", "pa-1", ap_s, 30_000).expect("stale");
    let s_ok = sub1.enqueue_input("node-a", "pa-1", ap_o, 30_000).expect("ok");
    proxy.set_down(false);
    let want_o = (Some(InputOutcome::PromptStale), Some(InputOutcome::Delivered));
    let pair_o = |r: &[SyncInputRecord]| (status_of(r, s_st), status_of(r, s_ok));
    wait_until("replay", || pair_o(&sub1.input_records()) == want_o);
    wait_until("exec1", || term_has(&mut term_a, "MIRROR-FWD-OK"));
    wait_until("exec2", || term_has(&mut term_a, "PROMPT-EXEC-OK"));
    let ma = sub1.panel_mirror("node-a", "pa-1").expect("ma");
    let c = (m_cnt(&ma, "NEVER-EXEC"), m_cnt(&ma, "MIRROR-FWD-OK"));
    assert_eq!((c.0, c.1, m_cnt(&ma, "PROMPT-EXEC-OK")), (0, 1, 1));
    pty_a.write_input(b"exit\n");
    assert!(pub_a.shutdown(ms(2_000)) && pty_a.shutdown_with_timeout(ms(2_000)));
    let a_off = |b: BoardSummary| b.nodes.iter().all(|n| n.online == (n.node_id == "node-b"));
    wait_until("node-a offline", || sub1.board_summary().is_some_and(a_off));
    proxy.set_down(true);
    wait_until("sub1 offline2", || !sub1.is_online());
    term_b.write_input(b"printf 'SHUTDOWN-DURABLE-OK\\n'\n");
    assert!(sub1.shutdown(ms(2_000)));
    verify_cache_paging_and_rollover(tmp.path(), &proxy, &cache_db, &redeemed);
    pty_b.write_input(b"exit\n");
    assert!(pub_b.shutdown(ms(2_000)) && pty_b.shutdown_with_timeout(ms(2_000)));
}

fn verify_cache_paging_and_rollover(dir: &Path, proxy: &FaultProxy, cache_db: &Path, redeemed: &str) {
    let mut sub2 = start_sub(proxy.0, (redeemed, false), cache_db, DeviceRole::Full);
    assert!(sub2.input_records().iter().any(|r| r.outcome.is_none()));
    let (mut mir_alpha, mut mir_bravo) = (attach_new(&sub2, "node-a", "pa-1"), attach_new(&sub2, "node-b", "pb-1"));
    sub2.set_visible_panels(vec![pref("node-b", "pb-1")]);
    assert!(!sub2.is_online() && sub2.board_summary().expect("off").nodes.iter().all(|n| !n.online));
    assert!(term_has(&mut mir_alpha, "PROMPT-EXEC-OK"));
    let m0 = sub2.panel_mirror("node-a", "pa-1").expect("cached");
    let (ep, base_before) = (m0.epoch(), m0.base_line_no());
    assert!(base_before > 0);
    proxy.set_down(false);
    wait_until("durable replay b", || term_has(&mut mir_bravo, "SHUTDOWN-DURABLE-OK"));
    let _ = sub2.request_scrollback_page("node-a", "pa-1", ep, base_before, 30);
    wait_until("paged term", || term_has(&mut mir_alpha, "a-row-00"));
    let m1 = sub2.panel_mirror("node-a", "pa-1").expect("paged");
    assert!(m1.base_line_no() == 0 && m_cnt(&m1, "a-row-00") > 0);
    proxy.set_down(true);
    wait_until("sub2 off", || !sub2.is_online());
    (0..65).for_each(|_| mir_alpha.write_input(b"z"));
    assert_eq!(sub2.last_input_error().as_deref(), Some("sync input outbox is full"));
    assert!(sub2.shutdown(ms(2_000)));
    let hub2 = new_hub(&dir.join("hub2.sqlite"));
    proxy.set_down(true);
    *(proxy.1.1.lock().expect("dst")) = hub2.local_addr();
    let i2 = hub2.with_store(|s| s.issue_device("dev-sub", "M", DeviceRole::ViewAndApprove, "", unix_now_ms()));
    let tok2 = i2.expect("h").bearer_token;
    let mut sub3 = start_sub(proxy.0, (&tok2, false), cache_db, DeviceRole::ViewAndApprove);
    let mut term_roll = attach_new(&sub3, "node-a", "pa-1");
    assert!(term_has(&mut term_roll, "a-row-00"));
    proxy.set_down(false);
    let rolled = || sub3.is_online() && sub3.panel_mirror("node-a", "pa-1").is_none();
    wait_until("rollover", rolled);
    assert_eq!(sub3.input_records().len(), 0);
    term_roll.write_input(b"x");
    assert!(sub3.last_input_error().is_some());
    wait_until("rollover term", || !term_has(&mut term_roll, "a-row-00"));
    assert!(sub3.shutdown(ms(2_000)));
}

fn publish_prompt_catalog(pub_h: &SyncPublisher, term: &Terminal, prompt: SyncActivePrompt) {
    let mut ws = SyncWorkspaceSummary::default();
    (ws.workspace_id, ws.name, ws.cwd) = ("ws-node-a".into(), "node-a".into(), "/tmp".into());
    let mut pn = SyncPanelRegistration::new(
        "pa-1",
        "ws-node-a",
        "pa-1",
        SyncPanelKind::Claude,
        Some(term.sync_handle()),
    );
    pn.summary.attention = SyncAttention::NeedsYou as i32;
    pn.summary.attention_updated_at_ms = 1_700_000_002;
    pn.active_prompt = Some(prompt);
    pub_h.set_catalog(SyncNodeCatalog {
        workspaces: vec![ws],
        panels: vec![pn],
        machines: Vec::new(),
        pending_restart: None,
    });
}

fn publish_prompt_and_wait(pub_h: &SyncPublisher, term: &Terminal, sub: &SyncSubscriber, prompt: SyncActivePrompt) {
    let prompt_id = prompt.prompt_id.clone();
    publish_prompt_catalog(pub_h, term, prompt);
    wait_until("prompt visible", || {
        sub.board_summary().is_some_and(|b| {
            b.panels
                .iter()
                .any(|p| p.panel_id == "pa-1" && p.active_prompt_id == prompt_id)
        })
    });
}

fn send_prompt_and_wait(sub: &SyncSubscriber, mir: &mut Terminal, action: PromptAction, expected_output: &str) {
    let seq = sub
        .send_prompt_action("node-a", "pa-1", action)
        .expect("enqueue prompt action");
    wait_until("prompt delivered", || {
        status_of(&sub.input_records(), seq) == Some(InputOutcome::Delivered)
    });
    wait_until("prompt executed", || term_has(mir, expected_output));
}

fn verify_full_subscriber_utf8_input(hub: &HubHandle, dir: &Path) {
    let full_issued = hub
        .with_store(|s| s.issue_device("dev-full", "Laptop", DeviceRole::Full, "", unix_now_ms()))
        .expect("issue full");
    let mut full_cfg = SyncSubscriberConfig::new(
        &format!("ws://{}/sync", hub.local_addr()),
        SyncSubscriberAuth::bearer(&full_issued.bearer_token),
        dir.join("full-utf8-cache.sqlite"),
        "dev-full",
        "Laptop",
        DeviceRole::Full,
    );
    (full_cfg.ping_interval, full_cfg.silence_timeout, full_cfg.poll_interval) = (ms(250), ms(5_000), ms(15));
    (full_cfg.reconnect_min, full_cfg.reconnect_max) = (ms(40), ms(150));
    let mut sub_full = SyncSubscriber::start(full_cfg).expect("full sub");
    let mut full_mir = attach_new(&sub_full, "node-a", "pa-1");
    sub_full.set_visible_panels(vec![pref("node-a", "pa-1")]);
    wait_until("full online", || sub_full.is_online());
    full_mir.write_input("printf 'UTF8-ECHO:æøå-日本語-✓\\n'\n".as_bytes());
    wait_until("utf8 echoed", || term_has(&mut full_mir, "UTF8-ECHO:æøå-日本語-✓"));
    assert!(sub_full.shutdown(ms(2_000)));
}

#[test]
fn view_and_approve_role_denies_raw_bytes_and_delivers_all_prompt_decisions() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = new_hub(&tmp.path().join("hub-approve.sqlite"));
    let prompt_1 = SyncActivePrompt {
        prompt_id: "prompt-approve-1".into(),
        label: "Approve agent action?".into(),
        approve_bytes: b"printf 'ACTION-APPROVED\\n'\n".to_vec(),
        reject_bytes: b"printf 'ACTION-REJECTED\\n'\n".to_vec(),
    };
    let (mut pub_a, mut pty_a) = start_node(&hub, ("node-a", "pa-1", "APPROVE-BOOT"), Some(prompt_1));
    wait_until("prompt-1 published", || {
        hub.with_store(|s| {
            s.board_summary()
                .expect("summary")
                .panels
                .iter()
                .any(|p| p.panel_id == "pa-1" && p.active_prompt_id == "prompt-approve-1")
        })
    });

    let issued = hub
        .with_store(|s| s.issue_device("dev-sub", "Tablet", DeviceRole::ViewAndApprove, "", unix_now_ms()))
        .expect("issue");
    let cache_db = tmp.path().join("view-approve-cache.sqlite");
    let mut sub = start_sub(
        hub.local_addr(),
        (&issued.bearer_token, false),
        &cache_db,
        DeviceRole::ViewAndApprove,
    );
    assert_eq!(sub.role(), DeviceRole::ViewAndApprove);
    let mut mir = attach_new(&sub, "node-a", "pa-1");
    sub.set_visible_panels(vec![pref("node-a", "pa-1")]);
    wait_until("mirror boot", || term_has(&mut mir, "APPROVE-BOOT"));

    let raw_err = sub.enqueue_input(
        "node-a",
        "pa-1",
        ClientInputPayload::RawBytes(b"printf 'RAW-DENIED\\n'\n".to_vec()),
        10_000,
    );
    assert!(matches!(
        raw_err,
        Err(SyncError::Validation(ProtocolValidationError::RoleDenied))
    ));
    mir.write_input(b"printf 'RAW-MIRROR-DENIED\\n'\n");
    assert!(sub.last_input_error().is_some());

    let stale_seq = sub
        .send_prompt_action("node-a", "pa-1", PromptAction::approve("prompt-stale"))
        .expect("enqueue stale");
    wait_until("stale status", || {
        status_of(&sub.input_records(), stale_seq) == Some(InputOutcome::PromptStale)
    });

    send_prompt_and_wait(
        &sub,
        &mut mir,
        PromptAction::approve("prompt-approve-1"),
        "ACTION-APPROVED",
    );

    publish_prompt_and_wait(
        &pub_a,
        &pty_a,
        &sub,
        SyncActivePrompt {
            prompt_id: "prompt-reject-2".into(),
            label: "Approve agent action?".into(),
            approve_bytes: b"printf 'UNUSED-APPROVE\\n'\n".to_vec(),
            reject_bytes: b"printf 'ACTION-REJECTED\\n'\n".to_vec(),
        },
    );
    send_prompt_and_wait(
        &sub,
        &mut mir,
        PromptAction::reject("prompt-reject-2"),
        "ACTION-REJECTED",
    );

    publish_prompt_and_wait(
        &pub_a,
        &pty_a,
        &sub,
        SyncActivePrompt {
            prompt_id: "prompt-reply-3".into(),
            label: "Agent is waiting for your reply".into(),
            approve_bytes: b"y\r".to_vec(),
            reject_bytes: b"n\r".to_vec(),
        },
    );
    send_prompt_and_wait(
        &sub,
        &mut mir,
        PromptAction::reply_text("prompt-reply-3", "printf 'REPLY-DELIVERED-UTF8-æøå\\n'"),
        "REPLY-DELIVERED-UTF8-æøå",
    );
    assert!(!term_has(&mut mir, "RAW-DENIED") && !term_has(&mut mir, "RAW-MIRROR-DENIED"));

    verify_full_subscriber_utf8_input(&hub, tmp.path());

    assert!(sub.shutdown(ms(2_000)));
    pty_a.write_input(b"exit\n");
    assert!(pub_a.shutdown(ms(2_000)) && pty_a.shutdown_with_timeout(ms(2_000)));
}

#[test]
fn single_pairing_token_runs_publisher_and_subscriber_and_surfaces_connection_errors() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = new_hub(&tmp.path().join("hub.sqlite"));
    let url = format!("ws://{}/sync", hub.local_addr());

    assert_refused_subscriber_error(&url, &tmp.path().join("bad-sub.sqlite"));
    assert_legacy_full_token_has_no_publish_grant(&hub, &url, &tmp.path().join("legacy-sub.sqlite"));

    // Single-step pairing with node_id binds the token for both subscriber and publisher.
    let pair = hub
        .with_store(|s| s.create_pairing_code(DeviceRole::Full, "", 60_000, unix_now_ms()))
        .expect("pairing code");
    let mut sub_cfg = SyncSubscriberConfig::new(
        &url,
        SyncSubscriberAuth::pairing_code(&pair.pairing_code),
        tmp.path().join("home-sub.sqlite"),
        "dev-home",
        "Home Box",
        DeviceRole::Full,
    );
    sub_cfg.node_id = "home-box".into();
    (sub_cfg.ping_interval, sub_cfg.silence_timeout, sub_cfg.poll_interval) = (ms(250), ms(5_000), ms(15));
    (sub_cfg.reconnect_min, sub_cfg.reconnect_max) = (ms(40), ms(150));
    let mut sub = SyncSubscriber::start(sub_cfg).expect("start sub");
    wait_until("pair redeem and online", || {
        sub.is_online() && sub.redeemed_bearer_token().is_some() && sub.has_node_publish_grant() == Some(true)
    });
    assert!(sub.last_error().is_none());
    let redeemed = sub.redeemed_bearer_token().expect("redeemed");

    assert_refused_publisher_error(&url, &redeemed);

    // Same redeemed bearer token runs the publisher for home-box concurrently with the subscriber.
    let mut pub_cfg = SyncPublisherConfig::new(&url, &redeemed, "dev-home", "home-box", "Home Box");
    (pub_cfg.ping_interval, pub_cfg.silence_timeout, pub_cfg.poll_interval) = (ms(250), ms(5_000), ms(15));
    (pub_cfg.reconnect_min, pub_cfg.reconnect_max) = (ms(40), ms(150));
    let mut pub_h = SyncPublisher::start(pub_cfg).expect("start pub");
    let mut ws = SyncWorkspaceSummary::default();
    (ws.workspace_id, ws.name, ws.cwd) = ("ws-home".into(), "Work".into(), "/tmp".into());
    let pn = SyncPanelRegistration::new("p-home", "ws-home", "Shell", SyncPanelKind::Shell, None);
    pub_h.set_catalog(SyncNodeCatalog {
        workspaces: vec![ws],
        panels: vec![pn],
        machines: Vec::new(),
        pending_restart: None,
    });
    wait_until("publisher online and mirrored in board summary", || {
        pub_h.is_online()
            && pub_h.last_error().is_none()
            && sub.board_summary().is_some_and(|b| {
                b.nodes.iter().any(|n| n.node_id == "home-box" && n.online)
                    && b.panels
                        .iter()
                        .any(|p| p.node_id == "home-box" && p.panel_id == "p-home")
            })
    });
    assert!(pub_h.shutdown(ms(2_000)) && sub.shutdown(ms(2_000)));
    assert_reconnected_publish_grant(&url, &redeemed, &tmp.path().join("home-sub.sqlite"));
}

fn assert_reconnected_publish_grant(url: &str, redeemed: &str, db_path: &Path) {
    let mut cfg = SyncSubscriberConfig::new(
        url,
        SyncSubscriberAuth::bearer(redeemed),
        db_path.into(),
        "dev-home",
        "Home Box",
        DeviceRole::Full,
    );
    (cfg.reconnect_min, cfg.reconnect_max, cfg.poll_interval) = (ms(40), ms(120), ms(15));
    let mut sub_reconn = SyncSubscriber::start(cfg).expect("restart sub");
    wait_until("reconnected grant", || {
        sub_reconn.is_online() && sub_reconn.has_node_publish_grant() == Some(true)
    });
    assert!(sub_reconn.shutdown(ms(2_000)));
}

fn assert_legacy_full_token_has_no_publish_grant(hub: &HubHandle, url: &str, db_path: &Path) {
    let legacy_tok = hub
        .with_store(|s| s.issue_device("dev-legacy", "Legacy", DeviceRole::Full, "", unix_now_ms()))
        .expect("legacy token")
        .bearer_token;
    let mut cfg = SyncSubscriberConfig::new(
        url,
        SyncSubscriberAuth::bearer(&legacy_tok),
        db_path.into(),
        "dev-legacy",
        "Legacy",
        DeviceRole::Full,
    );
    (cfg.reconnect_min, cfg.reconnect_max, cfg.poll_interval) = (ms(40), ms(120), ms(15));
    let mut sub = SyncSubscriber::start(cfg).expect("legacy sub");
    wait_until("legacy sub online without publish grant", || {
        sub.is_online() && sub.has_node_publish_grant() == Some(false)
    });
    assert!(sub.last_error().is_none());
    assert!(sub.shutdown(ms(2_000)));
}

fn assert_refused_subscriber_error(url: &str, db_path: &Path) {
    let mut bad_sub_cfg = SyncSubscriberConfig::new(
        url,
        SyncSubscriberAuth::bearer("bad_token_0123456789abcdef012345"),
        db_path.into(),
        "dev-bad-sub",
        "Bad Sub",
        DeviceRole::Full,
    );
    (
        bad_sub_cfg.reconnect_min,
        bad_sub_cfg.reconnect_max,
        bad_sub_cfg.poll_interval,
    ) = (ms(40), ms(120), ms(15));
    let mut bad_sub = SyncSubscriber::start(bad_sub_cfg).expect("start bad sub");
    wait_until("bad sub error", || bad_sub.last_error().is_some());
    let sub_err = bad_sub.last_error().expect("sub err");
    assert!(
        sub_err.contains("401"),
        "expected 401 in subscriber error, got: {sub_err}"
    );
    assert!(!bad_sub.is_online());
    assert!(bad_sub.shutdown(ms(2_000)));
}

fn assert_refused_publisher_error(url: &str, redeemed: &str) {
    let mut wrong_pub_cfg = SyncPublisherConfig::new(url, redeemed, "dev-home", "wrong-node", "Wrong");
    (
        wrong_pub_cfg.reconnect_min,
        wrong_pub_cfg.reconnect_max,
        wrong_pub_cfg.poll_interval,
    ) = (ms(40), ms(120), ms(15));
    wrong_pub_cfg.stop_on_identity_mismatch = true;
    let mut wrong_pub = SyncPublisher::start(wrong_pub_cfg).expect("start wrong pub");
    wait_until("wrong pub error and clean stop", || {
        wrong_pub.last_error().is_some() && wrong_pub.is_finished()
    });
    let pub_err = wrong_pub.last_error().expect("pub err");
    assert!(
        pub_err.contains("identity_mismatch"),
        "expected identity_mismatch in publisher error, got: {pub_err}"
    );
    assert!(!wrong_pub.is_online());
    assert!(wrong_pub.shutdown(ms(2_000)));
}

#[test]
fn mirror_forwards_non_ascii_utf8_input_unchanged_to_source_pty_and_syncs_history_meter() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let capture_file = tmp.path().join("utf8-captured.txt");
    let hub = new_hub(&tmp.path().join("hub-utf8.sqlite"));

    let mut env = HashMap::new();
    env.insert("LANG".into(), "C.UTF-8".into());
    env.insert("LC_ALL".into(), "C.UTF-8".into());
    env.insert("UTF8_OUT".into(), capture_file.display().to_string());
    let sh = "stty -echo; printf 'UTF8-READY\\n'; IFS= read -r line; printf '%s' \"$line\" > \"$UTF8_OUT.tmp\" && mv \"$UTF8_OUT.tmp\" \"$UTF8_OUT\"; printf 'ECHO:%s\\n' \"$line\"; sleep 5";
    let mut pty = Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), sh.into()],
        cwd: None,
        rows: 8,
        cols: 80,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 24_000,
        window_id: 11,
        replay_bytes: Vec::new(),
        env,
        kitty_keyboard: false,
    })
    .expect("pty");

    let node_tok = hub
        .with_store(|st| {
            st.issue_device(
                "dev-utf8-node",
                "utf8-node",
                DeviceRole::Full,
                "utf8-node",
                unix_now_ms(),
            )
        })
        .expect("node tok")
        .bearer_token
        .to_string();
    let sub_tok = hub
        .with_store(|st| st.issue_device("dev-sub", "utf8-sub", DeviceRole::Full, "", unix_now_ms()))
        .expect("sub tok")
        .bearer_token
        .to_string();

    let url = format!("ws://{}/sync", hub.local_addr());
    let mut pub_cfg = SyncPublisherConfig::new(&url, &node_tok, "dev-utf8-node", "utf8-node", "UTF8 Node");
    (pub_cfg.ping_interval, pub_cfg.silence_timeout, pub_cfg.poll_interval) = (ms(250), ms(5_000), ms(15));
    (pub_cfg.reconnect_min, pub_cfg.reconnect_max) = (ms(40), ms(150));
    let mut pub_h = SyncPublisher::start(pub_cfg).expect("pub");

    let mut ws = SyncWorkspaceSummary::default();
    (ws.workspace_id, ws.name, ws.cwd) = ("ws-u".into(), "UTF8".into(), "/tmp".into());
    let pn = SyncPanelRegistration::new("p-utf8", "ws-u", "utf8", SyncPanelKind::Shell, Some(pty.sync_handle()));
    let mut cat = SyncNodeCatalog::default();
    (cat.workspaces, cat.panels) = (vec![ws], vec![pn]);
    pub_h.set_catalog(cat);

    let mut sub = start_sub(
        hub.local_addr(),
        (&sub_tok, false),
        &tmp.path().join("sub-utf8.sqlite"),
        DeviceRole::Full,
    );
    wait_until("utf8 board summary", || {
        sub.board_summary().is_some_and(|b| {
            b.panels
                .iter()
                .any(|p| p.panel_id == "p-utf8" && p.scrollback_limit == 24_000)
        })
    });

    let (mut mirror, mirror_h) = Terminal::spawn_synced_mirror(8, 80, 24_000);
    sub.attach_mirror("utf8-node", "p-utf8", &mirror_h);
    sub.set_visible_panels(vec![pref("utf8-node", "p-utf8")]);
    wait_until("utf8 ready on mirror", || term_has(&mut mirror, "UTF8-READY"));
    assert_eq!(mirror.history_meter_counts().1, 24_000);

    let sample = "æøå ÆØÅ → 日本語 한글";
    let input = format!("{sample}\n");
    mirror.write_input(input.as_bytes());
    wait_until("utf8 echoed back to mirror", || term_has(&mut mirror, sample));
    wait_until("utf8 captured file written", || capture_file.exists());
    let captured = std::fs::read(&capture_file).expect("read captured utf8");
    assert_eq!(captured, sample.as_bytes());

    assert!(sub.shutdown(ms(2_000)));
    assert!(pub_h.shutdown(ms(2_000)));
    pty.write_input(b"\x03");
    assert!(pty.shutdown_with_timeout(ms(2_000)));
}

#[test]
fn short_pairing_code_and_pairing_link_redeem_via_subscriber() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = new_hub(&tmp.path().join("hub-short.sqlite"));
    let addr = hub.local_addr();
    let url = format!("ws://{addr}/sync");

    let pair1 = hub
        .with_store(|s| s.create_pairing_code(DeviceRole::Full, "", 0, unix_now_ms()))
        .expect("pair1");
    let lower_no_hyphen = pair1.pairing_code.replace('-', "").to_ascii_lowercase();
    assert_eq!(lower_no_hyphen.len(), 8);

    // BearerToken still enforces >= 16 bytes, rejecting short pairing codes.
    let bad_bearer_cfg = SyncSubscriberConfig::new(
        &url,
        SyncSubscriberAuth::bearer(&lower_no_hyphen),
        tmp.path().join("bad-bearer.sqlite"),
        "dev-short-bad",
        "Short Bad",
        DeviceRole::Full,
    );
    assert!(bad_bearer_cfg.validate().is_err());

    // PairingCode accepts lowercase hyphenless short codes and redeems via SyncSubscriber.
    let mut sub1 = start_sub(
        addr,
        (&lower_no_hyphen, true),
        &tmp.path().join("sub-short-1.sqlite"),
        DeviceRole::Full,
    );
    wait_until("short code redeem", || {
        sub1.is_online() && sub1.redeemed_bearer_token().is_some()
    });
    assert!(sub1.shutdown(ms(2_000)));

    // Reusing the single-use short code via SyncSubscriber surfaces HTTP 401.
    let mut replay_sub = start_sub(
        addr,
        (&pair1.pairing_code, true),
        &tmp.path().join("sub-replay.sqlite"),
        DeviceRole::Full,
    );
    wait_until("replay 401", || replay_sub.last_error().is_some());
    assert!(replay_sub.last_error().expect("err").contains("401"));
    assert!(replay_sub.shutdown(ms(2_000)));

    // Pairing link roundtrips into hub_url + code and redeems via SyncSubscriber.
    let pair2 = hub
        .with_store(|s| s.create_pairing_code(DeviceRole::ViewAndApprove, "", 0, unix_now_ms()))
        .expect("pair2");
    let raw_link = format!(
        "horizon://pair?home=127.0.0.1:{}&code={}",
        addr.port(),
        pair2.pairing_code.replace('-', "").to_ascii_lowercase()
    );
    let ParsedPairingInput::Link(link) = parse_pairing_input(&raw_link).expect("parse link") else {
        panic!("expected Link variant");
    };
    let mut link_cfg = SyncSubscriberConfig::new(
        &link.ws_hub_url(DEFAULT_HUB_PORT),
        SyncSubscriberAuth::pairing_code(&link.normalized_code()),
        tmp.path().join("sub-link.sqlite"),
        "dev-from-link",
        "Link Viewer",
        DeviceRole::ViewAndApprove,
    );
    (link_cfg.reconnect_min, link_cfg.reconnect_max, link_cfg.poll_interval) = (ms(40), ms(120), ms(15));
    let mut link_sub = SyncSubscriber::start(link_cfg).expect("start link sub");
    wait_until("link sub online", || {
        link_sub.is_online() && link_sub.redeemed_bearer_token().is_some()
    });
    assert!(link_sub.shutdown(ms(2_000)));
}

fn start_sub_with_adopt(
    addr: SocketAddr,
    auth: SyncSubscriberAuth,
    db: &Path,
    device_id: &str,
    role: DeviceRole,
    adopt_granted_role: bool,
) -> SyncSubscriber {
    let mut cfg = SyncSubscriberConfig::new(&format!("ws://{addr}/sync"), auth, db.into(), device_id, "Away", role);
    cfg.adopt_granted_role = adopt_granted_role;
    (cfg.ping_interval, cfg.silence_timeout, cfg.poll_interval) = (ms(250), ms(5_000), ms(15));
    (cfg.reconnect_min, cfg.reconnect_max, cfg.initial_catchup_lines) = (ms(40), ms(150), 10);
    SyncSubscriber::start(cfg).expect("start sub")
}

fn assert_adopted_full_and_explicit_modes(hub: &HubHandle, dir: &Path, redeemed_va: &str) {
    let addr = hub.local_addr();

    // Bearer reconnect with adopt_granted_role: true still adopts ViewAndApprove.
    let mut sub_reconn = start_sub_with_adopt(
        addr,
        SyncSubscriberAuth::bearer(redeemed_va),
        &dir.join("sub-adopt-va-reconn.sqlite"),
        "dev-adopt-va",
        DeviceRole::Full,
        true,
    );
    wait_until("adopted bearer reconnect", || {
        sub_reconn.is_online() && sub_reconn.granted_role() == Some(DeviceRole::ViewAndApprove)
    });
    assert_eq!(sub_reconn.role(), DeviceRole::ViewAndApprove);
    assert!(sub_reconn.shutdown(ms(2_000)));

    // adopt_granted_role: true upgrades from configured ViewAndApprove to granted Full.
    let pair_full = hub
        .with_store(|s| s.create_pairing_code(DeviceRole::Full, "", 60_000, unix_now_ms()))
        .expect("pair full");
    let mut sub_full = start_sub_with_adopt(
        addr,
        SyncSubscriberAuth::pairing_code(&pair_full.pairing_code),
        &dir.join("sub-adopt-full.sqlite"),
        "dev-adopt-full",
        DeviceRole::ViewAndApprove,
        true,
    );
    wait_until("adopted full online", || {
        sub_full.is_online() && sub_full.granted_role() == Some(DeviceRole::Full)
    });
    assert_eq!(sub_full.role(), DeviceRole::Full);
    let mut mir_full = attach_new(&sub_full, "node-a", "pa-1");
    sub_full.set_visible_panels(vec![pref("node-a", "pa-1")]);
    mir_full.write_input(b"printf 'ADOPT-FULL-OK\\n'\n");
    wait_until("adopted full raw input executed", || {
        term_has(&mut mir_full, "ADOPT-FULL-OK")
    });
    assert!(sub_full.shutdown(ms(2_000)));

    // adopt_granted_role: false preserves explicit role checks (mismatch fails Hello; match connects).
    let mut sub_mismatch = start_sub_with_adopt(
        addr,
        SyncSubscriberAuth::bearer(redeemed_va),
        &dir.join("sub-explicit-mismatch.sqlite"),
        "dev-adopt-va",
        DeviceRole::Full,
        false,
    );
    wait_until("explicit role mismatch error", || sub_mismatch.last_error().is_some());
    let mismatch_err = sub_mismatch.last_error().expect("mismatch err");
    assert!(
        mismatch_err.contains("identity_mismatch"),
        "expected identity_mismatch, got: {mismatch_err}"
    );
    assert!(!sub_mismatch.is_online());
    assert_eq!(sub_mismatch.granted_role(), None);
    assert_eq!(sub_mismatch.role(), DeviceRole::Full);
    assert!(sub_mismatch.shutdown(ms(2_000)));

    let mut sub_match = start_sub_with_adopt(
        addr,
        SyncSubscriberAuth::bearer(redeemed_va),
        &dir.join("sub-explicit-match.sqlite"),
        "dev-adopt-va",
        DeviceRole::ViewAndApprove,
        false,
    );
    wait_until("explicit matching role online", || {
        sub_match.is_online() && sub_match.granted_role() == Some(DeviceRole::ViewAndApprove)
    });
    assert_eq!(sub_match.role(), DeviceRole::ViewAndApprove);
    assert!(sub_match.shutdown(ms(2_000)));
}

#[test]
fn adopt_granted_role_adopts_hub_role_before_hello_and_explicit_mode_keeps_strict_role() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = new_hub(&tmp.path().join("hub-adopt.sqlite"));
    let prompt = SyncActivePrompt {
        prompt_id: "prompt-adopt-1".into(),
        label: "Approve command?".into(),
        approve_bytes: b"printf 'ADOPT-APPROVED\\n'\n".to_vec(),
        reject_bytes: b"printf 'ADOPT-REJECTED\\n'\n".to_vec(),
    };
    let (mut pub_a, mut pty_a) = start_node(&hub, ("node-a", "pa-1", "ADOPT-BOOT"), Some(prompt));
    wait_until("adopt prompt published", || {
        hub.with_store(|s| {
            s.board_summary()
                .expect("summary")
                .panels
                .iter()
                .any(|p| p.panel_id == "pa-1" && p.active_prompt_id == "prompt-adopt-1")
        })
    });

    // adopt_granted_role: true adopts ViewAndApprove from HTTP 101 before Hello despite initial Full config.
    let pair_va = hub
        .with_store(|s| s.create_pairing_code(DeviceRole::ViewAndApprove, "", 60_000, unix_now_ms()))
        .expect("pair va");
    let mut sub_va = start_sub_with_adopt(
        hub.local_addr(),
        SyncSubscriberAuth::pairing_code(&pair_va.pairing_code),
        &tmp.path().join("sub-adopt-va.sqlite"),
        "dev-adopt-va",
        DeviceRole::Full,
        true,
    );
    wait_until("adopted view_and_approve online", || {
        sub_va.is_online()
            && sub_va.redeemed_bearer_token().is_some()
            && sub_va.granted_role() == Some(DeviceRole::ViewAndApprove)
    });
    assert_eq!(sub_va.role(), DeviceRole::ViewAndApprove);
    let redeemed_va = sub_va.redeemed_bearer_token().expect("redeemed va").to_string();

    let mut mir_va = attach_new(&sub_va, "node-a", "pa-1");
    sub_va.set_visible_panels(vec![pref("node-a", "pa-1")]);
    wait_until("adopted va boot visible", || term_has(&mut mir_va, "ADOPT-BOOT"));

    let raw_err = sub_va.enqueue_input(
        "node-a",
        "pa-1",
        ClientInputPayload::RawBytes(b"printf 'ADOPT-RAW-DENIED\\n'\n".to_vec()),
        10_000,
    );
    assert!(matches!(
        raw_err,
        Err(SyncError::Validation(ProtocolValidationError::RoleDenied))
    ));
    mir_va.write_input(b"printf 'ADOPT-MIRROR-DENIED\\n'\n");
    assert!(sub_va.last_input_error().is_some());

    send_prompt_and_wait(
        &sub_va,
        &mut mir_va,
        PromptAction::approve("prompt-adopt-1"),
        "ADOPT-APPROVED",
    );
    assert!(!term_has(&mut mir_va, "ADOPT-RAW-DENIED") && !term_has(&mut mir_va, "ADOPT-MIRROR-DENIED"));
    assert!(sub_va.shutdown(ms(2_000)));

    assert_adopted_full_and_explicit_modes(&hub, tmp.path(), &redeemed_va);

    pty_a.write_input(b"exit\n");
    assert!(pub_a.shutdown(ms(2_000)) && pty_a.shutdown_with_timeout(ms(2_000)));
}

#[test]
fn transient_503_upgrade_error_retries_and_reconnects_valid_bearer_token() {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};

    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = new_hub(&tmp.path().join("hub-503.sqlite"));
    let issued = hub
        .with_store(|s| s.issue_device("dev-503", "Laptop 503", DeviceRole::Full, "", unix_now_ms()))
        .expect("issue device");

    let proxy = TcpListener::bind("127.0.0.1:0").expect("bind proxy");
    let proxy_addr = proxy.local_addr().expect("proxy addr");
    let hub_addr = hub.local_addr();
    let proxy_thread = std::thread::spawn(move || {
        // Attempt 1: answer HTTP 503 simulating a transient hub store/IO failure.
        if let Ok((mut s1, _)) = proxy.accept() {
            let mut req = [0u8; 2048];
            let _ = s1.read(&mut req);
            let _ = s1.write_all(
                b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 27\r\nConnection: close\r\n\r\nhub temporarily unavailable",
            );
            let _ = s1.flush();
        }
        // Attempt 2: transparently tunnel the WebSocket connection to the real hub.
        if let Ok((client, _)) = proxy.accept()
            && let Ok(server) = TcpStream::connect(hub_addr)
            && let (Ok(mut c_rd), Ok(mut s_wr)) = (client.try_clone(), server.try_clone())
        {
            let mut s_rd = server;
            let mut c_wr = client;
            let t1 = std::thread::spawn(move || {
                let _ = std::io::copy(&mut c_rd, &mut s_wr);
            });
            let _ = std::io::copy(&mut s_rd, &mut c_wr);
            let _ = t1.join();
        }
    });

    let url = format!("ws://{proxy_addr}/sync");
    let mut cfg = SyncSubscriberConfig::new(
        &url,
        SyncSubscriberAuth::bearer(issued.bearer_token.as_str()),
        tmp.path().join("sub-503.sqlite"),
        "dev-503",
        "Laptop 503",
        DeviceRole::Full,
    );
    (cfg.ping_interval, cfg.silence_timeout, cfg.poll_interval) = (ms(250), ms(5_000), ms(15));
    (cfg.reconnect_min, cfg.reconnect_max) = (ms(40), ms(120));
    let mut sub = SyncSubscriber::start(cfg).expect("start sub");
    wait_until("subscriber recovers from transient 503", || sub.is_online());
    assert_ne!(
        sub.last_failure(),
        Some(horizon_core::sync::SyncConnectionFailure::RemovedDevice)
    );
    assert!(sub.shutdown(ms(2_000)));
    let _ = proxy_thread.join();
}
