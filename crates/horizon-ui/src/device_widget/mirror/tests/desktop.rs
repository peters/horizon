use std::time::{Duration, Instant};

use horizon_core::DeviceSessionBridge;
use horizon_core::sync::{
    DeviceMirrorVideoCodec, SyncConnectionFailure, SyncDeviceFrameFormat, SyncDeviceHandle, SyncDeviceWatchTarget,
    SyncHomeConfig, SyncHomeService, SyncNodeCatalog, SyncPanelRegistration, SyncSubscriber, SyncSubscriberAuth,
    SyncSubscriberConfig, SyncWorkspaceSummary,
};

use super::*;

const PANEL: &str = "desktop-stream-11111111-1111-4111-8111-111111111111";

fn wait_for(description: &str, ready: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting for {description}");
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn desktop_home(root: &std::path::Path) -> SyncHomeService {
    let mut config = SyncHomeConfig::new(root.to_path_buf(), "home", "Home")
        .with_port(0)
        .with_tailnet_ips(Vec::new());
    config.device_mirror.video_codec = DeviceMirrorVideoCodec::Jpeg;
    let home = SyncHomeService::start(config).expect("loopback home");
    let source = Arc::new(DeviceSessionBridge::new());
    assert!(source.frame_slot().store_rgba(320, 180, vec![255; 320 * 180 * 4]));
    let panel = SyncPanelRegistration::new_device(
        PANEL,
        "ws",
        "Shared desktop",
        SyncDevicePanelMeta {
            framebuffer_width: 320,
            framebuffer_height: 180,
            connected: true,
            desktop_control: true,
            ..Default::default()
        },
        SyncDeviceHandle::new(source, false),
    );
    home.set_catalog(SyncNodeCatalog {
        workspaces: vec![SyncWorkspaceSummary {
            workspace_id: "ws".into(),
            name: "Lab".into(),
            ..Default::default()
        }],
        panels: vec![panel],
        ..Default::default()
    });
    home
}

#[test]
fn synced_desktop_revocation_clears_the_open_away_viewer() {
    let tmp = tempfile::tempdir().expect("private home");
    let mut home = desktop_home(tmp.path());
    let code = home.create_code(SyncDeviceRole::Full).expect("pairing code");
    let mut config = SyncSubscriberConfig::new(
        &home.loopback_ws_url(),
        SyncSubscriberAuth::pairing_code(code.code()),
        tmp.path().join("away.sqlite"),
        "away",
        "Away",
        SyncDeviceRole::Full,
    );
    config.allow_browser_video_h264 = false;
    let mut sub = SyncSubscriber::start(config).expect("subscriber");
    wait_for("desktop registration", || {
        sub.board_summary()
            .is_some_and(|board| board.panels.iter().any(|panel| panel.panel_id == PANEL))
    });
    let (device, mirror) = DevicePanelState::synced_mirror(None, sub.role());
    sub.register_device_mirror("home", PANEL, &mirror);
    let ctx = Context::default();
    let mut state = DeviceUiState::default();
    let raw = || egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(640.0, 480.0))),
        ..Default::default()
    };
    let render = |state: &mut DeviceUiState| ctx.run_ui(raw(), |ui| state.show(ui, &device, true)).discard_textures();
    let visible = |output: &egui::FullOutput, label: &str| {
        output
            .shapes
            .iter()
            .any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == label))
    };
    let waiting = render(&mut state);
    assert!(visible(&waiting, "Waiting for a fresh desktop image…"));
    assert!(!visible(&waiting, "Interact"));

    sub.set_device_watches(vec![SyncDeviceWatchTarget {
        node_id: "home".into(),
        panel_id: PANEL.into(),
        max_width: 320,
        max_height: 180,
        max_fps: 10,
        quality: 75,
        preferred_format: SyncDeviceFrameFormat::Jpeg as i32,
        ..Default::default()
    }]);
    wait_for("first desktop frame", || mirror.frame_slot().latest().is_some());
    let live = render(&mut state);
    assert!(visible(&live, "Interact"));
    assert!(state.texture.is_some() && state.image.displayed);
    assert!(mirror.set_interactive(true));

    assert!(home.revoke("away").expect("revoke viewer"));
    wait_for("revocation", || {
        sub.last_failure() == Some(SyncConnectionFailure::RemovedDevice)
            && !sub.is_online()
            && mirror.frame_slot().latest().is_none()
    });
    let offline = render(&mut state);
    assert!(visible(&offline, "The screen is hidden and control is off."));
    assert!(!visible(&offline, "Interact"));
    assert!(!visible(&offline, REMOTE_VIEW_ONLY_REASON));
    assert!(mirror.frame_slot().latest().is_none());
    assert!(state.texture.is_none() && !state.image.displayed);
    assert!(!mirror.interactive_enabled());
    assert!(!mirror.set_interactive(true));
    assert!(sub.shutdown(Duration::from_secs(2)));
    home.stop(Duration::from_secs(2));
}

#[test]
fn synced_desktop_texture_requires_a_connected_source_and_a_fresh_frame() {
    let ctx = Context::default();
    let online = meta(true);
    let offline = SyncDevicePanelMeta {
        connected: false,
        ..online.clone()
    };
    let (device, mirror) = DevicePanelState::synced_mirror(Some(&online), SyncDeviceRole::Full);
    let mut state = DeviceUiState::default();
    let _ = ctx
        .run_ui(egui::RawInput::default(), |ui| {
            assert!(mirror.apply_decoded_rgb(8, 6, &[1; 8 * 6 * 3]));
            state.sync_mirror_texture(ui.ctx(), &device, Some(&online));
            assert!(state.texture.is_some());

            // Disconnected metadata wins even if a decoded frame is still in the slot.
            state.sync_mirror_texture(ui.ctx(), &device, Some(&offline));
            assert!(state.texture.is_none() && state.desktop.is_none());
            assert!(!state.image.received && !state.image.displayed);
            assert_eq!(state.mirror_frame_seq, 0);

            // Reconnect between paints with an empty slot must also discard the old texture.
            assert!(mirror.apply_decoded_rgb(8, 6, &[2; 8 * 6 * 3]));
            state.sync_mirror_texture(ui.ctx(), &device, Some(&online));
            assert!(state.texture.is_some());
            mirror.frame_slot().clear();
            state.sync_mirror_texture(ui.ctx(), &device, Some(&online));
            assert!(state.texture.is_none());

            assert!(mirror.apply_decoded_rgb(4, 3, &[3; 4 * 3 * 3]));
            state.sync_mirror_texture(ui.ctx(), &device, Some(&online));
            assert_eq!(state.desktop, Some([4, 3]));
        })
        .discard_textures();
}
