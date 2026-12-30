//! Home-side watched browser and device panel picture status slots and change-only publisher tracker.

use std::sync::{Mutex, PoisonError};

use crate::sync::browser::{BrowserFrameExporter, HomeBrowserPicture, HomePanelPicture};
use crate::sync::device::{DeviceFrameExporter, HomeDevicePicture};
use crate::sync::{SyncPanelRegistration, SyncPublisher};

/// Shared publisher slot holding the latest watched panel picture status snapshot.
#[derive(Default)]
pub(crate) struct PictureSlot {
    pictures: Mutex<Vec<HomePanelPicture>>,
    #[cfg(test)]
    writes: std::sync::atomic::AtomicU64,
}

impl PictureSlot {
    pub(crate) fn set(&self, pictures: Vec<HomePanelPicture>) {
        *self.pictures.lock().unwrap_or_else(PoisonError::into_inner) = pictures;
        #[cfg(test)]
        self.writes.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }

    pub(crate) fn clear(&self) {
        let mut guard = self.pictures.lock().unwrap_or_else(PoisonError::into_inner);
        if !guard.is_empty() {
            guard.clear();
            #[cfg(test)]
            self.writes.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        }
    }

    pub(crate) fn snapshot(&self) -> Vec<HomePanelPicture> {
        self.pictures.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

pub(super) trait PictureStatusSource {
    fn has_change<'a>(&self, current: &[HomePanelPicture], title_for: impl Fn(&str) -> &'a str) -> bool;
    fn statuses<'a>(&self, title_for: impl Fn(&str) -> &'a str) -> Vec<HomePanelPicture>;
}

impl PictureStatusSource for BrowserFrameExporter {
    fn has_change<'a>(&self, current: &[HomePanelPicture], title_for: impl Fn(&str) -> &'a str) -> bool {
        self.has_picture_status_change(current, title_for)
    }

    fn statuses<'a>(&self, title_for: impl Fn(&str) -> &'a str) -> Vec<HomePanelPicture> {
        self.picture_statuses(title_for)
    }
}

impl PictureStatusSource for DeviceFrameExporter {
    fn has_change<'a>(&self, current: &[HomePanelPicture], title_for: impl Fn(&str) -> &'a str) -> bool {
        self.has_picture_status_change(current, title_for)
    }

    fn statuses<'a>(&self, title_for: impl Fn(&str) -> &'a str) -> Vec<HomePanelPicture> {
        self.picture_statuses(title_for)
    }
}

/// Tracks the last published picture snapshot so `PublisherSlot` is only written on change.
#[derive(Default)]
pub(super) struct PictureTracker {
    last: Vec<HomePanelPicture>,
}

impl PictureTracker {
    /// Publish a new picture snapshot to `slot` only when it differs from `last`.
    pub(super) fn sync<S: PictureStatusSource>(
        &mut self,
        exporter: &S,
        panels: &[&SyncPanelRegistration],
        slot: &PictureSlot,
    ) {
        let title_for = |panel_id: &str| {
            panels
                .iter()
                .find(|reg| reg.summary.panel_id == panel_id)
                .map_or("", |reg| reg.summary.name.as_str())
        };
        if !exporter.has_change(&self.last, title_for) {
            return;
        }
        let next = exporter.statuses(title_for);
        self.last.clone_from(&next);
        slot.set(next);
    }

    /// Clear cached picture state on reconnect or disconnect, optionally clearing the shared slot.
    pub(super) fn clear(&mut self, slot: Option<&PictureSlot>) {
        self.last.clear();
        if let Some(slot) = slot {
            slot.clear();
        }
    }
}

impl SyncPublisher {
    /// Picture format status for each browser panel that currently has active watchers.
    /// Returns an empty list while browser H.264 status reporting is disabled, disconnected, or stopped.
    #[must_use]
    pub fn browser_pictures(&self) -> Vec<HomeBrowserPicture> {
        if self.0.is_stopped() {
            return Vec::new();
        }
        self.0.browser_pictures.snapshot()
    }

    /// Picture format status for each device panel that currently has active watchers.
    /// Returns an empty list while disconnected or stopped.
    #[must_use]
    pub fn device_pictures(&self) -> Vec<HomeDevicePicture> {
        if self.0.is_stopped() {
            return Vec::new();
        }
        self.0.device_pictures.snapshot()
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn browser_picture_write_count(&self) -> u64 {
        self.0
            .browser_pictures
            .writes
            .load(std::sync::atomic::Ordering::Acquire)
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn device_picture_write_count(&self) -> u64 {
        self.0.device_pictures.writes.load(std::sync::atomic::Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use horizon_hub::{HubConfig, start_hub, unix_now_ms};
    use horizon_sync_protocol::{DeviceFrameFormat, DevicePanelMeta, DeviceRole, DeviceWatchTarget, WorkspaceSummary};

    use super::*;
    use crate::config::DeviceMirrorVideoCodec;
    use crate::device::{DeviceFrameSlot, DeviceSessionBridge, SyncDeviceMirrorHandle};
    use crate::sync::browser::HomeJpegReason;
    use crate::sync::device::SyncDeviceHandle;
    use crate::sync::{SyncNodeCatalog, SyncPublisherConfig, SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig};

    fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if pred() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        pred()
    }

    fn push_rgba(bridge: &DeviceSessionBridge, width: u32, height: u32, seed: u8) {
        let mut rgba = vec![seed; (width as usize) * (height as usize) * 4];
        for (idx, px) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            px[0] = seed.wrapping_add(u8::try_from(idx % 251).unwrap_or(0));
            px[3] = 255;
        }
        assert!(bridge.frame_slot().store_rgba(width, height, rgba));
    }

    fn make_device_catalog(bridge: Arc<DeviceSessionBridge>) -> SyncNodeCatalog {
        let ws = WorkspaceSummary {
            workspace_id: "ws-1".into(),
            name: "Work".into(),
            ..Default::default()
        };
        let reg = SyncPanelRegistration::new_device(
            "dev-1",
            "ws-1",
            "Lab PC",
            DevicePanelMeta::default(),
            SyncDeviceHandle::new(bridge, false),
        );
        SyncNodeCatalog {
            workspaces: vec![ws],
            panels: vec![reg],
            machines: Vec::new(),
            pending_restart: None,
            desktops: Vec::new(),
        }
    }

    fn device_watch_target(panel_id: &str) -> DeviceWatchTarget {
        DeviceWatchTarget {
            node_id: "node-a".into(),
            panel_id: panel_id.into(),
            max_width: 320,
            max_height: 180,
            max_fps: 10,
            quality: 75,
            preferred_format: DeviceFrameFormat::Jpeg as i32,
            key_frame_epoch: 0,
        }
    }

    #[test]
    fn real_hub_device_picture_status_writes_only_on_change_and_clears_on_disconnect() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
        hub_cfg.flush_interval = Duration::from_millis(20);
        let hub = start_hub(&hub_cfg).expect("hub");
        let now = unix_now_ms();
        let (publisher_token, subscriber_token) = hub.with_store(|s| {
            (
                s.issue_device("dev-home", "Home", DeviceRole::Full, "node-a", now)
                    .expect("pub")
                    .bearer_token,
                s.issue_device("dev-away", "Away", DeviceRole::Full, "", now)
                    .expect("sub")
                    .bearer_token,
            )
        });
        let url = format!("ws://{}/sync", hub.local_addr());

        let bridge = Arc::new(DeviceSessionBridge::new());
        push_rgba(&bridge, 320, 180, 10);
        let mut pub_cfg = SyncPublisherConfig::new(&url, &publisher_token, "dev-home", "node-a", "Home");
        pub_cfg.poll_interval = Duration::from_millis(15);
        pub_cfg.reconnect_min = Duration::from_millis(50);
        pub_cfg.device_mirror.video_codec = DeviceMirrorVideoCodec::Jpeg;
        let mut publisher = SyncPublisher::start(pub_cfg).expect("start pub");
        publisher.set_catalog(make_device_catalog(Arc::clone(&bridge)));

        let mut sub_cfg = SyncSubscriberConfig::new(
            &url,
            SyncSubscriberAuth::bearer(&subscriber_token),
            tmp.path().join("sub.sqlite"),
            "dev-away",
            "Away",
            DeviceRole::Full,
        );
        sub_cfg.poll_interval = Duration::from_millis(15);
        sub_cfg.reconnect_min = Duration::from_millis(50);
        let mut sub = SyncSubscriber::start(sub_cfg).expect("start sub");

        assert!(wait_until(Duration::from_secs(3), || {
            sub.board_summary()
                .is_some_and(|b| b.panels.iter().any(|p| p.panel_id == "dev-1"))
        }));

        let expected = vec![HomeDevicePicture::jpeg(
            "dev-1",
            "Lab PC",
            1,
            HomeJpegReason::CodecSetting,
        )];
        let handle = SyncDeviceMirrorHandle::new(Arc::new(DeviceFrameSlot::new()), DeviceRole::Full, None);
        sub.register_device_mirror("node-a", "dev-1", &handle);
        sub.set_device_watches(vec![device_watch_target("dev-1")]);

        assert!(wait_until(Duration::from_secs(4), || {
            handle.frame_slot().latest().is_some() && publisher.device_pictures() == expected
        }));

        // Sending new frames with unchanged status must not write the publisher slot again.
        let writes_before = publisher.device_picture_write_count();
        let seq_1 = handle.frame_slot().latest().expect("first frame").seq;
        push_rgba(&bridge, 320, 180, 60);
        assert!(wait_until(Duration::from_secs(4), || {
            handle.frame_slot().latest().is_some_and(|f| f.seq > seq_1)
        }));
        let seq_2 = handle.frame_slot().latest().expect("second frame").seq;
        push_rgba(&bridge, 320, 180, 120);
        assert!(wait_until(Duration::from_secs(4), || {
            handle.frame_slot().latest().is_some_and(|f| f.seq > seq_2)
        }));
        assert_eq!(publisher.device_picture_write_count(), writes_before);

        // Unwatching clears the slot with exactly one write.
        sub.set_device_watches(Vec::new());
        assert!(wait_until(Duration::from_secs(4), || {
            publisher.device_pictures().is_empty()
        }));
        assert_eq!(publisher.device_picture_write_count(), writes_before + 1);

        // Re-watch, then drop the hub (disconnect) and verify the publisher clears its slot.
        sub.set_device_watches(vec![device_watch_target("dev-1")]);
        assert!(wait_until(Duration::from_secs(4), || {
            publisher.device_pictures() == expected
        }));
        drop(hub);
        assert!(wait_until(Duration::from_secs(4), || {
            publisher.device_pictures().is_empty()
        }));

        assert!(publisher.shutdown(Duration::from_secs(2)));
        assert!(publisher.device_pictures().is_empty());
        assert!(sub.shutdown(Duration::from_secs(2)));
    }
}
