use horizon_core::browser::manifest::device::DeviceMirror;
use horizon_core::sync::{HomeDevicePicture, HomeJpegReason};
use horizon_core::{PanelKind, PanelOptions};

use super::DeviceMirrorSnapshot;
use crate::app::test_support::test_app;

#[test]
fn device_mirror_snapshot_stores_list_reports_changes_keeps_last_when_busy_and_clears_when_empty() {
    let mut snapshot = DeviceMirrorSnapshot::default();
    assert!(snapshot.pictures().is_empty());
    assert!(!snapshot.apply(Some(Vec::new())));

    let h264 = vec![HomeDevicePicture::h264("dev-1", "Lab PC", 1)];
    assert!(snapshot.apply(Some(h264.clone())));
    assert_eq!(snapshot.pictures(), h264.as_slice());

    // An identical list reports no change.
    assert!(!snapshot.apply(Some(h264.clone())));
    assert_eq!(snapshot.pictures(), h264.as_slice());

    // A busy lock (None) keeps the last snapshot and reports no change.
    assert!(!snapshot.apply(None));
    assert_eq!(snapshot.pictures(), h264.as_slice());

    // A format/reason change updates the snapshot and reports a change.
    let jpeg = vec![HomeDevicePicture::jpeg(
        "dev-1",
        "Lab PC",
        2,
        HomeJpegReason::CodecSetting,
    )];
    assert!(snapshot.apply(Some(jpeg.clone())));
    assert_eq!(snapshot.pictures(), jpeg.as_slice());

    // When sync stops or no away device watches, the snapshot becomes empty.
    assert!(snapshot.apply(Some(Vec::new())));
    assert!(snapshot.pictures().is_empty());
    assert!(!snapshot.apply(Some(Vec::new())));
}

#[test]
fn refresh_device_mirror_status_clears_snapshot_when_sync_is_off() {
    let (_temp, mut app) = test_app();
    app.device_mirror_status
        .set_for_test(vec![HomeDevicePicture::h264("dev-1", "Lab PC", 1)]);

    assert!(app.refresh_device_mirror_status());
    assert!(app.device_mirror_status.pictures().is_empty());
    assert!(!app.refresh_device_mirror_status());
}

#[test]
fn device_observation_reports_mirror_for_watched_panel_and_none_for_unwatched() {
    let (_temp, mut app) = test_app();
    let workspace = app.board.create_workspace("devices");
    let options = || PanelOptions {
        kind: PanelKind::Device,
        command: Some("127.0.0.1:5900".into()),
        ..PanelOptions::default()
    };
    let watched_id = app
        .board
        .create_panel(options(), workspace)
        .expect("watched device panel");
    let unwatched_id = app
        .board
        .create_panel(options(), workspace)
        .expect("unwatched device panel");
    let watched_local_id = app.board.panel(watched_id).expect("watched panel").local_id.clone();

    app.device_mirror_status
        .set_for_test(vec![HomeDevicePicture::h264(&watched_local_id, "Lab PC", 1)]);

    let watched = app
        .device_observation(watched_id, "horizon:agent")
        .expect("watched observation");
    assert_eq!(
        watched.mirror,
        Some(DeviceMirror {
            watchers: 1,
            picture_format: "H.264".into(),
            reason: None,
        })
    );
    let unwatched = app
        .device_observation(unwatched_id, "horizon:agent")
        .expect("unwatched observation");
    assert_eq!(unwatched.mirror, None);

    app.device_mirror_status.set_for_test(vec![HomeDevicePicture::jpeg(
        &watched_local_id,
        "Lab PC",
        2,
        HomeJpegReason::NotAllWatchersAsked,
    )]);
    let watched_jpeg = app
        .device_observation(watched_id, "horizon:agent")
        .expect("watched jpeg observation");
    assert_eq!(
        watched_jpeg.mirror,
        Some(DeviceMirror {
            watchers: 2,
            picture_format: "JPEG".into(),
            reason: Some(HomeJpegReason::NotAllWatchersAsked.description().into()),
        })
    );

    app.device_mirror_status.set_for_test(Vec::new());
    let cleared = app
        .device_observation(watched_id, "horizon:agent")
        .expect("cleared observation");
    assert_eq!(cleared.mirror, None);
}
