//! Exercise the real publisher and subscriber without reading a display or downloading a codec.
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use horizon_desktop::Frame;
use horizon_hub::{HubConfig, start_hub, unix_now_ms};

use crate::DevicePanelState;
use crate::sync::{
    DeviceMirrorVideoCodec, SyncDeviceFrameFormat, SyncDeviceRole, SyncDeviceWatchTarget, SyncNodeCatalog,
    SyncPublisher, SyncPublisherConfig, SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig, SyncWorkspaceSummary,
};

fn wait_for(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for desktop relay");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn sync_viewer_requests_first_frame_and_releases_capture() {
    let root = tempfile::tempdir().unwrap();
    let hub = start_hub(&HubConfig::new(
        "127.0.0.1:0".parse().unwrap(),
        root.path().join("hub.sqlite"),
    ))
    .unwrap();
    let url = format!("ws://{}/sync", hub.local_addr());
    let (writer, reader) = hub.with_store(|store| {
        let mut token = |id, node| {
            store
                .issue_device(id, id, SyncDeviceRole::Full, node, unix_now_ms())
                .unwrap()
                .bearer_token
        };
        (token("sender", "node"), token("viewer", ""))
    });
    let mut config = SyncPublisherConfig::new(&url, &writer, "sender", "node", "Screen");
    config.device_mirror.video_codec = DeviceMirrorVideoCodec::Jpeg;
    let mut publisher = SyncPublisher::start(config).unwrap();
    let (source, rate) = super::source_with_rate();
    publisher.set_catalog(SyncNodeCatalog {
        workspaces: vec![SyncWorkspaceSummary {
            workspace_id: "ws".into(),
            name: "Test".into(),
            ..Default::default()
        }],
        panels: vec![source.registration("screen", "ws", "Screen")],
        machines: Vec::new(),
        pending_restart: None,
        desktops: Vec::new(),
    });
    let mut viewer = SyncSubscriber::start(SyncSubscriberConfig::new(
        &url,
        SyncSubscriberAuth::bearer(&reader),
        root.path().join("viewer.sqlite"),
        "viewer",
        "Test",
        SyncDeviceRole::Full,
    ))
    .unwrap();
    wait_for(|| {
        viewer.board_summary().is_some_and(|board| {
            board.panels.iter().any(|panel| {
                panel.panel_id == "screen"
                    && panel
                        .device_meta
                        .as_ref()
                        .is_some_and(|meta| meta.view_only && meta.connected)
            })
        })
    });
    assert_eq!(rate.load(Ordering::Acquire), 0);
    let (mirror, handle) = DevicePanelState::synced_mirror(None, SyncDeviceRole::Full);
    viewer.register_device_mirror("node", "screen", &handle);
    viewer.set_device_watches(vec![SyncDeviceWatchTarget {
        node_id: "node".into(),
        panel_id: "screen".into(),
        max_width: 640,
        max_height: 360,
        max_fps: 10,
        quality: 75,
        preferred_format: SyncDeviceFrameFormat::Jpeg as i32,
        key_frame_epoch: 0,
    }]);
    wait_for(|| rate.load(Ordering::Acquire) > 0);
    source
        .publisher
        .publish(Frame::new(640, 360, [180, 90, 30, 255].repeat(640 * 360)).unwrap());
    wait_for(|| mirror.bridge().frame_slot().latest_dims() == Some((640, 360)));
    assert!(!handle.can_interact());
    viewer.set_device_watches(Vec::new());
    wait_for(|| rate.load(Ordering::Acquire) == 0 && !source.handle().is_live());
    assert!(viewer.shutdown(Duration::from_secs(2)));
    assert!(publisher.shutdown(Duration::from_secs(2)));
}
