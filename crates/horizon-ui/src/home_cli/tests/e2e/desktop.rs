//! Opt-in end-to-end test. Use only a disposable Sway session with a synthetic output.

use horizon_core::DevicePanelState;
use horizon_core::sync::{BrowserPictureFormat, DeviceMirrorVideoCodec, SyncDeviceFrameFormat, SyncDeviceWatchTarget};

use super::*;
use crate::home_cli::HomeCommand;

const OUTPUT: &str = "HEADLESS-1";
const PANEL: &str = "desktop-stream-screen";

fn check_subscriber(root: &Path, home: &HorizonHome) {
    let (url, code) = request_code_and_ws_url(home, SyncDeviceRole::Full);
    assert!(url.starts_with("ws://127.0.0.1:"));
    let mut viewer = connect_away_subscriber(root, &url, &code, "desk-away", "Test viewer", SyncDeviceRole::Full);
    wait_until(
        Duration::from_secs(10),
        "missing Shared desktop in the home catalog",
        || {
            viewer
                .board_summary()
                .is_some_and(|board| board.panels.iter().any(|panel| panel.panel_id == PANEL))
        },
    );
    assert_eq!(viewer.granted_role(), Some(SyncDeviceRole::Full));
    let board = viewer.board_summary().expect("home catalog");
    assert!(board.panels.iter().any(|p| p.panel_id == "cmd-echo"));
    let panel = board.panels.iter().find(|p| p.panel_id == PANEL).expect("desktop");
    assert_eq!(panel.workspace_id, "ws-cloud");
    assert_eq!(panel.name, "Shared desktop");
    let meta = panel.device_meta.as_ref().expect("Device metadata");
    assert!(meta.view_only && meta.connected && meta.desktop_name.is_empty());
    let (mirror, handle) = DevicePanelState::synced_mirror(Some(meta), viewer.role());
    viewer.register_device_mirror(&panel.node_id, PANEL, &handle);
    viewer.set_device_watches(vec![SyncDeviceWatchTarget {
        node_id: panel.node_id.clone(),
        panel_id: PANEL.into(),
        max_width: 640,
        max_height: 360,
        max_fps: 10,
        quality: 75,
        preferred_format: SyncDeviceFrameFormat::Jpeg as i32,
        key_frame_epoch: 0,
    }]);
    wait_until(Duration::from_secs(10), "missing decoded desktop frame", || {
        mirror.bridge().frame_slot().latest_dims() == Some((640, 360))
    });
    wait_until(Duration::from_secs(5), "missing source framebuffer dimensions", || {
        viewer.board_summary().is_some_and(|board| {
            board.panels.iter().any(|panel| {
                panel.panel_id == PANEL
                    && panel.device_meta.as_ref().is_some_and(|meta| {
                        meta.view_only && (meta.framebuffer_width, meta.framebuffer_height) == (1920, 1080)
                    })
            })
        })
    });
    assert!(!handle.set_interactive(true));
    assert!(!handle.can_interact());
    let Ok(ControlResponse::Devices { device_pictures, .. }) = send_control_request(home, &ControlRequest::Devices)
    else {
        panic!("missing picture status");
    };
    assert!(device_pictures.iter().any(|picture| {
        picture.panel_id() == PANEL && picture.watchers() == 1 && picture.format() == BrowserPictureFormat::Jpeg
    }));
    viewer.set_device_watches(Vec::new());
    assert!(viewer.shutdown(Duration::from_secs(2)));
}

#[test]
#[ignore = "requires an isolated foreground terminal and disposable Sway HEADLESS-1 at 1920x1080"]
fn sync_desktop_share_from_foreground_sway() {
    assert_eq!(std::env::var("HORIZON_TEST_DISPOSABLE_SWAY").as_deref(), Ok(OUTPUT));
    assert!(std::env::var_os("HORIZON_BROWSER_ROOT").is_none());
    assert!(std::env::var_os("XDG_RUNTIME_DIR").is_some_and(|path| Path::new(&path).is_absolute()));
    crate::home_cli::desktop::check_session().expect("foreground Wayland session");
    let (HomeCommand::Run { share_desktop, .. }, _) =
        super::super::parse_home(&["run", "--share-desktop", OUTPUT]).expect("foreground command")
    else {
        panic!("expected home run");
    };

    let temp = tempfile::tempdir().expect("private home");
    let (home, config_path, runtime_path) = setup_home_with_echo_panel(&temp);
    let mut config = Config::default();
    config.sync.network_proxy_port = 0;
    config.sync.device_mirror.video_codec = DeviceMirrorVideoCodec::Jpeg;
    let (ready_tx, ready_rx) = sync_channel(1);
    let for_thread = home.clone();
    let daemon = std::thread::spawn(move || {
        run_home_daemon(
            &for_thread,
            config_path,
            config,
            HomeDaemonOptions {
                port: 0,
                tailnet_ips: Some(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
                device_name: Some("desktop-home".into()),
                share_desktop,
                ready_tx: Some(ready_tx),
                ..HomeDaemonOptions::default()
            },
        )
    });
    ready_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("ready signal")
        .expect("home started");

    // Stop the home even when a check on the relay fails.
    let checked = std::panic::catch_unwind(|| check_subscriber(temp.path(), &home));
    assert!(matches!(
        send_control_request(&home, &ControlRequest::Stop),
        Ok(ControlResponse::Stopped)
    ));
    wait_until(Duration::from_secs(10), "home did not stop", || daemon.is_finished());
    assert_eq!(
        daemon.join().expect("join").expect("daemon exit"),
        HomeDaemonExit::Stopped
    );
    if let Err(failure) = checked {
        std::panic::resume_unwind(failure);
    }
    let saved = RuntimeState::load(&runtime_path)
        .expect("load board")
        .expect("saved board");
    assert_eq!(saved.workspaces.len(), 1);
    assert_eq!(saved.workspaces[0].panels.len(), 1);
    assert_eq!(saved.workspaces[0].panels[0].local_id, "cmd-echo");
}
