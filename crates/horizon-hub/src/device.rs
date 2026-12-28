pub(crate) mod attended;
pub(crate) mod direct;

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use horizon_sync_protocol::{
    CAPABILITY_DEVICE_VIDEO_V1, DeviceFrame, DeviceFrameAck, DeviceFrameFormat, DeviceWatch, DeviceWatchDemand,
    DeviceWatchTarget, EnvelopePayload, MAX_DEVICE_FPS, MAX_DEVICE_HUB_FRAME_BYTES, MIN_DEVICE_FPS,
    aggregate_device_watch_demand, is_attended_desktop_id,
};

pub(crate) use crate::frame_relay::PanelKeyFrameState;
use crate::frame_relay::{FrameCache, FramePacer, H264InsertOutcome, PanelKey, RelayFrame, collect_due_key_frame_keys};
use crate::server::HubState;
use crate::session::SessionSlot;

pub(crate) fn on_slots_disconnected(st: &mut HubState, attended: Vec<PanelKey>) {
    direct::sweep(st, Instant::now());
    recompute_device_demands(st, attended);
}

impl RelayFrame for DeviceFrame {
    fn node_id(&self) -> &str {
        &self.node_id
    }

    fn panel_id(&self) -> &str {
        &self.panel_id
    }

    fn frame_rev(&self) -> u64 {
        self.frame_rev
    }

    fn payload_len(&self) -> usize {
        self.data.len()
    }

    fn is_video(&self) -> bool {
        DeviceFrameFormat::try_from(self.format).ok() == Some(DeviceFrameFormat::H264)
    }

    fn key_frame(&self) -> bool {
        self.key_frame
    }

    fn stream_id(&self) -> u64 {
        self.stream_id
    }
}

/// Bounded, RAM-only cache for [`DeviceFrame`]s.
pub(crate) type DeviceFrameCache = FrameCache<DeviceFrame>;

impl Default for DeviceFrameCache {
    fn default() -> Self {
        Self::new(MAX_DEVICE_HUB_FRAME_BYTES)
    }
}

/// Per-subscriber device watch state, JPEG 1-in-flight pacer, and H.264 group cursors.
#[derive(Default)]
pub(crate) struct DeviceSlotState {
    watches: HashMap<PanelKey, DeviceWatchTarget>,
    pacer: FramePacer,
    attended: attended::Grants,
}

impl DeviceSlotState {
    pub(crate) fn replace_watches(&mut self, targets: Vec<DeviceWatchTarget>) -> (Vec<PanelKey>, Vec<PanelKey>) {
        let mut affected: HashSet<PanelKey> = self.watches.keys().cloned().collect();
        let mut key_frame_requested = Vec::new();
        self.watches.clear();
        for target in targets {
            let key = (target.node_id.clone(), target.panel_id.clone());
            affected.insert(key.clone());
            let prefers_h264 = target.preferred_format == DeviceFrameFormat::H264 as i32;
            if self
                .pacer
                .record_watch_target(&key, prefers_h264, target.key_frame_epoch)
            {
                key_frame_requested.push(key.clone());
            }
            self.watches.insert(key, target);
        }
        self.pacer.retain_watched(&self.watches);
        (affected.into_iter().collect(), key_frame_requested)
    }

    pub(crate) fn rewind_h264_cursor(&mut self, key: &PanelKey, group_id: Option<u64>) {
        self.pacer.rewind_h264_cursor(key, group_id);
    }

    pub(crate) fn watched_keys(&self) -> Vec<PanelKey> {
        self.watches.keys().cloned().collect()
    }

    pub(crate) fn attended_watches(&self) -> impl Iterator<Item = PanelKey> + '_ {
        self.watches
            .keys()
            .filter(|(_, panel)| is_attended_desktop_id(panel))
            .cloned()
    }

    pub(crate) fn watch_target(&self, key: &PanelKey) -> Option<&DeviceWatchTarget> {
        self.watches.get(key)
    }

    pub(crate) fn effective_watch_target(&self, key: &PanelKey) -> Option<DeviceWatchTarget> {
        let target = self.watches.get(key)?;
        Some(self.pacer.adaptive_quality(key).scale_device_target(target))
    }

    pub(crate) fn ack_frame(&mut self, ack: &DeviceFrameAck, now: Instant) -> bool {
        let key = (ack.node_id.clone(), ack.panel_id.clone());
        self.pacer.ack(&key, ack.frame_rev, now)
    }

    pub(crate) fn has_ready_frames(&self, cache: &DeviceFrameCache, supports_device_video: bool, now: Instant) -> bool {
        let watched = self
            .watches
            .iter()
            .map(|(k, t)| (k, t.preferred_format == DeviceFrameFormat::H264 as i32));
        self.pacer.has_ready_frames(cache, watched, supports_device_video, now)
    }

    pub(crate) fn collect_ready_frames(
        &mut self,
        cache: &mut DeviceFrameCache,
        supports_device_video: bool,
        now: Instant,
        max_frames: usize,
    ) -> (Vec<DeviceFrame>, Vec<PanelKey>) {
        let watched: Vec<(PanelKey, bool)> = self
            .watches
            .iter()
            .map(|(k, t)| (k.clone(), t.preferred_format == DeviceFrameFormat::H264 as i32))
            .collect();
        self.pacer
            .collect_ready_frames(cache, watched, supports_device_video, now, max_frames)
    }

    pub(crate) fn reset_node(&mut self, node_id: &str) {
        self.pacer.reset_node(node_id);
    }
}

pub(crate) fn slot_has_ready_frames(slot: &SessionSlot, cache: &DeviceFrameCache, now: Instant) -> bool {
    slot.device
        .has_ready_frames(cache, slot.capabilities.contains(CAPABILITY_DEVICE_VIDEO_V1), now)
}

pub(crate) fn collect_slot_ready_frames(
    slot: &mut SessionSlot,
    cache: &mut DeviceFrameCache,
    now: Instant,
    max_frames: usize,
) -> (Vec<DeviceFrame>, Vec<PanelKey>) {
    slot.device.collect_ready_frames(
        cache,
        slot.capabilities.contains(CAPABILITY_DEVICE_VIDEO_V1),
        now,
        max_frames,
    )
}

pub(crate) fn apply_device_watch(st: &mut HubState, conn_id: u64, watch: DeviceWatch, now: Instant) {
    let (affected, kf_requested, supports_video) = {
        let Some(slot) = st.sessions.get_mut(&conn_id) else {
            return;
        };
        let (affected, kf_requested) = slot.device.replace_watches(watch.targets);
        (
            affected,
            kf_requested,
            slot.capabilities.contains(CAPABILITY_DEVICE_VIDEO_V1),
        )
    };
    recompute_device_demands(st, affected);
    if supports_video {
        for key in kf_requested {
            if let Some(group_id) = st.device_frames.has_h264_group(&key) {
                if let Some(slot) = st.sessions.get_mut(&conn_id) {
                    slot.device.rewind_h264_cursor(&key, Some(group_id));
                }
            } else {
                if let Some(slot) = st.sessions.get_mut(&conn_id) {
                    slot.device.rewind_h264_cursor(&key, None);
                }
                request_device_key_frame(st, &key, now);
            }
        }
    }
    if let Some(slot) = st.sessions.get(&conn_id)
        && !slot.outbound_paused
        && slot.device.has_ready_frames(&st.device_frames, supports_video, now)
    {
        slot.wake();
    }
}

pub(crate) fn apply_device_frame_ack(st: &mut HubState, conn_id: u64, ack: &DeviceFrameAck, now: Instant) {
    let tier_changed = st
        .sessions
        .get_mut(&conn_id)
        .is_some_and(|slot| slot.device.ack_frame(ack, now));
    if tier_changed {
        recompute_device_demands(st, [(ack.node_id.clone(), ack.panel_id.clone())]);
    }
}

pub(crate) fn on_device_ack_timeout(st: &mut HubState, key: &PanelKey, now: Instant) {
    recompute_device_demands(st, [key.clone()]);
    request_device_key_frame(st, key, now);
}

fn wake_device_watchers(st: &HubState, key: &PanelKey, now: Instant) {
    for slot in st.sessions.values() {
        if !slot.outbound_paused
            && slot.device.watch_target(key).is_some()
            && slot_has_ready_frames(slot, &st.device_frames, now)
        {
            slot.wake();
        }
    }
}

pub(crate) fn ingest_device_frame(st: &mut HubState, owned: Option<&str>, frame: DeviceFrame, now: Instant) -> bool {
    if owned != Some(frame.node_id.as_str()) {
        return false;
    }
    let key = (frame.node_id.clone(), frame.panel_id.clone());
    if !st.panel_heads.contains_key(&key) || (is_attended_desktop_id(&key.1) && !attended::can_cache(st, &key)) {
        return true;
    }
    if frame.is_video() {
        let is_key = frame.key_frame;
        match st.device_frames.insert_h264(frame) {
            H264InsertOutcome::Stored => {
                if is_key && let Some(kf) = st.device_key_frames.get_mut(&key) {
                    kf.on_key_frame_stored();
                }
                wake_device_watchers(st, &key, now);
            }
            H264InsertOutcome::Ignored => {}
            H264InsertOutcome::NeedsKeyFrame => {
                request_device_key_frame(st, &key, now);
            }
        }
    } else if st.device_frames.insert(frame) {
        wake_device_watchers(st, &key, now);
    }
    true
}

pub(crate) fn request_device_key_frame(st: &mut HubState, key: &PanelKey, now: Instant) {
    let is_h264_demand = st
        .device_demands
        .get(key)
        .is_some_and(|d| d.active_watchers > 0 && d.format == DeviceFrameFormat::H264 as i32);
    if !is_h264_demand {
        if let Some(state) = st.device_key_frames.get_mut(key) {
            state.on_key_frame_stored();
        }
        return;
    }
    if st.device_key_frames.entry(key.clone()).or_default().request(now) {
        recompute_device_demands(st, [key.clone()]);
    }
}

/// Sends each key frame request that the rate limit held back, when its interval has ended.
pub(crate) fn flush_deferred_key_frame_requests(st: &mut HubState, now: Instant) {
    for key in collect_due_key_frame_keys(&st.device_key_frames, now) {
        request_device_key_frame(st, &key, now);
    }
}

pub(crate) fn recompute_device_demands(st: &mut HubState, keys: impl IntoIterator<Item = PanelKey>) {
    let unique: HashSet<PanelKey> = keys.into_iter().collect();
    for key in unique {
        let demand = aggregate_demand_for_key(st, &key);
        let prev = st.device_demands.get(&key);
        let changed = match prev {
            Some(old) => old != &demand,
            None => demand.active_watchers > 0,
        };
        if !changed {
            continue;
        }
        if demand.active_watchers == 0 {
            st.device_demands.remove(&key);
            if is_attended_desktop_id(&key.1) {
                st.device_frames.remove_entry(&key);
            }
            if let Some(state) = st.device_key_frames.get_mut(&key) {
                state.on_watchers_cleared();
            }
        } else {
            st.device_demands.insert(key.clone(), demand.clone());
        }
        push_demand_to_owner(st, &key.0, demand);
    }
}

pub(crate) fn sync_node_device_demands(st: &mut HubState, node_id: &str) {
    let keys: HashSet<PanelKey> = st
        .sessions
        .values()
        .flat_map(|s| s.device.watched_keys())
        .filter(|k| k.0 == node_id)
        .collect();
    for key in keys {
        let demand = aggregate_demand_for_key(st, &key);
        if demand.active_watchers > 0 {
            st.device_demands.insert(key, demand.clone());
            push_demand_to_owner(st, node_id, demand);
        }
    }
}

pub(crate) fn on_node_device_disconnect(st: &mut HubState, node_id: &str) {
    st.device_frames.remove_node(node_id);
    st.device_demands.retain(|k, _| k.0 != node_id);
    st.device_key_frames.retain(|k, _| k.0 != node_id);
    for slot in st.sessions.values_mut() {
        slot.device.reset_node(node_id);
    }
}

pub(crate) fn prune_device_state(st: &mut HubState) {
    st.device_frames.retain_panels(&st.panel_heads);
    st.device_key_frames.retain(|k, _| st.panel_heads.contains_key(k));
    let gone: Vec<PanelKey> = st
        .device_demands
        .keys()
        .filter(|k| !st.panel_heads.contains_key(*k))
        .cloned()
        .collect();
    for key in gone {
        st.device_demands.remove(&key);
        push_demand_to_owner(st, &key.0, aggregate_device_watch_demand(&key.0, &key.1, []));
    }
}

fn aggregate_demand_for_key(st: &HubState, key: &PanelKey) -> DeviceWatchDemand {
    let mut all_watchers_video_capable = true;
    let attended = is_attended_desktop_id(&key.1);
    let targets: Vec<DeviceWatchTarget> = st
        .sessions
        .values()
        .filter_map(|slot| {
            if attended && slot.disconnect.load(std::sync::atomic::Ordering::Acquire) {
                return None;
            }
            let target = slot.device.effective_watch_target(key)?;
            if !slot.capabilities.contains(CAPABILITY_DEVICE_VIDEO_V1) {
                all_watchers_video_capable = false;
            }
            Some(target)
        })
        .collect();
    let mut demand = aggregate_device_watch_demand(&key.0, &key.1, targets.iter());
    if demand.active_watchers > 0 {
        let owner_video_capable = st
            .active_node_conn
            .get(&key.0)
            .and_then(|cid| st.sessions.get(cid))
            .is_some_and(|slot| slot.capabilities.contains(CAPABILITY_DEVICE_VIDEO_V1));
        if !all_watchers_video_capable || !owner_video_capable {
            demand.format = DeviceFrameFormat::Jpeg as i32;
            demand.max_fps = demand.max_fps.clamp(MIN_DEVICE_FPS, MAX_DEVICE_FPS);
        }
        demand.key_frame_epoch = if demand.format == DeviceFrameFormat::H264 as i32 {
            st.device_key_frames.get(key).map_or(0, |kf| kf.epoch)
        } else {
            0
        };
    }
    demand
}

fn push_demand_to_owner(st: &mut HubState, node_id: &str, demand: DeviceWatchDemand) {
    if let Some(&owner_cid) = st.active_node_conn.get(node_id)
        && let Some(owner_slot) = st.sessions.get_mut(&owner_cid)
    {
        if is_attended_desktop_id(&demand.panel_id) {
            attended::demand(owner_slot, demand);
        } else {
            owner_slot.push_control(EnvelopePayload::DeviceWatchDemand(demand));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use horizon_sync_protocol::DeviceFrameFormat;

    use super::*;
    use crate::frame_relay::FRAME_IN_FLIGHT_TIMEOUT as DEVICE_FRAME_IN_FLIGHT_TIMEOUT;

    fn mk_frame(panel: &str, rev: u64, size: usize) -> DeviceFrame {
        let mut data = vec![0xFF, 0xD8, 0xFF, 0xE0];
        data.resize(size.max(4), 0x42);
        DeviceFrame {
            node_id: "node-a".into(),
            panel_id: panel.into(),
            frame_rev: rev,
            framebuffer_width: 1_920,
            framebuffer_height: 1_080,
            encoded_width: 1_280,
            encoded_height: 720,
            format: DeviceFrameFormat::Jpeg as i32,
            data,
            captured_at_ms: rev * 100,
            key_frame: false,
            stream_id: 0,
        }
    }

    #[test]
    fn device_frame_cache_enforces_lru_cap_and_monotonic_revisions() {
        let mut cache = DeviceFrameCache::new(100);
        assert!(cache.insert(mk_frame("p1", 1, 40)));
        assert!(cache.insert(mk_frame("p2", 1, 40)));
        assert_eq!((cache.len(), cache.total_bytes()), (2, 80));

        // Touch p1 so p2 becomes least recently used.
        assert_eq!(
            cache.get_mut(&("node-a".into(), "p1".into())).map(|f| f.frame_rev),
            Some(1)
        );

        // Stale revision is ignored.
        assert!(!cache.insert(mk_frame("p1", 1, 40)));

        // Inserting p3 (40 bytes) evicts LRU p2, keeping p1 and p3.
        assert!(cache.insert(mk_frame("p3", 1, 40)));
        assert_eq!((cache.len(), cache.total_bytes()), (2, 80));
        assert!(cache.get_mut(&("node-a".into(), "p2".into())).is_none());
        assert!(cache.get_mut(&("node-a".into(), "p1".into())).is_some());
        assert!(cache.get_mut(&("node-a".into(), "p3".into())).is_some());

        // Newer revision replaces in-place without growing count.
        assert!(cache.insert(mk_frame("p1", 2, 50)));
        assert_eq!((cache.len(), cache.total_bytes()), (2, 90));

        // Removing node clears all entries and resets total_bytes to 0.
        cache.remove_node("node-a");
        assert_eq!((cache.len(), cache.total_bytes()), (0, 0));
    }

    #[test]
    fn device_slot_in_flight_recovers_after_timeout() {
        let mut cache = DeviceFrameCache::new(1_024);
        let mut slot = DeviceSlotState::default();
        let _ = slot.replace_watches(vec![DeviceWatchTarget {
            node_id: "node-a".into(),
            panel_id: "dev-1".into(),
            max_width: 1_280,
            max_height: 720,
            max_fps: 10,
            quality: 75,
            preferred_format: DeviceFrameFormat::Jpeg as i32,
            key_frame_epoch: 0,
        }]);

        let t0 = Instant::now();
        assert!(cache.insert(mk_frame("dev-1", 1, 64)));
        let (first, timed_out) = slot.collect_ready_frames(&mut cache, false, t0, 2);
        assert!(timed_out.is_empty());
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].frame_rev, 1);

        // Newer frame arrives while rev 1 is still unacknowledged: held before 3s timeout.
        assert!(cache.insert(mk_frame("dev-1", 2, 64)));
        assert!(
            slot.collect_ready_frames(&mut cache, false, t0 + Duration::from_secs(2), 2)
                .0
                .is_empty()
        );

        // Once the 3s stale-in-flight timeout elapses, rev 2 is released without an ACK.
        let (recovered, _) = slot.collect_ready_frames(&mut cache, false, t0 + DEVICE_FRAME_IN_FLIGHT_TIMEOUT, 2);
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].frame_rev, 2);
    }

    fn mk_h264(panel: &str, rev: u64, stream_id: u64, key_frame: bool, size: usize) -> DeviceFrame {
        let mut data = vec![0x00, 0x00, 0x00, 0x01, if key_frame { 0x65 } else { 0x41 }];
        data.resize(size.max(5), 0x33);
        DeviceFrame {
            node_id: "node-a".into(),
            panel_id: panel.into(),
            frame_rev: rev,
            framebuffer_width: 1_920,
            framebuffer_height: 1_080,
            encoded_width: 1_280,
            encoded_height: 720,
            format: DeviceFrameFormat::H264 as i32,
            data,
            captured_at_ms: rev * 33,
            key_frame,
            stream_id,
        }
    }

    #[test]
    fn h264_group_and_cursor_unit_tests() {
        // Count cap and byte cap drop the group and report NeedsKeyFrame.
        let mut cache = DeviceFrameCache::with_limits(512, 3, 256);
        assert_eq!(
            cache.insert_h264(mk_h264("p1", 1, 1, true, 64)),
            H264InsertOutcome::Stored
        );
        assert_eq!(
            cache.insert_h264(mk_h264("p1", 2, 1, false, 64)),
            H264InsertOutcome::Stored
        );
        assert_eq!(
            cache.insert_h264(mk_h264("p1", 3, 1, false, 64)),
            H264InsertOutcome::Stored
        );
        assert_eq!(cache.total_bytes(), 192);
        // 4th frame exceeds count cap (3) -> drops group and clears bytes.
        assert_eq!(
            cache.insert_h264(mk_h264("p1", 4, 1, false, 64)),
            H264InsertOutcome::NeedsKeyFrame
        );
        assert_eq!((cache.len(), cache.total_bytes()), (0, 0));

        // Byte cap (256) drops group on overflow.
        assert_eq!(
            cache.insert_h264(mk_h264("p1", 5, 1, true, 150)),
            H264InsertOutcome::Stored
        );
        assert_eq!(
            cache.insert_h264(mk_h264("p1", 6, 1, false, 150)),
            H264InsertOutcome::NeedsKeyFrame
        );
        assert_eq!((cache.len(), cache.total_bytes()), (0, 0));

        // New stream_id delta drops old group and asks for key frame; new key frame replaces group.
        assert_eq!(
            cache.insert_h264(mk_h264("p1", 7, 1, true, 64)),
            H264InsertOutcome::Stored
        );
        assert_eq!(
            cache.insert_h264(mk_h264("p1", 8, 2, false, 64)),
            H264InsertOutcome::NeedsKeyFrame
        );
        assert_eq!(cache.total_bytes(), 0);
        assert_eq!(
            cache.insert_h264(mk_h264("p1", 9, 2, true, 64)),
            H264InsertOutcome::Stored
        );

        // In-flight window of 8 delivers key frame + deltas in order, never skips, and resets on 3s timeout.
        let mut big_cache = DeviceFrameCache::new(65_536);
        assert_eq!(
            big_cache.insert_h264(mk_h264("dev-1", 1, 1, true, 64)),
            H264InsertOutcome::Stored
        );
        for rev in 2..=12u64 {
            assert_eq!(
                big_cache.insert_h264(mk_h264("dev-1", rev, 1, false, 64)),
                H264InsertOutcome::Stored
            );
        }
        let mut slot = DeviceSlotState::default();
        let _ = slot.replace_watches(vec![DeviceWatchTarget {
            node_id: "node-a".into(),
            panel_id: "dev-1".into(),
            max_width: 1_280,
            max_height: 720,
            max_fps: 15,
            quality: 75,
            preferred_format: DeviceFrameFormat::H264 as i32,
            key_frame_epoch: 0,
        }]);
        let t0 = Instant::now();
        // Subscriber without device-video-v1 receives nothing.
        assert!(slot.collect_ready_frames(&mut big_cache, false, t0, 16).0.is_empty());

        // Eligible subscriber receives exactly 8 frames (window cap), revs 1..=8 in order.
        let (batch1, to1) = slot.collect_ready_frames(&mut big_cache, true, t0, 16);
        assert!(to1.is_empty());
        let revs1: Vec<u64> = batch1.iter().map(|f| f.frame_rev).collect();
        assert_eq!(revs1, (1..=8).collect::<Vec<_>>());
        assert!(slot.collect_ready_frames(&mut big_cache, true, t0, 16).0.is_empty());

        // Acking rev 2 opens 2 slots and delivers revs 9 and 10 in order.
        slot.ack_frame(
            &DeviceFrameAck {
                node_id: "node-a".into(),
                panel_id: "dev-1".into(),
                frame_rev: 2,
            },
            t0 + Duration::from_millis(20),
        );
        let (batch2, _) = slot.collect_ready_frames(&mut big_cache, true, t0 + Duration::from_millis(50), 16);
        assert_eq!(batch2.iter().map(|f| f.frame_rev).collect::<Vec<_>>(), vec![9, 10]);

        // 3s timeout resets cursor to NeedsKeyFrame and skips the stale group until a new key frame arrives.
        let (batch3, timed_out) =
            slot.collect_ready_frames(&mut big_cache, true, t0 + DEVICE_FRAME_IN_FLIGHT_TIMEOUT, 16);
        assert!(batch3.is_empty());
        assert_eq!(timed_out, vec![("node-a".into(), "dev-1".into())]);
        assert!(
            slot.collect_ready_frames(&mut big_cache, true, t0 + Duration::from_secs(4), 16)
                .0
                .is_empty()
        );

        // New key frame (rev 13) unblocks the lagging subscriber from that key frame.
        assert_eq!(
            big_cache.insert_h264(mk_h264("dev-1", 13, 1, true, 64)),
            H264InsertOutcome::Stored
        );
        assert_eq!(
            big_cache.insert_h264(mk_h264("dev-1", 14, 1, false, 64)),
            H264InsertOutcome::Stored
        );
        let (recovered, _) = slot.collect_ready_frames(&mut big_cache, true, t0 + Duration::from_secs(4), 16);
        assert_eq!(recovered.iter().map(|f| f.frame_rev).collect::<Vec<_>>(), vec![13, 14]);
    }

    #[test]
    fn has_ready_frames_tracks_jpeg_in_flight_h264_window_and_timeouts() {
        let mut cache = DeviceFrameCache::new(65_536);
        let mut slot = DeviceSlotState::default();
        let t0 = Instant::now();
        assert!(!slot.has_ready_frames(&cache, true, t0));

        let _ = slot.replace_watches(vec![DeviceWatchTarget {
            node_id: "node-a".into(),
            panel_id: "dev-1".into(),
            max_width: 1_280,
            max_height: 720,
            max_fps: 30,
            quality: 75,
            preferred_format: DeviceFrameFormat::H264 as i32,
            key_frame_epoch: 0,
        }]);
        assert!(!slot.has_ready_frames(&cache, true, t0));

        assert_eq!(
            cache.insert_h264(mk_h264("dev-1", 1, 1, true, 64)),
            H264InsertOutcome::Stored
        );
        for rev in 2..=10u64 {
            assert_eq!(
                cache.insert_h264(mk_h264("dev-1", rev, 1, false, 64)),
                H264InsertOutcome::Stored
            );
        }
        assert!(!slot.has_ready_frames(&cache, false, t0));
        assert!(slot.has_ready_frames(&cache, true, t0));

        // Draining the full 8-frame window makes has_ready_frames false until an ACK or timeout.
        let (batch, _) = slot.collect_ready_frames(&mut cache, true, t0, 8);
        assert_eq!(batch.len(), 8);
        assert!(!slot.has_ready_frames(&cache, true, t0 + Duration::from_millis(50)));

        // Timeout reports ready so collect_ready_frames can reset cursor and request a key frame.
        assert!(slot.has_ready_frames(&cache, true, t0 + DEVICE_FRAME_IN_FLIGHT_TIMEOUT));

        // An ACK re-opens the window immediately.
        slot.ack_frame(
            &DeviceFrameAck {
                node_id: "node-a".into(),
                panel_id: "dev-1".into(),
                frame_rev: 1,
            },
            t0 + Duration::from_millis(20),
        );
        assert!(slot.has_ready_frames(&cache, true, t0 + Duration::from_millis(50)));
        let (next, _) = slot.collect_ready_frames(&mut cache, true, t0 + Duration::from_millis(50), 8);
        assert_eq!(next.len(), 1);
        assert!(!slot.has_ready_frames(&cache, true, t0 + Duration::from_millis(50)));
    }
}
