//! End-to-end integration tests for `horizon home` daemon, `SyncSubscriber` pairing,
//! live terminal sync, device listing, and revocation.

// This live test needs the Linux Wayland capture worker.
#[cfg(target_os = "linux")]
mod desktop;

use std::net::{IpAddr, Ipv4Addr};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::mpsc::sync_channel;
use std::time::{Duration, Instant};

use horizon_core::sync::{
    DEFAULT_HUB_PORT, PairingLink, SyncDeviceRole, SyncPanelRef, SyncSubscriber, SyncSubscriberAuth,
    SyncSubscriberConfig,
};
use horizon_core::{Config, HorizonHome, PanelKind, PanelState, RuntimeState, SessionStore, Terminal, WorkspaceState};

use crate::home_cli::daemon::{HomeDaemonExit, HomeDaemonOptions, run_home_daemon};
use crate::home_cli::ipc::{ControlIpcError, ControlRequest, ControlResponse, send_control_request};

fn wait_until(timeout: Duration, message: &str, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !predicate() {
        assert!(Instant::now() < deadline, "{message}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn setup_home_with_echo_panel(temp: &tempfile::TempDir) -> (HorizonHome, PathBuf, PathBuf) {
    let root = temp.path().join(".horizon");
    std::fs::create_dir_all(&root).expect("create root");
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).expect("chmod 0700");
    let config_path = root.join("config.yaml");
    let home = HorizonHome::from_root(root);
    let store = SessionStore::new(home.clone(), config_path.clone());

    let script = "stty -echo; printf 'HOME_BOARD_LIVE\\n'; \
                  while IFS= read -r line; do printf 'AWAY_ECHO:%s\\n' \"$line\"; done";
    let state = RuntimeState {
        workspaces: vec![WorkspaceState {
            local_id: "ws-cloud".into(),
            name: "Cloud Work".into(),
            panels: vec![PanelState {
                local_id: "cmd-echo".into(),
                name: "Echo Worker".into(),
                kind: PanelKind::Command,
                command: Some("/bin/sh".into()),
                args: vec!["-c".into(), script.into()],
                ..PanelState::default()
            }],
            ..WorkspaceState::default()
        }],
        ..RuntimeState::default()
    };
    let created = store.create_session_from_runtime(state).expect("seed session");
    (home, config_path, created.runtime_state_path)
}

fn connect_away_subscriber(
    temp: &Path,
    hub_url: &str,
    code: &str,
    device_id: &str,
    display_name: &str,
    role: SyncDeviceRole,
) -> SyncSubscriber {
    let cache_path = temp.join(format!("{device_id}.sqlite"));
    let mut cfg = SyncSubscriberConfig::new(
        hub_url,
        SyncSubscriberAuth::pairing_code(code),
        cache_path,
        device_id,
        display_name,
        role,
    );
    cfg.poll_interval = Duration::from_millis(25);
    cfg.reconnect_min = Duration::from_millis(100);
    cfg.reconnect_max = Duration::from_millis(500);
    SyncSubscriber::start(cfg).expect("start away subscriber")
}

fn request_code_and_ws_url(home: &HorizonHome, role: SyncDeviceRole) -> (String, String) {
    let Ok(ControlResponse::CodeCreated { status, code }) =
        send_control_request(home, &ControlRequest::CreateCode { role })
    else {
        panic!("expected CodeCreated response");
    };
    let (_addr, link) = crate::home_cli::format::endpoint_and_link(&status, code.code()).expect("link");
    let parsed = PairingLink::parse(&link.to_string()).expect("parse printed pairing link");
    (parsed.ws_hub_url(DEFAULT_HUB_PORT), parsed.canonical_code().to_owned())
}

fn assert_live_board_and_remote_echo(full_sub: &SyncSubscriber) {
    wait_until(Duration::from_secs(10), "away subscriber receives catalog", || {
        full_sub
            .board_summary()
            .is_some_and(|b| b.panels.iter().any(|p| p.panel_id == "cmd-echo"))
    });
    let node_id = full_sub.board_summary().expect("summary").panels[0].node_id.clone();
    let (mirror_term, mirror_handle) = Terminal::spawn_synced_mirror(24, 80, 1000);
    full_sub.attach_mirror(&node_id, "cmd-echo", &mirror_handle);
    full_sub.set_visible_panels(vec![SyncPanelRef {
        node_id,
        panel_id: "cmd-echo".into(),
    }]);
    wait_until(Duration::from_secs(10), "away subscriber sees HOME_BOARD_LIVE", || {
        mirror_term.last_lines_text(10).contains("HOME_BOARD_LIVE")
    });

    mirror_term.write_input(b"hello-home\n");
    wait_until(Duration::from_secs(10), "headless PTY echoed remote input", || {
        mirror_term.last_lines_text(10).contains("AWAY_ECHO:hello-home")
    });
}

fn assert_devices_and_revoke(home: &HorizonHome, va_sub: &SyncSubscriber) {
    let Ok(ControlResponse::Devices { devices, .. }) = send_control_request(home, &ControlRequest::Devices) else {
        panic!("expected Devices response");
    };
    assert_eq!(devices.len(), 2);
    assert!(devices.iter().any(|d| {
        d.device_id == "dev-laptop-1" && d.display_name == "Travel Laptop" && d.role == SyncDeviceRole::Full && d.online
    }));
    assert!(devices.iter().any(|d| {
        d.device_id == "dev-phone-1"
            && d.display_name == "Pocket Phone"
            && d.role == SyncDeviceRole::ViewAndApprove
            && d.online
    }));

    let Ok(ControlResponse::Revoked { device_id, .. }) = send_control_request(
        home,
        &ControlRequest::Revoke {
            target: "pocket phone".into(),
        },
    ) else {
        panic!("expected Revoked response");
    };
    assert_eq!(device_id, "dev-phone-1");
    wait_until(Duration::from_secs(5), "revoked subscriber disconnected", || {
        !va_sub.is_online()
    });
    let Ok(ControlResponse::Devices { devices: remaining, .. }) = send_control_request(home, &ControlRequest::Devices)
    else {
        panic!("expected Devices after revoke");
    };
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].device_id, "dev-laptop-1");
}

#[test]
fn home_daemon_pairs_subscribers_streams_live_board_and_revokes_and_stops_cleanly() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (home, config_path, runtime_state_path) = setup_home_with_echo_panel(&temp);

    let (ready_tx, ready_rx) = sync_channel(1);
    let home_for_thread = home.clone();
    let daemon_thread = std::thread::spawn(move || {
        run_home_daemon(
            &home_for_thread,
            config_path,
            Config::default(),
            HomeDaemonOptions {
                port: 0,
                tailnet_ips: Some(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
                device_name: Some("cloud-node".into()),
                dns_name: None,
                share_desktop: None,
                install_signal_handlers: false,
                ready_tx: Some(ready_tx),
            },
        )
    });
    ready_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("daemon ready signal")
        .expect("daemon started");

    let (hub_url, cancelled_code) = request_code_and_ws_url(&home, SyncDeviceRole::Full);
    let (_hub_url2, full_code) = request_code_and_ws_url(&home, SyncDeviceRole::Full);

    let mut rejected = connect_away_subscriber(
        temp.path(),
        &hub_url,
        &cancelled_code,
        "dev-stale",
        "Stale Laptop",
        SyncDeviceRole::Full,
    );
    wait_until(Duration::from_secs(5), "cancelled code must fail", || {
        rejected.last_error().is_some()
    });
    let _ = rejected.shutdown(Duration::from_millis(300));

    let mut full_sub = connect_away_subscriber(
        temp.path(),
        &hub_url,
        &full_code,
        "dev-laptop-1",
        "Travel Laptop",
        SyncDeviceRole::Full,
    );
    wait_until(Duration::from_secs(10), "away Full subscriber online", || {
        full_sub.is_online()
    });

    let (_hub_url3, va_code) = request_code_and_ws_url(&home, SyncDeviceRole::ViewAndApprove);
    let mut va_sub = connect_away_subscriber(
        temp.path(),
        &hub_url,
        &va_code,
        "dev-phone-1",
        "Pocket Phone",
        SyncDeviceRole::ViewAndApprove,
    );
    wait_until(Duration::from_secs(10), "away ViewAndApprove subscriber online", || {
        va_sub.is_online()
    });

    assert_live_board_and_remote_echo(&full_sub);
    assert_devices_and_revoke(&home, &va_sub);

    let stop_started = Instant::now();
    assert!(matches!(
        send_control_request(&home, &ControlRequest::Stop),
        Ok(ControlResponse::Stopped)
    ));
    assert_eq!(
        daemon_thread.join().expect("join daemon").expect("daemon exit"),
        HomeDaemonExit::Stopped
    );
    assert!(stop_started.elapsed() < Duration::from_secs(4));
    assert!(matches!(
        send_control_request(&home, &ControlRequest::Status),
        Err(ControlIpcError::NotRunning)
    ));

    let _ = full_sub.shutdown(Duration::from_millis(300));
    let _ = va_sub.shutdown(Duration::from_millis(300));

    let persisted = RuntimeState::load(&runtime_state_path)
        .expect("load runtime state")
        .expect("saved runtime state");
    assert_eq!(persisted.workspaces[0].local_id, "ws-cloud");
    assert_eq!(persisted.workspaces[0].panels[0].local_id, "cmd-echo");
}
