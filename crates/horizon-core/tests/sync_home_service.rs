#![cfg(unix)]

#[path = "sync_home_service/settings.rs"]
mod settings;

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener};
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant};

use horizon_core::sync::{
    HOME_DB_FILENAME, HOME_LOCAL_DEVICE_ID, HOME_LOCAL_TOKEN_FILENAME, PAIRING_CODE_ALPHABET, PairingLink,
    SHORT_PAIRING_CODE_CHARS, SyncHomeConfig, SyncHomeService, SyncNodeCatalog, SyncPanelKind, SyncPanelRegistration,
    SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig, SyncWorkspaceSummary, format_pairing_link,
    normalize_pairing_code, parse_pairing_link, probe_home_endpoint,
};
use horizon_core::{Terminal, TerminalSpawnOptions};
use horizon_sync_protocol::{DeviceRole, PanelRef};

const fn ms(val: u64) -> Duration {
    Duration::from_millis(val)
}

fn simulated_tailnet_ip() -> IpAddr {
    if TcpListener::bind("127.0.0.2:0").is_ok() {
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2))
    } else {
        IpAddr::V6(Ipv6Addr::LOCALHOST)
    }
}

fn fast_home_config(horizon_root: &Path, port: u16, tailnet_ips: Vec<IpAddr>) -> SyncHomeConfig {
    let mut cfg = SyncHomeConfig::new(horizon_root.to_path_buf(), "home-box", "Studio Home")
        .with_port(port)
        .with_tailnet_ips(tailnet_ips)
        .with_tailnet_metadata("studio-home", Some("studio-home.example.ts.net.".into()));
    cfg.ping_interval = ms(200);
    cfg.silence_timeout = ms(5_000);
    cfg.hello_timeout = ms(1_000);
    cfg.flush_interval = ms(20);
    cfg.poll_interval = ms(15);
    cfg.reconnect_min = ms(40);
    cfg.reconnect_max = ms(150);
    cfg
}

fn spawn_shell_panel(boot_marker: &str) -> Terminal {
    let sh = format!("stty -echo; printf '{boot_marker}\\n'; while IFS= read -r line; do eval \"$line\"; done");
    Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), sh],
        cwd: None,
        rows: 8,
        cols: 60,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 120,
        window_id: 1,
        replay_bytes: Vec::new(),
        env: HashMap::new(),
        kitty_keyboard: false,
    })
    .expect("spawn local pty")
}

fn build_catalog(panel_id: &str, term: &Terminal) -> SyncNodeCatalog {
    let ws = SyncWorkspaceSummary {
        workspace_id: "ws-home".into(),
        name: "Main".into(),
        cwd: "/tmp".into(),
        ..Default::default()
    };
    let panel = SyncPanelRegistration::new(
        panel_id,
        "ws-home",
        "home-shell",
        SyncPanelKind::Shell,
        Some(term.sync_handle()),
    );
    SyncNodeCatalog {
        workspaces: vec![ws],
        panels: vec![panel],
        machines: Vec::new(),
        pending_restart: None,
    }
}

fn start_away_subscriber(
    url: &str,
    auth: SyncSubscriberAuth,
    cache_path: &Path,
    device_id: &str,
    display_name: &str,
    role: DeviceRole,
) -> SyncSubscriber {
    let mut cfg = SyncSubscriberConfig::new(url, auth, cache_path.to_path_buf(), device_id, display_name, role);
    cfg.ping_interval = ms(200);
    cfg.silence_timeout = ms(5_000);
    cfg.hello_timeout = ms(1_000);
    cfg.poll_interval = ms(15);
    cfg.reconnect_min = ms(40);
    cfg.reconnect_max = ms(150);
    cfg.initial_catchup_lines = 32;
    SyncSubscriber::start(cfg).expect("start away subscriber")
}

fn wait_until(desc: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + ms(5_000);
    while !cond() {
        assert!(Instant::now() < deadline, "timed out waiting for {desc}");
        sleep(ms(15));
    }
}

fn term_contains(term: &mut Terminal, needle: &str) -> bool {
    let _ = term.process_events();
    term.full_text_lines(200).0.iter().any(|l| l.contains(needle))
}

#[test]
fn home_service_rejects_wildcard_binds_and_handles_loopback_only_when_tailnet_is_off() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().join(".horizon");

    for wildcard in [IpAddr::V4(Ipv4Addr::UNSPECIFIED), IpAddr::V6(Ipv6Addr::UNSPECIFIED)] {
        let bad_cfg = fast_home_config(&root, 0, vec![wildcard]);
        assert!(SyncHomeService::start(bad_cfg).is_err());
        assert!(!root.join(HOME_DB_FILENAME).exists());
    }

    let mut home = SyncHomeService::start(fast_home_config(&root, 0, Vec::new())).expect("start loopback-only home");
    assert!(!home.tailnet_state().tailscale_online);
    assert!(home.tailnet_state().tailnet_ips.is_empty());
    assert_eq!(home.tailnet_state().listen_addrs.len(), 1);
    assert_eq!(
        home.tailnet_state().listen_addrs[0].ip(),
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    );
    assert!(home.tailnet_ws_url().is_none());
    wait_until("loopback-only home online", || home.is_online());
    home.stop(ms(1_500));
}

#[test]
fn home_service_lifecycle_pairing_code_cancellation_device_revocation_and_restart_persistence() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().join(".horizon");
    let tail_ip = simulated_tailnet_ip();

    let home = SyncHomeService::start(fast_home_config(&root, 0, vec![tail_ip])).expect("start home");
    let assigned_port = assert_home_storage_and_listeners(&home, &root, tail_ip);
    let tailnet_url = home.tailnet_ws_url().expect("tailnet ws url");

    let mut home_pty = spawn_shell_panel("HOME-READY-01");
    home.set_catalog(build_catalog("panel-1", &home_pty));
    wait_until("home publisher online", || home.is_online());
    let probed = probe_home_endpoint(
        home.tailnet_state().listen_addrs[1],
        "studio-home.example.ts.net",
        ms(1_000),
    )
    .expect("probe home over tailnet listener");
    assert_eq!(probed.name, "Studio Home");
    assert_eq!(probed.node_id, "home-box");
    assert_eq!(probed.port, assigned_port);
    assert!(home.devices().expect("initial away devices").is_empty());
    assert!(home.revoke(HOME_LOCAL_DEVICE_ID).is_err());

    let away1_cache = tmp.path().join("away1-cache.sqlite");
    let (mut away1, away1_token) =
        verify_pairing_cancellation_and_away_mirror(&home, tmp.path(), &tailnet_url, &away1_cache);
    verify_second_away_device_revocation(&home, tmp.path(), &tailnet_url);
    verify_clean_stop_and_restart_persistence(
        home,
        &mut away1,
        (&root, &away1_cache, &away1_token),
        assigned_port,
        tail_ip,
        &home_pty,
    );

    home_pty.write_input(b"exit\n");
    assert!(home_pty.shutdown_with_timeout(ms(2_000)));
}

fn assert_home_storage_and_listeners(home: &SyncHomeService, root: &Path, tail_ip: IpAddr) -> u16 {
    let db_path = root.join(HOME_DB_FILENAME);
    let local_tok_path = root.join(HOME_LOCAL_TOKEN_FILENAME);
    assert_eq!(std::fs::metadata(&db_path).expect("db meta").mode() & 0o777, 0o600);
    assert_eq!(
        std::fs::metadata(&local_tok_path).expect("tok meta").mode() & 0o777,
        0o600
    );

    let ts = home.tailnet_state();
    assert!(ts.tailscale_online);
    assert_eq!(ts.device_name, "studio-home");
    assert_eq!(ts.dns_name.as_deref(), Some("studio-home.example.ts.net"));
    assert_eq!(ts.listen_addrs.len(), 2);
    let assigned_port = ts.listen_addrs[0].port();
    assert!(assigned_port > 0);
    assert_eq!(ts.listen_addrs[0].ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
    assert_eq!(ts.listen_addrs[1], SocketAddr::new(tail_ip, assigned_port));
    assert_eq!(home.loopback_ws_url(), format!("ws://127.0.0.1:{assigned_port}/sync"));
    assigned_port
}

fn verify_pairing_cancellation_and_away_mirror(
    home: &SyncHomeService,
    dir: &Path,
    tailnet_url: &str,
    away1_cache: &Path,
) -> (SyncSubscriber, String) {
    let cancelled_code = home.create_code(DeviceRole::ViewAndApprove).expect("first code");
    let active_code = home.create_code(DeviceRole::Full).expect("second code");
    for issued in [&cancelled_code, &active_code] {
        let raw = issued.code();
        assert_eq!(raw.len(), SHORT_PAIRING_CODE_CHARS + 1);
        assert_eq!(&raw[4..5], "-");
        assert!(
            raw.bytes()
                .filter(|&b| b != b'-')
                .all(|b| PAIRING_CODE_ALPHABET.contains(&b))
        );
        assert_eq!(
            normalize_pairing_code(raw).expect("normalize").len(),
            SHORT_PAIRING_CODE_CHARS
        );
    }
    let link_obj = PairingLink::new("studio-home.example.ts.net", None, active_code.code()).expect("new link");
    let parsed_link = parse_pairing_link(&format_pairing_link(&link_obj)).expect("parse link");
    assert_eq!(parsed_link.code.as_str(), active_code.code());

    let mut rejected_sub = start_away_subscriber(
        tailnet_url,
        SyncSubscriberAuth::pairing_code(cancelled_code.code()),
        &dir.join("rejected-cache.sqlite"),
        "dev-cancelled",
        "Cancelled Tablet",
        DeviceRole::ViewAndApprove,
    );
    wait_until("cancelled code rejected", || rejected_sub.last_error().is_some());
    assert!(!rejected_sub.is_online());
    assert!(rejected_sub.redeemed_bearer_token().is_none());
    assert!(rejected_sub.shutdown(ms(1_000)));

    let lower_no_hyphen = active_code.code().replace('-', "").to_ascii_lowercase();
    let away1 = start_away_subscriber(
        tailnet_url,
        SyncSubscriberAuth::pairing_code(&lower_no_hyphen),
        away1_cache,
        "dev-away-1",
        "Away Laptop",
        DeviceRole::Full,
    );
    wait_until("away1 online", || away1.is_online());
    let away1_token = away1.redeemed_bearer_token().expect("redeemed token").to_string();

    wait_until("away1 receives home catalog", || {
        away1.board_summary().is_some_and(|b| {
            b.panels
                .iter()
                .any(|p| p.node_id == "home-box" && p.panel_id == "panel-1")
        })
    });
    let (mut mirror1, mirror1_handle) = Terminal::spawn_synced_mirror(8, 60, 120);
    away1.attach_mirror("home-box", "panel-1", &mirror1_handle);
    away1.set_visible_panels(vec![PanelRef {
        node_id: "home-box".into(),
        panel_id: "panel-1".into(),
    }]);
    wait_until("mirror1 boot line", || term_contains(&mut mirror1, "HOME-READY-01"));
    mirror1.write_input(b"printf 'AWAY-INPUT-OK\\n'\n");
    wait_until("mirror1 round-trip", || term_contains(&mut mirror1, "AWAY-INPUT-OK"));

    let devices = home.devices().expect("paired away devices");
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].device_id, "dev-away-1");
    assert_eq!(devices[0].display_name, "Away Laptop");
    assert_eq!(devices[0].role, DeviceRole::Full);
    assert!(devices[0].online);
    assert!(devices[0].last_seen_ms > 0);
    assert!(devices.iter().all(|d| d.device_id != HOME_LOCAL_DEVICE_ID));
    (away1, away1_token)
}

fn verify_second_away_device_revocation(home: &SyncHomeService, dir: &Path, tailnet_url: &str) {
    let view_code = home.create_code(DeviceRole::ViewAndApprove).expect("view code");
    let mut away2 = start_away_subscriber(
        tailnet_url,
        SyncSubscriberAuth::pairing_code(view_code.code()),
        &dir.join("away2-cache.sqlite"),
        "dev-away-2",
        "Away Phone",
        DeviceRole::ViewAndApprove,
    );
    wait_until("away2 online", || away2.is_online());
    assert_eq!(home.devices().expect("two away devices").len(), 2);

    assert!(home.revoke("dev-away-2").expect("revoke away2"));
    let remaining = home.devices().expect("remaining devices");
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].device_id, "dev-away-1");
    assert!(remaining[0].online);
    wait_until("away2 disconnected immediately", || !away2.is_online());
    let revoked_token = away2.redeemed_bearer_token().expect("away2 token").to_string();
    assert!(away2.shutdown(ms(1_000)));
    verify_revoked_device_pairs_again(home, dir, tailnet_url, &revoked_token);
}

/// A new code pairs the device ID of a revoked device again, with the cache that the device has.
fn verify_revoked_device_pairs_again(home: &SyncHomeService, dir: &Path, tailnet_url: &str, revoked_token: &str) {
    let full_code = home.create_code(DeviceRole::Full).expect("code for the second pairing");
    let mut away2 = start_away_subscriber(
        tailnet_url,
        SyncSubscriberAuth::pairing_code(full_code.code()),
        &dir.join("away2-cache.sqlite"),
        "dev-away-2",
        "Away Phone",
        DeviceRole::Full,
    );
    wait_until("away2 online after the second pairing", || away2.is_online());
    let new_token = away2.redeemed_bearer_token().expect("new away2 token").to_string();
    assert_ne!(new_token, revoked_token);
    let devices = home.devices().expect("devices after the second pairing");
    assert_eq!(devices.len(), 2);
    let again = devices.iter().find(|d| d.device_id == "dev-away-2").expect("away2 row");
    assert_eq!(again.role, DeviceRole::Full);
    assert!(again.online);

    let mut stale = start_away_subscriber(
        tailnet_url,
        SyncSubscriberAuth::bearer(revoked_token),
        &dir.join("stale-cache.sqlite"),
        "dev-away-2",
        "Away Phone",
        DeviceRole::ViewAndApprove,
    );
    wait_until("the revoked token is refused", || stale.last_error().is_some());
    assert!(!stale.is_online());
    assert!(stale.shutdown(ms(1_000)));
    assert!(away2.is_online());

    assert!(home.revoke("dev-away-2").expect("revoke away2 again"));
    wait_until("away2 disconnected again", || !away2.is_online());
    assert!(away2.shutdown(ms(1_000)));
    assert_eq!(home.devices().expect("devices after the second revoke").len(), 1);
}

fn verify_clean_stop_and_restart_persistence(
    mut home: SyncHomeService,
    away1: &mut SyncSubscriber,
    (root, away1_cache, away1_token): (&Path, &Path, &str),
    assigned_port: u16,
    tail_ip: IpAddr,
    home_pty: &Terminal,
) {
    let local_tok_path = root.join(HOME_LOCAL_TOKEN_FILENAME);
    let first_store_id = home.store_id().to_string();
    let saved_local_token = std::fs::read(&local_tok_path).expect("read local token");
    home.stop(ms(2_000));
    assert!(!home.is_online());
    wait_until("away1 disconnected on home stop", || !away1.is_online());
    assert!(away1.shutdown(ms(1_000)));

    let mut home_restarted =
        SyncHomeService::start(fast_home_config(root, assigned_port, vec![tail_ip])).expect("restart home");
    home_restarted.set_catalog(build_catalog("panel-1", home_pty));
    wait_until("restarted home online", || home_restarted.is_online());
    assert_eq!(home_restarted.store_id(), first_store_id);
    assert_eq!(
        std::fs::read(&local_tok_path).expect("read local token after restart"),
        saved_local_token
    );

    let persisted_offline = home_restarted.devices().expect("persisted devices before reconnect");
    assert_eq!(persisted_offline.len(), 1);
    assert_eq!(persisted_offline[0].device_id, "dev-away-1");
    assert!(!persisted_offline[0].online);
    assert!(persisted_offline[0].last_seen_ms > 0);

    let mut away1_reconnected = start_away_subscriber(
        &home_restarted.tailnet_ws_url().expect("restarted tailnet url"),
        SyncSubscriberAuth::bearer(away1_token),
        away1_cache,
        "dev-away-1",
        "Away Laptop",
        DeviceRole::Full,
    );
    wait_until("away1 reconnected to restarted home", || away1_reconnected.is_online());
    wait_until("home reports away1 online again", || {
        home_restarted
            .devices()
            .is_ok_and(|ds| ds.len() == 1 && ds[0].device_id == "dev-away-1" && ds[0].online)
    });

    assert!(away1_reconnected.shutdown(ms(1_000)));
    home_restarted.stop(ms(2_000));
}
