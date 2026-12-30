use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use horizon_core::browser::{BrowserPanelState, FrameSlot};
use horizon_core::sync::{
    SyncAttention, SyncBrowserFrameFormat, SyncBrowserHandle, SyncBrowserPanelMeta, SyncBrowserWatchTarget,
    SyncDeviceFrameFormat, SyncDeviceHandle, SyncDevicePanelMeta, SyncDeviceWatchTarget, SyncInputRecord,
    SyncNodeCatalog, SyncPanelKind, SyncPanelRegistration, SyncPublisher, SyncPublisherConfig, SyncSubscriber,
    SyncSubscriberAuth, SyncSubscriberConfig, SyncWorkspaceSummary,
};
use horizon_core::{DeviceFrameSlot, DevicePanelState, DeviceSessionBridge, Terminal, TerminalSpawnOptions};
use horizon_hub::{HubConfig, HubHandle, start_hub, unix_now_ms};
use horizon_netsim::{GapSchedule, LinkProxy, ProfileName, ProxyConfig};
use horizon_sync_protocol::{
    ClientInputPayload, DeviceRole, InputOutcome, PanelMirrorState, PanelRef, RetentionPolicy,
};

const fn ms(val: u64) -> Duration {
    Duration::from_millis(val)
}

fn start_blackout_proxy(target: SocketAddr, seed: u64) -> LinkProxy {
    // Periodic automatic gaps are disabled here because the qualification tests
    // drive explicit 5 s blackouts and mid-flight socket severs deterministically.
    let cfg = ProxyConfig::for_target(target, ProfileName::Blackout.profile())
        .with_seed(seed)
        .with_gap(None);
    LinkProxy::start(cfg).expect("start blackout link proxy")
}

fn spawn_pty_node(addr: SocketAddr, tok: &str, nid: &str, pid: &str) -> (SyncPublisher, Terminal) {
    let sh = format!("stty -echo; printf 'BOOT-{nid}\\n'; while IFS= read -r c; do eval \"$c\"; done");
    let term = Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), sh],
        cwd: None,
        rows: 12,
        cols: 72,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 400,
        window_id: 11,
        replay_bytes: Vec::new(),
        env: HashMap::new(),
        kitty_keyboard: false,
    })
    .expect("spawn pty");
    let (dev, wid) = (format!("dev-{nid}"), format!("ws-{nid}"));
    let mut cfg = SyncPublisherConfig::new(&format!("ws://{addr}/sync"), tok, &dev, nid, nid);
    (cfg.ping_interval, cfg.silence_timeout, cfg.poll_interval) = (ms(400), ms(8_000), ms(15));
    (cfg.reconnect_min, cfg.reconnect_max) = (ms(35), ms(110));
    let pub_h = SyncPublisher::start(cfg).expect("start publisher");
    let mut ws = SyncWorkspaceSummary::default();
    (ws.workspace_id, ws.name, ws.cwd) = (wid.clone(), nid.into(), "/tmp".into());
    let mut pn = SyncPanelRegistration::new(pid, &wid, pid, SyncPanelKind::Shell, Some(term.sync_handle()));
    pn.summary.attention = SyncAttention::Working as i32;
    pub_h.set_catalog(SyncNodeCatalog {
        workspaces: vec![ws],
        panels: vec![pn],
        machines: Vec::new(),
        pending_restart: None,
        desktops: Vec::new(),
    });
    (pub_h, term)
}

fn start_subscriber(addr: SocketAddr, code: &str, db: &Path) -> SyncSubscriber {
    let auth = SyncSubscriberAuth::pairing_code(code);
    let url = format!("ws://{addr}/sync");
    let mut cfg = SyncSubscriberConfig::new(&url, auth, db.into(), "dev-qual", "QualViewer", DeviceRole::Full);
    (cfg.ping_interval, cfg.silence_timeout, cfg.poll_interval) = (ms(400), ms(8_000), ms(15));
    (cfg.reconnect_min, cfg.reconnect_max, cfg.initial_catchup_lines) = (ms(35), ms(110), 256);
    cfg.retention = RetentionPolicy::new(500, 131_072);
    SyncSubscriber::start(cfg).expect("start subscriber")
}

fn attach_mirror(sub: &SyncSubscriber, nid: &str, pid: &str) -> Terminal {
    let (term, handle) = Terminal::spawn_synced_mirror(12, 72, 400);
    sub.attach_mirror(nid, pid, &handle);
    term
}

fn pref(nid: &str, pid: &str) -> PanelRef {
    PanelRef {
        node_id: nid.into(),
        panel_id: pid.into(),
    }
}

fn mirror_count(m: &PanelMirrorState, needle: &str) -> usize {
    let scr = m.screen().into_iter().flat_map(|s| &s.lines);
    m.scrollback().iter().chain(scr).filter(|l| l.contains(needle)).count()
}

fn term_count(term: &mut Terminal, needle: &str) -> usize {
    let _ = term.process_events();
    term.full_text_lines(450)
        .0
        .iter()
        .filter(|l| l.contains(needle))
        .count()
}

fn wait_until(timeout: Duration, desc: &str, mut pred: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !pred() {
        assert!(Instant::now() < deadline, "timed out waiting for {desc}");
        sleep(ms(12));
    }
}

fn outcome_of(records: &[SyncInputRecord], seq: u64) -> Option<InputOutcome> {
    records.iter().find(|r| r.input_seq == seq).and_then(|r| r.outcome)
}

fn mirror_ready(sub: &SyncSubscriber, nid: &str, pid: &str, needles: &[&str]) -> bool {
    sub.panel_mirror(nid, pid)
        .is_some_and(|m| m.needs_catch_up().is_none() && needles.iter().all(|s| mirror_count(&m, s) == 1))
}

fn hub_tails(hub: &HubHandle) -> (bool, u64, u64) {
    hub.with_store(|s| {
        let b = s.board_summary().expect("board_summary");
        let two_on = b.nodes.len() == 2 && b.nodes.iter().all(|n| n.online);
        let ta = b
            .panels
            .iter()
            .find(|p| p.panel_id == "pa-1")
            .map_or(0, |p| p.tail_line_no);
        let tb = b
            .panels
            .iter()
            .find(|p| p.panel_id == "pb-1")
            .map_or(0, |p| p.tail_line_no);
        (two_on, ta, tb)
    })
}

fn issue_qualification_creds(hub: &HubHandle) -> (String, String, String) {
    hub.with_store(|s| {
        let now = unix_now_ms();
        let a = s.issue_device("dev-node-a", "node-a", DeviceRole::Full, "node-a", now)?;
        let b = s.issue_device("dev-node-b", "node-b", DeviceRole::Full, "node-b", now)?;
        let c = s.create_pairing_code(DeviceRole::Full, "", 120_000, now)?;
        Ok::<_, horizon_hub::HubError>((
            a.bearer_token.to_string(),
            b.bearer_token.to_string(),
            c.pairing_code.to_string(),
        ))
    })
    .expect("credentials")
}

#[test]
fn two_node_pty_qualification_under_300ms_rtt_2pct_stall_and_5s_blackout() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    (hub_cfg.ping_interval, hub_cfg.silence_timeout, hub_cfg.flush_interval) = (ms(400), ms(8_000), ms(15));
    hub_cfg.retention = RetentionPolicy::new(500, 131_072);
    let hub: HubHandle = start_hub(&hub_cfg).expect("start hub");

    // Blackout profile: 150ms +- 20ms one-way delay in each direction = 300ms RTT, plus 2% RTO stall.
    let pub_proxy = start_blackout_proxy(hub.local_addr(), 11);
    let sub_proxy = start_blackout_proxy(hub.local_addr(), 22);
    let (tok_a, tok_b, code) = issue_qualification_creds(&hub);

    let (mut pub_a, mut pty_a) = spawn_pty_node(pub_proxy.local_addr(), &tok_a, "node-a", "pa-1");
    let (mut pub_b, mut pty_b) = spawn_pty_node(pub_proxy.local_addr(), &tok_b, "node-b", "pb-1");
    let mut sub = start_subscriber(sub_proxy.local_addr(), &code, &tmp.path().join("sub-cache.sqlite"));
    let (mut mir_a, mut mir_b) = (
        attach_mirror(&sub, "node-a", "pa-1"),
        attach_mirror(&sub, "node-b", "pb-1"),
    );
    sub.set_visible_panels(vec![pref("node-a", "pa-1"), pref("node-b", "pb-1")]);

    wait_until(ms(6_000), "initial pairing and 2-node board over 300ms RTT", || {
        sub.redeemed_bearer_token().is_some()
            && sub
                .board_summary()
                .is_some_and(|b| b.nodes.len() == 2 && b.nodes.iter().all(|n| n.online))
    });

    pty_a.write_input(b"i=0;while [ $i -lt 20 ];do printf '\\033[32ma-live-%02d\\033[0m\\n' $i;i=$((i+1));done\n");
    pty_b.write_input(b"i=0;while [ $i -lt 10 ];do printf '\\033[36mb-live-%02d\\033[0m\\n' $i;i=$((i+1));done\n");
    for k in 0..6 {
        mir_a.write_input(format!("printf 'KEY-LIVE-%02d\\n' {k}\n").as_bytes());
    }
    wait_until(ms(8_000), "steady-state 300ms RTT + 2% stall convergence", || {
        mirror_ready(&sub, "node-a", "pa-1", &["a-live-00", "a-live-19", "KEY-LIVE-05"])
            && mirror_ready(&sub, "node-b", "pb-1", &["b-live-00", "b-live-09"])
            && term_count(&mut mir_a, "KEY-LIVE-05") == 1
            && term_count(&mut mir_b, "b-live-09") == 1
    });
    let (_, pre_a, pre_b) = hub_tails(&hub);

    // Inject a full 5s subscriber link blackout plus mid-stream publisher sever while PTYs emit and user types.
    let blackout_t0 = Instant::now();
    pub_proxy.set_blackout(true);
    sub_proxy.set_blackout(true);
    wait_until(ms(3_000), "subscriber offline during blackout", || !sub.is_online());

    pty_a.write_input(b"i=20;while [ $i -lt 60 ];do printf '\\033[33ma-gap-%02d\\033[0m\\n' $i;i=$((i+1));done\n");
    pty_b.write_input(b"i=10;while [ $i -lt 25 ];do printf '\\033[35mb-gap-%02d\\033[0m\\n' $i;i=$((i+1));done\n");
    let exp_raw = ClientInputPayload::RawBytes(b"printf 'EXPIRED-NEVER\\n'\n".to_vec());
    let exp_seq = sub.enqueue_input("node-a", "pa-1", exp_raw, 90).expect("short ttl");
    for k in 0..8 {
        mir_a.write_input(format!("printf 'KEY-GAP-A-%02d\\n' {k}\n").as_bytes());
    }
    for k in 0..4 {
        mir_b.write_input(format!("printf 'KEY-GAP-B-%02d\\n' {k}\n").as_bytes());
    }

    sleep(ms(2_500));
    pub_proxy.set_blackout(false);
    wait_until(ms(6_000), "publishers flush gap scrollback to hub", || {
        let (two_on, ta, tb) = hub_tails(&hub);
        two_on && ta >= pre_a + 38 && tb >= pre_b + 14
    });
    let rem = ms(5_000).saturating_sub(blackout_t0.elapsed());
    if !rem.is_zero() {
        sleep(rem);
    }
    assert!(blackout_t0.elapsed() >= ms(5_000) && !sub.is_online());
    assert_eq!(outcome_of(&sub.input_records(), exp_seq), Some(InputOutcome::Expired));

    // Lift subscriber blackout with 300ms RTT still active (stalls disabled on the catch-up turn for determinism).
    sub_proxy.set_stalls_enabled(false);
    sub_proxy.set_blackout(false);
    wait_until(ms(15_000), "subscriber reconnect over 300ms RTT", || sub.is_online());
    let online_at = Instant::now();
    wait_until(ms(10_000), "post-blackout scrollback & screen catch-up", || {
        mirror_ready(&sub, "node-a", "pa-1", &["a-gap-20", "a-gap-59"])
            && mirror_ready(&sub, "node-b", "pb-1", &["b-gap-10", "b-gap-24"])
            && term_count(&mut mir_a, "a-gap-59") == 1
            && term_count(&mut mir_b, "b-gap-24") == 1
    });
    let catchup_elapsed = online_at.elapsed();
    assert!(
        catchup_elapsed < Duration::from_secs(1),
        "expected catch-up < 1s after reconnect, took {catchup_elapsed:?}"
    );

    // Re-enable 2% stall and sever once during keystroke status flight to verify deduplication.
    sub_proxy.set_stalls_enabled(true);
    wait_until(ms(8_000), "all queued offline keystrokes delivered", || {
        mirror_ready(&sub, "node-a", "pa-1", &["a-gap-20", "KEY-GAP-A-00", "KEY-GAP-A-07"])
            && mirror_ready(&sub, "node-b", "pb-1", &["b-gap-10", "KEY-GAP-B-00", "KEY-GAP-B-03"])
    });
    sub_proxy.sever_once();
    mir_a.write_input(b"printf 'POST-FLAP-OK\\n'\n");
    wait_until(ms(8_000), "post-flap keystroke and full catch-up", || {
        term_count(&mut mir_a, "POST-FLAP-OK") == 1
            && mirror_ready(&sub, "node-a", "pa-1", &["a-gap-20", "KEY-GAP-A-07", "POST-FLAP-OK"])
            && mirror_ready(&sub, "node-b", "pb-1", &["b-gap-10", "KEY-GAP-B-03"])
    });

    assert_exact_convergence(&sub, &mut pty_a, &mut pty_b);
    pty_a.write_input(b"exit\n");
    pty_b.write_input(b"exit\n");
    assert!(sub.shutdown(ms(2_000)) && pub_a.shutdown(ms(2_000)) && pub_b.shutdown(ms(2_000)));
    assert!(pty_a.shutdown_with_timeout(ms(2_000)) && pty_b.shutdown_with_timeout(ms(2_000)));
}

fn assert_exact_convergence(sub: &SyncSubscriber, pty_a: &mut Terminal, pty_b: &mut Terminal) {
    let ma = sub.panel_mirror("node-a", "pa-1").expect("mirror a");
    let mb = sub.panel_mirror("node-b", "pb-1").expect("mirror b");
    for i in 0..20 {
        assert_eq!(mirror_count(&ma, &format!("a-live-{i:02}")), 1);
    }
    for i in 20..60 {
        assert_eq!(mirror_count(&ma, &format!("a-gap-{i:02}")), 1);
    }
    for i in 0..10 {
        assert_eq!(mirror_count(&mb, &format!("b-live-{i:02}")), 1);
    }
    for i in 10..25 {
        assert_eq!(mirror_count(&mb, &format!("b-gap-{i:02}")), 1);
    }
    for k in 0..6 {
        assert_eq!(mirror_count(&ma, &format!("KEY-LIVE-{k:02}")), 1);
        assert_eq!(term_count(pty_a, &format!("KEY-LIVE-{k:02}")), 1);
    }
    for k in 0..8 {
        assert_eq!(mirror_count(&ma, &format!("KEY-GAP-A-{k:02}")), 1);
        assert_eq!(term_count(pty_a, &format!("KEY-GAP-A-{k:02}")), 1);
    }
    for k in 0..4 {
        assert_eq!(mirror_count(&mb, &format!("KEY-GAP-B-{k:02}")), 1);
        assert_eq!(term_count(pty_b, &format!("KEY-GAP-B-{k:02}")), 1);
    }
    assert_eq!(mirror_count(&ma, "EXPIRED-NEVER"), 0);
    assert_eq!(term_count(pty_a, "EXPIRED-NEVER"), 0);
    assert!(ma.needs_catch_up().is_none() && mb.needs_catch_up().is_none());
}

#[test]
#[ignore = "driven by scripts/qualify-sync-netem.sh inside Linux ip netns + tc netem"]
fn external_hub_netem_qualification_harness() {
    let addr: SocketAddr = std::env::var("HORIZON_SYNC_QUALIFY_HUB_ADDR")
        .expect("HORIZON_SYNC_QUALIFY_HUB_ADDR")
        .parse()
        .expect("valid hub socket addr");
    let tok_a = std::env::var("HORIZON_SYNC_QUALIFY_TOKEN_A").expect("HORIZON_SYNC_QUALIFY_TOKEN_A");
    let tok_b = std::env::var("HORIZON_SYNC_QUALIFY_TOKEN_B").expect("HORIZON_SYNC_QUALIFY_TOKEN_B");
    let code = std::env::var("HORIZON_SYNC_QUALIFY_PAIRING_CODE").expect("HORIZON_SYNC_QUALIFY_PAIRING_CODE");
    let duration_secs: u64 = std::env::var("HORIZON_SYNC_QUALIFY_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(40);

    let tmp = tempfile::tempdir().expect("tempdir");
    let (mut pub_a, mut pty_a) = spawn_pty_node(addr, &tok_a, "node-a", "pa-1");
    let (mut pub_b, mut pty_b) = spawn_pty_node(addr, &tok_b, "node-b", "pb-1");
    let mut sub = start_subscriber(addr, &code, &tmp.path().join("netem-cache.sqlite"));
    let (mut mir_a, mut mir_b) = (
        attach_mirror(&sub, "node-a", "pa-1"),
        attach_mirror(&sub, "node-b", "pb-1"),
    );
    sub.set_visible_panels(vec![pref("node-a", "pa-1"), pref("node-b", "pb-1")]);

    wait_until(ms(10_000), "netem initial pairing", || sub.is_online());
    let start = Instant::now();
    let mut step = 0usize;
    while start.elapsed() < Duration::from_secs(duration_secs) {
        pty_a.write_input(format!("printf 'NETEM-A-%03d\\n' {step}\n").as_bytes());
        pty_b.write_input(format!("printf 'NETEM-B-%03d\\n' {step}\n").as_bytes());
        mir_a.write_input(format!("printf 'NETEM-KEY-%03d\\n' {step}\n").as_bytes());
        step += 1;
        sleep(ms(500));
    }
    wait_until(ms(12_000), "netem final convergence", || sub.is_online());
    let last = step.saturating_sub(1);
    let last_a = format!("NETEM-A-{last:03}");
    let last_b = format!("NETEM-B-{last:03}");
    let last_k = format!("NETEM-KEY-{last:03}");
    wait_until(ms(10_000), "netem tail lines and scrollback catch-up", || {
        term_count(&mut mir_a, &last_a) == 1
            && term_count(&mut mir_b, &last_b) == 1
            && term_count(&mut mir_a, &last_k) == 1
            && mirror_ready(&sub, "node-a", "pa-1", &["NETEM-KEY-000", &last_k])
            && mirror_ready(&sub, "node-b", "pb-1", &["NETEM-B-000", &last_b])
    });
    let ma = sub.panel_mirror("node-a", "pa-1").expect("ma");
    for idx in 0..step {
        assert_eq!(mirror_count(&ma, &format!("NETEM-KEY-{idx:03}")), 1);
    }
    pty_a.write_input(b"exit\n");
    pty_b.write_input(b"exit\n");
    assert!(sub.shutdown(ms(2_000)) && pub_a.shutdown(ms(2_000)) && pub_b.shutdown(ms(2_000)));
    assert!(pty_a.shutdown_with_timeout(ms(2_000)) && pty_b.shutdown_with_timeout(ms(2_000)));
}

fn sqlite_footprint_bytes(path: &Path) -> u64 {
    let base = path.as_os_str().to_string_lossy();
    ["", "-wal", "-shm"]
        .iter()
        .map(|s| std::fs::metadata(format!("{base}{s}")).map_or(0, |m| m.len()))
        .sum()
}

fn solid_rgb(width: u32, height: u32, color: [u8; 3]) -> Vec<u8> {
    let pixels = (width as usize) * (height as usize);
    let mut rgb = Vec::with_capacity(pixels * 3);
    for _ in 0..pixels {
        rgb.extend_from_slice(&color);
    }
    rgb
}

fn spawn_pty_and_browser_node(addr: SocketAddr, tok: &str, nid: &str) -> (SyncPublisher, Terminal, Arc<FrameSlot>) {
    let sh = format!("stty -echo; printf 'BOOT-{nid}\\n'; while IFS= read -r c; do eval \"$c\"; done");
    let term = Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), sh],
        cwd: None,
        rows: 12,
        cols: 72,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 400,
        window_id: 11,
        replay_bytes: Vec::new(),
        env: HashMap::new(),
        kitty_keyboard: false,
    })
    .expect("spawn pty");
    let (dev, wid) = (format!("dev-{nid}"), format!("ws-{nid}"));
    let mut cfg = SyncPublisherConfig::new(&format!("ws://{addr}/sync"), tok, &dev, nid, nid);
    (cfg.ping_interval, cfg.silence_timeout, cfg.poll_interval) = (ms(400), ms(8_000), ms(15));
    (cfg.reconnect_min, cfg.reconnect_max) = (ms(35), ms(110));
    let pub_h = SyncPublisher::start(cfg).expect("start publisher");
    let mut ws = SyncWorkspaceSummary::default();
    (ws.workspace_id, ws.name, ws.cwd) = (wid.clone(), nid.into(), "/tmp".into());
    let mut pty_reg = SyncPanelRegistration::new("pa-1", &wid, "pa-1", SyncPanelKind::Shell, Some(term.sync_handle()));
    pty_reg.summary.attention = SyncAttention::Working as i32;
    let frame_slot = Arc::new(FrameSlot::new());
    let browser_handle = SyncBrowserHandle::new(Arc::clone(&frame_slot), Arc::new(|| true), Arc::new(|_| true));
    let browser_reg = SyncPanelRegistration::new_browser(
        "br-1",
        &wid,
        "Docs",
        SyncBrowserPanelMeta {
            url: "https://example.com/docs".into(),
            page_title: "Docs".into(),
            loading: false,
            viewport_width: 320,
            viewport_height: 180,
            can_go_back: false,
            can_go_forward: false,
            browser_host_ref: None,
            engine: 0,
            available_engines: Vec::new(),
            viewport_control: 0,
            handoff: None,
        },
        browser_handle,
    );
    pub_h.set_catalog(SyncNodeCatalog {
        workspaces: vec![ws],
        panels: vec![pty_reg, browser_reg],
        machines: Vec::new(),
        pending_restart: None,
        desktops: Vec::new(),
    });
    (pub_h, term, frame_slot)
}

fn slot_seq(slot: &FrameSlot) -> u64 {
    slot.latest().map_or(0, |f| f.seq)
}

fn start_synthetic_browser_feeder(src_slot: Arc<FrameSlot>) -> (Arc<AtomicBool>, std::thread::JoinHandle<()>) {
    let stop_feeder = Arc::new(AtomicBool::new(false));
    let feeder_stop = Arc::clone(&stop_feeder);
    let handle = std::thread::spawn(move || {
        let mut step = 1u8;
        while !feeder_stop.load(Ordering::Acquire) {
            let color = [step.wrapping_mul(37), 80, 200u8.wrapping_sub(step.wrapping_mul(19))];
            let _ = src_slot.store_rgb(320, 180, solid_rgb(320, 180, color));
            step = step.wrapping_add(1);
            sleep(ms(90));
        }
    });
    (stop_feeder, handle)
}

#[test]
fn browser_stream_with_pty_under_300ms_rtt_2pct_stall_and_5s_blackout() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (hub_db, sub_db) = (tmp.path().join("hub.sqlite"), tmp.path().join("sub-cache.sqlite"));
    let mut hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), hub_db.clone());
    (hub_cfg.ping_interval, hub_cfg.silence_timeout, hub_cfg.flush_interval) = (ms(400), ms(8_000), ms(15));
    hub_cfg.retention = RetentionPolicy::new(500, 131_072);
    let hub = start_hub(&hub_cfg).expect("start hub");

    let pub_proxy = start_blackout_proxy(hub.local_addr(), 33);
    let sub_proxy = start_blackout_proxy(hub.local_addr(), 44);
    let (tok_a, _, code) = issue_qualification_creds(&hub);

    let (mut pub_a, mut pty_a, src_slot) = spawn_pty_and_browser_node(pub_proxy.local_addr(), &tok_a, "node-a");
    let mut sub = start_subscriber(sub_proxy.local_addr(), &code, &sub_db);
    let mut mir_a = attach_mirror(&sub, "node-a", "pa-1");
    let (browser_mirror, browser_handle) = BrowserPanelState::synced_mirror("m-br-1", None, DeviceRole::Full);
    let mirror_slot = Arc::clone(&browser_mirror.frame_slot);
    sub.attach_browser_mirror("node-a", "br-1", &browser_handle);
    sub.set_visible_panels(vec![pref("node-a", "pa-1")]);
    sub.set_browser_watches(vec![SyncBrowserWatchTarget {
        node_id: "node-a".into(),
        panel_id: "br-1".into(),
        max_width: 320,
        max_height: 180,
        max_fps: 10,
        quality: 70,
        preferred_format: SyncBrowserFrameFormat::Jpeg as i32,
        key_frame_epoch: 0,
    }]);
    let (stop_feeder, feeder) = start_synthetic_browser_feeder(src_slot);

    wait_until(
        ms(15_000),
        "initial browser and pty mirror online over 300ms RTT",
        || sub.is_online() && slot_seq(&mirror_slot) >= 1,
    );
    pty_a.write_input(b"i=0;while [ $i -lt 10 ];do printf 'pty-live-%02d\\n' $i;i=$((i+1));done\n");
    wait_until(ms(15_000), "steady-state pty + browser convergence", || {
        mirror_ready(&sub, "node-a", "pa-1", &["pty-live-00", "pty-live-09"]) && slot_seq(&mirror_slot) >= 3
    });

    // Wait past one 300ms RTT so any trailing PTY snapshot/WAL flush settles before measuring
    // zero SQLite growth during browser frame streaming.
    sleep(ms(400));
    let hub_main_before = std::fs::metadata(&hub_db).map_or(0, |m| m.len());
    let board_rev_before = hub.with_store(|s| s.board_summary().expect("sum").board_rev);
    let sub_db_before = sqlite_footprint_bytes(&sub_db);
    let v_before = slot_seq(&mirror_slot);
    wait_until(ms(15_000), "browser frames stream without SQLite growth", || {
        slot_seq(&mirror_slot) >= v_before + 5
    });
    assert!(hub.browser_frame_cache_bytes() > 0);
    assert_eq!(std::fs::metadata(&hub_db).map_or(0, |m| m.len()), hub_main_before);
    assert_eq!(
        hub.with_store(|s| s.board_summary().expect("sum").board_rev),
        board_rev_before
    );
    assert_eq!(sqlite_footprint_bytes(&sub_db), sub_db_before);

    let pre_a = hub_tails(&hub).1;
    let blackout_t0 = Instant::now();
    sub_proxy.set_blackout(true);
    wait_until(ms(10_000), "subscriber offline during blackout", || !sub.is_online());
    pty_a.write_input(b"i=0;while [ $i -lt 20 ];do printf 'pty-gap-%02d\\n' $i;i=$((i+1));done\n");
    for k in 0..4 {
        mir_a.write_input(format!("printf 'KEY-BR-%02d\\n' {k}\n").as_bytes());
    }
    // Wait for the publisher to flush all 20 gap lines to the hub before ending the blackout,
    // so post-reconnect catch-up timing measures subscriber catch-up rather than publisher stalls.
    wait_until(ms(15_000), "publisher flushes gap lines to hub", || {
        hub_tails(&hub).1 >= pre_a + 19
    });
    let rem = ms(5_000).saturating_sub(blackout_t0.elapsed());
    if !rem.is_zero() {
        sleep(rem);
    }

    let v_pre_reconnect = slot_seq(&mirror_slot);
    sub_proxy.set_stalls_enabled(false);
    sub_proxy.set_blackout(false);
    wait_until(ms(15_000), "subscriber reconnect over 300ms RTT", || sub.is_online());
    let online_at = Instant::now();
    wait_until(ms(10_000), "terminal catch-up unaffected by browser frames", || {
        mirror_ready(&sub, "node-a", "pa-1", &["pty-gap-00", "pty-gap-19"]) && term_count(&mut mir_a, "pty-gap-19") == 1
    });
    assert!(
        online_at.elapsed() < Duration::from_secs(1),
        "expected terminal catch-up < 1s alongside browser streaming, took {:?}",
        online_at.elapsed()
    );
    wait_until(
        ms(15_000),
        "fresh browser frame and offline keystrokes delivered",
        || {
            slot_seq(&mirror_slot) > v_pre_reconnect
                && mirror_ready(&sub, "node-a", "pa-1", &["KEY-BR-00", "KEY-BR-03"])
                && term_count(&mut mir_a, "KEY-BR-03") == 1
        },
    );

    stop_feeder.store(true, Ordering::Release);
    let _ = feeder.join();
    sub.set_browser_watches(Vec::new());
    pty_a.write_input(b"exit\n");
    assert!(sub.shutdown(ms(2_000)) && pub_a.shutdown(ms(2_000)));
    assert!(pty_a.shutdown_with_timeout(ms(2_000)));
}

fn solid_rgba(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
    let pixels = (width as usize) * (height as usize);
    let mut rgba = Vec::with_capacity(pixels * 4);
    for _ in 0..pixels {
        rgba.extend_from_slice(&color);
    }
    rgba
}

fn device_slot_seq(slot: &DeviceFrameSlot) -> u64 {
    slot.latest().map_or(0, |f| f.seq)
}

fn spawn_pty_and_device_node(
    addr: SocketAddr,
    tok: &str,
    nid: &str,
) -> (SyncPublisher, Terminal, Arc<DeviceSessionBridge>) {
    let sh = format!("stty -echo; printf 'BOOT-{nid}\\n'; while IFS= read -r c; do eval \"$c\"; done");
    let term = Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), sh],
        cwd: None,
        rows: 12,
        cols: 72,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 400,
        window_id: 11,
        replay_bytes: Vec::new(),
        env: HashMap::new(),
        kitty_keyboard: false,
    })
    .expect("spawn pty");
    let (dev, wid) = (format!("dev-{nid}"), format!("ws-{nid}"));
    let mut cfg = SyncPublisherConfig::new(&format!("ws://{addr}/sync"), tok, &dev, nid, nid);
    (cfg.ping_interval, cfg.silence_timeout, cfg.poll_interval) = (ms(400), ms(8_000), ms(15));
    (cfg.reconnect_min, cfg.reconnect_max) = (ms(35), ms(110));
    let pub_h = SyncPublisher::start(cfg).expect("start publisher");
    let mut ws = SyncWorkspaceSummary::default();
    (ws.workspace_id, ws.name, ws.cwd) = (wid.clone(), nid.into(), "/tmp".into());
    let mut pty_reg = SyncPanelRegistration::new("pa-1", &wid, "pa-1", SyncPanelKind::Shell, Some(term.sync_handle()));
    pty_reg.summary.attention = SyncAttention::Working as i32;
    let bridge = Arc::new(DeviceSessionBridge::new());
    let dev_handle = SyncDeviceHandle::new(Arc::clone(&bridge), false);
    let dev_reg = SyncPanelRegistration::new_device(
        "dev-1",
        &wid,
        "Lab VNC",
        SyncDevicePanelMeta {
            framebuffer_width: 320,
            framebuffer_height: 180,
            connected: true,
            desktop_name: "Lab VNC".into(),
            desktop_control: false,
            view_only: false,
        },
        dev_handle,
    );
    pub_h.set_catalog(SyncNodeCatalog {
        workspaces: vec![ws],
        panels: vec![pty_reg, dev_reg],
        machines: Vec::new(),
        pending_restart: None,
        desktops: Vec::new(),
    });
    (pub_h, term, bridge)
}

fn start_synthetic_device_feeder(bridge: Arc<DeviceSessionBridge>) -> (Arc<AtomicBool>, std::thread::JoinHandle<()>) {
    let stop_feeder = Arc::new(AtomicBool::new(false));
    let feeder_stop = Arc::clone(&stop_feeder);
    let handle = std::thread::spawn(move || {
        let mut seq = 1u64;
        while !feeder_stop.load(Ordering::Acquire) {
            let step = (seq & 0xFF) as u8;
            let color = [
                step.wrapping_mul(29),
                110,
                220u8.wrapping_sub(step.wrapping_mul(17)),
                255,
            ];
            let _ = bridge.frame_slot().store_rgba(320, 180, solid_rgba(320, 180, color));
            seq = seq.saturating_add(1);
            sleep(ms(90));
        }
    });
    (stop_feeder, handle)
}

#[test]
fn device_stream_with_pty_under_300ms_rtt_2pct_stall_and_5s_blackout() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (hub_db, sub_db) = (tmp.path().join("hub.sqlite"), tmp.path().join("sub-cache.sqlite"));
    let mut hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), hub_db.clone());
    (hub_cfg.ping_interval, hub_cfg.silence_timeout, hub_cfg.flush_interval) = (ms(400), ms(8_000), ms(15));
    hub_cfg.retention = RetentionPolicy::new(500, 131_072);
    let hub = start_hub(&hub_cfg).expect("start hub");

    let pub_proxy = start_blackout_proxy(hub.local_addr(), 55);
    let sub_proxy = start_blackout_proxy(hub.local_addr(), 66);
    let (tok_a, _, code) = issue_qualification_creds(&hub);

    let (mut pub_a, mut pty_a, src_bridge) = spawn_pty_and_device_node(pub_proxy.local_addr(), &tok_a, "node-a");
    let mut sub = start_subscriber(sub_proxy.local_addr(), &code, &sub_db);
    let mut mir_a = attach_mirror(&sub, "node-a", "pa-1");
    let (dev_mirror, dev_handle) = DevicePanelState::synced_mirror(None, DeviceRole::Full);
    let mirror_slot = Arc::clone(dev_mirror.bridge().frame_slot());
    sub.register_device_mirror("node-a", "dev-1", &dev_handle);
    sub.set_visible_panels(vec![pref("node-a", "pa-1")]);
    sub.set_device_watches(vec![SyncDeviceWatchTarget {
        node_id: "node-a".into(),
        panel_id: "dev-1".into(),
        max_width: 320,
        max_height: 180,
        max_fps: 10,
        quality: 70,
        preferred_format: SyncDeviceFrameFormat::Jpeg as i32,
        key_frame_epoch: 0,
    }]);
    let (stop_feeder, feeder) = start_synthetic_device_feeder(src_bridge);

    wait_until(ms(6_000), "initial device and pty mirror online over 300ms RTT", || {
        sub.is_online() && sub.hub_supports_device_frames() && device_slot_seq(&mirror_slot) >= 1
    });
    pty_a.write_input(b"i=0;while [ $i -lt 10 ];do printf 'pty-dev-%02d\\n' $i;i=$((i+1));done\n");
    wait_until(ms(8_000), "steady-state pty + device convergence", || {
        mirror_ready(&sub, "node-a", "pa-1", &["pty-dev-00", "pty-dev-09"]) && device_slot_seq(&mirror_slot) >= 3
    });

    sleep(ms(400));
    let hub_main_before = std::fs::metadata(&hub_db).map_or(0, |m| m.len());
    let board_rev_before = hub.with_store(|s| s.board_summary().expect("sum").board_rev);
    let sub_db_before = sqlite_footprint_bytes(&sub_db);
    let v_before = device_slot_seq(&mirror_slot);
    wait_until(ms(15_000), "device frames stream without SQLite growth", || {
        device_slot_seq(&mirror_slot) >= v_before + 5
    });
    assert!(hub.device_frame_cache_bytes() > 0);
    assert_eq!(std::fs::metadata(&hub_db).map_or(0, |m| m.len()), hub_main_before);
    assert_eq!(
        hub.with_store(|s| s.board_summary().expect("sum").board_rev),
        board_rev_before
    );
    assert_eq!(sqlite_footprint_bytes(&sub_db), sub_db_before);

    let pre_a = hub_tails(&hub).1;
    let blackout_t0 = Instant::now();
    sub_proxy.set_blackout(true);
    wait_until(ms(10_000), "subscriber offline during blackout", || !sub.is_online());
    pty_a.write_input(b"i=0;while [ $i -lt 20 ];do printf 'pty-dgap-%02d\\n' $i;i=$((i+1));done\n");
    for k in 0..4 {
        mir_a.write_input(format!("printf 'KEY-DEV-%02d\\n' {k}\n").as_bytes());
    }
    wait_until(ms(15_000), "publisher flushes gap lines to hub", || {
        hub_tails(&hub).1 >= pre_a + 19
    });
    let rem = ms(5_000).saturating_sub(blackout_t0.elapsed());
    if !rem.is_zero() {
        sleep(rem);
    }

    let v_pre_reconnect = device_slot_seq(&mirror_slot);
    sub_proxy.set_stalls_enabled(false);
    sub_proxy.set_blackout(false);
    wait_until(ms(15_000), "subscriber reconnect over 300ms RTT", || sub.is_online());
    let online_at = Instant::now();
    wait_until(ms(10_000), "terminal catch-up unaffected by device frames", || {
        mirror_ready(&sub, "node-a", "pa-1", &["pty-dgap-00", "pty-dgap-19"])
            && term_count(&mut mir_a, "pty-dgap-19") == 1
    });
    assert!(
        online_at.elapsed() < Duration::from_secs(1),
        "expected terminal catch-up < 1s alongside device streaming, took {:?}",
        online_at.elapsed()
    );
    wait_until(
        ms(15_000),
        "fresh device frame and offline keystrokes delivered",
        || {
            device_slot_seq(&mirror_slot) > v_pre_reconnect
                && mirror_ready(&sub, "node-a", "pa-1", &["KEY-DEV-00", "KEY-DEV-03"])
                && term_count(&mut mir_a, "KEY-DEV-03") == 1
        },
    );

    stop_feeder.store(true, Ordering::Release);
    let _ = feeder.join();
    sub.set_device_watches(Vec::new());
    pty_a.write_input(b"exit\n");
    assert!(sub.shutdown(ms(2_000)) && pub_a.shutdown(ms(2_000)));
    assert!(pty_a.shutdown_with_timeout(ms(2_000)));
}

fn run_pty_typing_over_profile(name: ProfileName, gap: Option<GapSchedule>, seed: u64) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    (hub_cfg.ping_interval, hub_cfg.silence_timeout, hub_cfg.flush_interval) = (ms(400), ms(8_000), ms(15));
    hub_cfg.retention = RetentionPolicy::new(500, 131_072);
    let hub = start_hub(&hub_cfg).expect("start hub");

    let proxy_cfg = ProxyConfig::for_target(hub.local_addr(), name.profile())
        .with_seed(seed)
        .with_gap(gap);
    let sub_proxy = LinkProxy::start(proxy_cfg).expect("start profile link proxy");
    let (tok_a, _, code) = issue_qualification_creds(&hub);

    let (mut pub_a, mut pty_a) = spawn_pty_node(hub.local_addr(), &tok_a, "node-a", "pa-1");
    let mut sub = start_subscriber(sub_proxy.local_addr(), &code, &tmp.path().join("sub-cache.sqlite"));
    let mut mir_a = attach_mirror(&sub, "node-a", "pa-1");
    sub.set_visible_panels(vec![pref("node-a", "pa-1")]);

    let tag = name.as_str();
    wait_until(ms(6_000), &format!("{tag} initial pairing and online board"), || {
        sub.redeemed_bearer_token().is_some()
            && sub
                .board_summary()
                .is_some_and(|b| b.nodes.len() == 1 && b.nodes[0].online)
    });

    // Type 10 distinct commands spaced across any shortened periodic gap so bytes
    // traverse both healthy windows and gap windows without losing or duplicating keys.
    for k in 0..10 {
        mir_a.write_input(format!("printf 'PROF-{tag}-{k:02}\\n'\n").as_bytes());
        sleep(ms(160));
    }

    let first = format!("PROF-{tag}-00");
    let last = format!("PROF-{tag}-09");
    wait_until(ms(20_000), &format!("{tag} full typing convergence"), || {
        mirror_ready(&sub, "node-a", "pa-1", &[&first, &last]) && term_count(&mut mir_a, &last) == 1
    });

    let ma = sub.panel_mirror("node-a", "pa-1").expect("mirror a");
    for k in 0..10 {
        let needle = format!("PROF-{tag}-{k:02}");
        assert_eq!(mirror_count(&ma, &needle), 1, "{tag}: mirror count for {needle}");
        assert_eq!(term_count(&mut pty_a, &needle), 1, "{tag}: pty count for {needle}");
    }
    assert!(ma.needs_catch_up().is_none(), "{tag}: mirror still needs catch-up");

    let stats = sub_proxy.stats();
    assert!(stats.bytes_up > 0 && stats.bytes_down > 0, "{tag}: expected traffic");
    if gap.is_some() {
        assert!(stats.gaps >= 1, "{tag}: expected at least one periodic gap event");
    }

    pty_a.write_input(b"exit\n");
    assert!(sub.shutdown(ms(2_000)) && pub_a.shutdown(ms(2_000)));
    assert!(pty_a.shutdown_with_timeout(ms(2_000)));
}

#[test]
fn pty_typing_converges_over_long_haul_satellite_and_lossy_mobile_profiles() {
    run_pty_typing_over_profile(ProfileName::LongHaul, None, 101);
    run_pty_typing_over_profile(ProfileName::Satellite, Some(GapSchedule::new(900, 350)), 202);
    // A gap and one round trip must stay a small part of the cycle. Otherwise the doubled
    // retry times of a sender can meet one gap after the other, as on a real link.
    run_pty_typing_over_profile(ProfileName::LossyMobile, Some(GapSchedule::new(2_000, 300)), 303);
}
