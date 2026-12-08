use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{DeviceFrameFormat, DevicePanelMeta, DeviceWatchDemand};

use super::*;
use crate::DeviceSessionBridge;
use crate::config::{DeviceMirrorConfig, DeviceMirrorVideoCodec};
use crate::sync::SyncPanelRegistration;
use crate::sync::browser::HomeJpegReason;
use crate::sync::device::{DeviceFrameExporter, HomeDevicePicture, MAX_H264_FAILURES_BEFORE_JPEG, SyncDeviceHandle};
use crate::sync::device_video::budget::EncodeBudgetController;
use crate::sync::device_video::{DeviceH264EncoderFactory, DeviceVideoLibraryManager, DeviceVideoLibraryState};

fn jpeg_demand(panel_id: &str, active_watchers: u32) -> DeviceWatchDemand {
    DeviceWatchDemand {
        node_id: "node-a".into(),
        panel_id: panel_id.into(),
        active_watchers,
        max_width: 320,
        max_height: 180,
        max_fps: 10,
        quality: 75,
        format: DeviceFrameFormat::Jpeg as i32,
        key_frame_epoch: 0,
    }
}

fn device_registration(bridge: &Arc<DeviceSessionBridge>, title: &str) -> SyncPanelRegistration {
    SyncPanelRegistration::new_device(
        "dev-1",
        "ws-1",
        title,
        DevicePanelMeta::default(),
        SyncDeviceHandle::new(Arc::clone(bridge), false),
    )
}

/// One watcher of `dev-1` asks for `demand_format`; the status of the panel
/// and the format of the next frame on the wire must both be `expected`.
fn assert_status_matches_wire(
    name: &str,
    cfg: DeviceMirrorConfig,
    lib_state: DeviceVideoLibraryState,
    with_encoder: bool,
    demand_format: DeviceFrameFormat,
    expected_reason: Option<HomeJpegReason>,
) {
    let bridge = Arc::new(DeviceSessionBridge::new());
    push_synthetic_frame(&bridge, 320, 180, 17);
    let reg = device_registration(&bridge, "Dev");
    let factory: Option<Arc<dyn DeviceH264EncoderFactory>> = with_encoder.then(|| {
        Arc::new(FakeH264Factory {
            oversized_until_width: 0,
        }) as Arc<dyn DeviceH264EncoderFactory>
    });
    let lib = Arc::new(DeviceVideoLibraryManager::with_state_for_test(lib_state));
    let mut exporter = DeviceFrameExporter::with_test_config(cfg, lib, factory);
    let mut budget = EncodeBudgetController::default();
    let mut demand = h264_demand("dev-1", 320, 180, 30, 0);
    demand.format = demand_format as i32;
    exporter.apply_demand(demand, &mut budget);

    let (expected, expected_wire) = match expected_reason {
        None => (HomeDevicePicture::h264("dev-1", "Dev", 1), DeviceFrameFormat::H264),
        Some(reason) => (
            HomeDevicePicture::jpeg("dev-1", "Dev", 1, reason),
            DeviceFrameFormat::Jpeg,
        ),
    };
    assert_eq!(
        exporter.picture_statuses(|_| "Dev"),
        vec![expected],
        "case {name}: status"
    );
    let frames = exporter.export_due_frames("node-a", &[&reg], Instant::now(), &mut budget);
    assert_eq!(frames.len(), 1, "case {name}: one exported frame");
    assert_eq!(
        frames[0].format, expected_wire as i32,
        "case {name}: the wire format must be the format of the status"
    );
}

#[test]
fn device_picture_status_matches_wire_frame_format_for_every_decision_case() {
    let auto = DeviceMirrorConfig::default;
    let jpeg_cfg = DeviceMirrorConfig {
        video_codec: DeviceMirrorVideoCodec::Jpeg,
        ..DeviceMirrorConfig::default()
    };
    let ready = || DeviceVideoLibraryState::Ready {
        version: "2.7.0",
        path: PathBuf::from("test-openh264"),
    };
    let (h264, jpeg) = (DeviceFrameFormat::H264, DeviceFrameFormat::Jpeg);

    assert_status_matches_wire("h264", auto(), ready(), true, h264, None);
    assert_status_matches_wire(
        "not_all_watchers_asked",
        auto(),
        ready(),
        true,
        jpeg,
        Some(HomeJpegReason::NotAllWatchersAsked),
    );
    assert_status_matches_wire(
        "codec_setting",
        jpeg_cfg,
        ready(),
        true,
        h264,
        Some(HomeJpegReason::CodecSetting),
    );
    for (name, lib_state, reason) in [
        (
            "library_idle",
            DeviceVideoLibraryState::Idle,
            HomeJpegReason::LibraryLoading,
        ),
        (
            "library_downloading",
            DeviceVideoLibraryState::Downloading,
            HomeJpegReason::LibraryLoading,
        ),
        (
            "library_failed",
            DeviceVideoLibraryState::Failed("load error".into()),
            HomeJpegReason::LibraryFailed,
        ),
        (
            "library_unsupported",
            DeviceVideoLibraryState::UnsupportedTarget,
            HomeJpegReason::LibraryUnsupported,
        ),
    ] {
        assert_status_matches_wire(name, auto(), lib_state, false, h264, Some(reason));
    }
}

#[test]
fn device_picture_statuses_sort_filter_and_detect_changes() {
    let mut budget = EncodeBudgetController::default();
    let ready_lib = Arc::new(DeviceVideoLibraryManager::ready_for_test(None));
    let mut exporter = DeviceFrameExporter::with_test_config(DeviceMirrorConfig::default(), ready_lib, None);
    assert!(!exporter.has_picture_status_change(&[], |_| "Any"));

    exporter.apply_demand(jpeg_demand("dev-b", 2), &mut budget);
    exporter.apply_demand(h264_demand("dev-a", 320, 180, 30, 0), &mut budget);
    exporter.apply_demand(
        DeviceWatchDemand {
            active_watchers: 0,
            ..h264_demand("dev-c", 320, 180, 30, 0)
        },
        &mut budget,
    );

    let title_for = |id: &str| match id {
        "dev-a" => "Alpha",
        "dev-b" => "Beta",
        _ => "",
    };
    let statuses = exporter.picture_statuses(title_for);
    assert_eq!(
        statuses,
        vec![
            HomeDevicePicture::h264("dev-a", "Alpha", 1),
            HomeDevicePicture::jpeg("dev-b", "Beta", 2, HomeJpegReason::NotAllWatchersAsked),
        ]
    );
    assert!(!exporter.has_picture_status_change(&statuses, title_for));
    assert!(exporter.has_picture_status_change(&[], title_for));
    assert!(exporter.has_picture_status_change(&statuses, |_| "Renamed"));

    // Watcher count change is detected.
    exporter.apply_demand(
        DeviceWatchDemand {
            active_watchers: 3,
            ..h264_demand("dev-a", 320, 180, 30, 0)
        },
        &mut budget,
    );
    assert!(exporter.has_picture_status_change(&statuses, title_for));
}

#[test]
fn device_picture_statuses_report_encoder_failed_after_three_failures_and_clear_on_reset() {
    let bridge = Arc::new(DeviceSessionBridge::new());
    push_synthetic_frame(&bridge, 320, 180, 11);
    let reg = device_registration(&bridge, "Lab PC");
    let failing_factory: Arc<dyn DeviceH264EncoderFactory> = Arc::new(FailingFirstFactory {
        failures_left: AtomicUsize::new(10),
    });
    let mut exporter = DeviceFrameExporter::with_test_config(
        DeviceMirrorConfig::default(),
        Arc::new(DeviceVideoLibraryManager::ready_for_test(None)),
        Some(failing_factory),
    );
    let mut budget = EncodeBudgetController::default();
    exporter.apply_demand(h264_demand("dev-1", 320, 180, 30, 0), &mut budget);
    assert_eq!(
        exporter.picture_statuses(|_| "Lab PC"),
        vec![HomeDevicePicture::h264("dev-1", "Lab PC", 1)]
    );

    let t0 = Instant::now();
    for step in 0..u64::from(MAX_H264_FAILURES_BEFORE_JPEG) {
        assert!(
            exporter
                .export_due_frames("node-a", &[&reg], t0 + Duration::from_millis(step * 100), &mut budget)
                .is_empty(),
            "a failed H.264 encode sends no frame"
        );
    }
    assert_eq!(
        exporter.picture_statuses(|_| "Lab PC"),
        vec![HomeDevicePicture::jpeg(
            "dev-1",
            "Lab PC",
            1,
            HomeJpegReason::EncoderFailed
        )]
    );

    // The next frame on the wire agrees with the status: it is JPEG.
    let fallback = exporter.export_due_frames("node-a", &[&reg], t0 + Duration::from_secs(1), &mut budget);
    assert_eq!(fallback.len(), 1);
    assert_eq!(fallback[0].format, DeviceFrameFormat::Jpeg as i32);

    exporter.reset(&mut budget);
    assert!(exporter.picture_statuses(|_| "Lab PC").is_empty());
    exporter.apply_demand(h264_demand("dev-1", 320, 180, 30, 0), &mut budget);
    assert_eq!(
        exporter.picture_statuses(|_| "Lab PC"),
        vec![HomeDevicePicture::h264("dev-1", "Lab PC", 1)]
    );
}
