use std::collections::{HashMap, HashSet};
use std::time::Instant;

use horizon_sync_protocol::{
    BrowserFrame, BrowserFrameAck, BrowserFrameFormat, BrowserWatch, BrowserWatchDemand, BrowserWatchTarget,
    CAPABILITY_BROWSER_VIDEO_V1, EnvelopePayload, MAX_BROWSER_HUB_FRAME_BYTES, aggregate_browser_watch_demand,
};

use crate::frame_relay::{FrameCache, FramePacer, H264InsertOutcome, PanelKey, RelayFrame, collect_due_key_frame_keys};
use crate::server::HubState;
use crate::session::SessionSlot;

impl RelayFrame for BrowserFrame {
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
        BrowserFrameFormat::try_from(self.format).ok() == Some(BrowserFrameFormat::H264)
    }

    fn key_frame(&self) -> bool {
        self.key_frame
    }

    fn stream_id(&self) -> u64 {
        self.stream_id
    }
}

/// Bounded, RAM-only cache for [`BrowserFrame`]s.
pub(crate) type BrowserFrameCache = FrameCache<BrowserFrame>;

impl Default for BrowserFrameCache {
    fn default() -> Self {
        Self::new(MAX_BROWSER_HUB_FRAME_BYTES)
    }
}

/// Per-subscriber browser watch state, JPEG/WebP 1-in-flight pacer, and H.264 group cursors.
#[derive(Default)]
pub(crate) struct BrowserSlotState {
    watches: HashMap<PanelKey, BrowserWatchTarget>,
    pacer: FramePacer,
}

impl BrowserSlotState {
    pub(crate) fn replace_watches(&mut self, targets: Vec<BrowserWatchTarget>) -> (Vec<PanelKey>, Vec<PanelKey>) {
        let mut affected: HashSet<PanelKey> = self.watches.keys().cloned().collect();
        let mut key_frame_requested = Vec::new();
        self.watches.clear();
        for target in targets {
            let key = (target.node_id.clone(), target.panel_id.clone());
            affected.insert(key.clone());
            let prefers_h264 = target.preferred_format == BrowserFrameFormat::H264 as i32;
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

    pub(crate) fn watch_target(&self, key: &PanelKey) -> Option<&BrowserWatchTarget> {
        self.watches.get(key)
    }

    pub(crate) fn effective_watch_target(&self, key: &PanelKey) -> Option<BrowserWatchTarget> {
        let target = self.watches.get(key)?;
        Some(self.pacer.adaptive_quality(key).scale_browser_target(target))
    }

    pub(crate) fn ack_frame(&mut self, ack: &BrowserFrameAck, now: Instant) -> bool {
        let key = (ack.node_id.clone(), ack.panel_id.clone());
        self.pacer.ack(&key, ack.frame_rev, now)
    }

    pub(crate) fn has_ready_frames(
        &self,
        cache: &BrowserFrameCache,
        supports_browser_video: bool,
        now: Instant,
    ) -> bool {
        let watched = self
            .watches
            .iter()
            .map(|(k, t)| (k, t.preferred_format == BrowserFrameFormat::H264 as i32));
        self.pacer.has_ready_frames(cache, watched, supports_browser_video, now)
    }

    pub(crate) fn collect_ready_frames(
        &mut self,
        cache: &mut BrowserFrameCache,
        supports_browser_video: bool,
        now: Instant,
        max_frames: usize,
    ) -> (Vec<BrowserFrame>, Vec<PanelKey>) {
        let watched: Vec<(PanelKey, bool)> = self
            .watches
            .iter()
            .map(|(k, t)| (k.clone(), t.preferred_format == BrowserFrameFormat::H264 as i32))
            .collect();
        self.pacer
            .collect_ready_frames(cache, watched, supports_browser_video, now, max_frames)
    }

    pub(crate) fn reset_node(&mut self, node_id: &str) {
        self.pacer.reset_node(node_id);
    }
}

pub(crate) fn slot_has_ready_browser_frames(slot: &SessionSlot, cache: &BrowserFrameCache, now: Instant) -> bool {
    slot.browser
        .has_ready_frames(cache, slot.capabilities.contains(CAPABILITY_BROWSER_VIDEO_V1), now)
}

pub(crate) fn collect_slot_ready_browser_frames(
    slot: &mut SessionSlot,
    cache: &mut BrowserFrameCache,
    now: Instant,
    max_frames: usize,
) -> (Vec<BrowserFrame>, Vec<PanelKey>) {
    slot.browser.collect_ready_frames(
        cache,
        slot.capabilities.contains(CAPABILITY_BROWSER_VIDEO_V1),
        now,
        max_frames,
    )
}

pub(crate) fn apply_browser_watch(st: &mut HubState, conn_id: u64, watch: BrowserWatch, now: Instant) {
    let (affected, kf_requested, supports_video) = {
        let Some(slot) = st.sessions.get_mut(&conn_id) else {
            return;
        };
        let (affected, kf_requested) = slot.browser.replace_watches(watch.targets);
        (
            affected,
            kf_requested,
            slot.capabilities.contains(CAPABILITY_BROWSER_VIDEO_V1),
        )
    };
    recompute_browser_demands(st, affected);
    if supports_video {
        for key in kf_requested {
            if let Some(group_id) = st.browser_frames.has_h264_group(&key) {
                if let Some(slot) = st.sessions.get_mut(&conn_id) {
                    slot.browser.rewind_h264_cursor(&key, Some(group_id));
                }
            } else {
                if let Some(slot) = st.sessions.get_mut(&conn_id) {
                    slot.browser.rewind_h264_cursor(&key, None);
                }
                request_browser_key_frame(st, &key, now);
            }
        }
    }
    if let Some(slot) = st.sessions.get(&conn_id)
        && !slot.outbound_paused
        && slot.browser.has_ready_frames(&st.browser_frames, supports_video, now)
    {
        slot.wake();
    }
}

pub(crate) fn apply_browser_frame_ack(st: &mut HubState, conn_id: u64, ack: &BrowserFrameAck, now: Instant) {
    let tier_changed = st
        .sessions
        .get_mut(&conn_id)
        .is_some_and(|slot| slot.browser.ack_frame(ack, now));
    if tier_changed {
        recompute_browser_demands(st, [(ack.node_id.clone(), ack.panel_id.clone())]);
    }
}

pub(crate) fn on_browser_ack_timeout(st: &mut HubState, key: &PanelKey, now: Instant) {
    recompute_browser_demands(st, [key.clone()]);
    request_browser_key_frame(st, key, now);
}

fn wake_browser_watchers(st: &HubState, key: &PanelKey, now: Instant) {
    for slot in st.sessions.values() {
        if !slot.outbound_paused
            && slot.browser.watch_target(key).is_some()
            && slot_has_ready_browser_frames(slot, &st.browser_frames, now)
        {
            slot.wake();
        }
    }
}

pub(crate) fn ingest_browser_frame(st: &mut HubState, owned: Option<&str>, frame: BrowserFrame, now: Instant) -> bool {
    if owned != Some(frame.node_id.as_str()) {
        return false;
    }
    let key = (frame.node_id.clone(), frame.panel_id.clone());
    if !st.panel_heads.contains_key(&key) {
        return true;
    }
    if frame.is_video() {
        let is_key = frame.key_frame;
        match st.browser_frames.insert_h264(frame) {
            H264InsertOutcome::Stored => {
                if is_key && let Some(kf) = st.browser_key_frames.get_mut(&key) {
                    kf.on_key_frame_stored();
                }
                wake_browser_watchers(st, &key, now);
            }
            H264InsertOutcome::Ignored => {}
            H264InsertOutcome::NeedsKeyFrame => {
                request_browser_key_frame(st, &key, now);
            }
        }
    } else if st.browser_frames.insert(frame) {
        wake_browser_watchers(st, &key, now);
    }
    true
}

pub(crate) fn request_browser_key_frame(st: &mut HubState, key: &PanelKey, now: Instant) {
    let is_h264_demand = st
        .browser_demands
        .get(key)
        .is_some_and(|d| d.active_watchers > 0 && d.format == BrowserFrameFormat::H264 as i32);
    if !is_h264_demand {
        if let Some(state) = st.browser_key_frames.get_mut(key) {
            state.on_key_frame_stored();
        }
        return;
    }
    if st.browser_key_frames.entry(key.clone()).or_default().request(now) {
        recompute_browser_demands(st, [key.clone()]);
    }
}

/// Sends each browser key frame request that the rate limit held back, when its interval has ended.
pub(crate) fn flush_deferred_browser_key_frame_requests(st: &mut HubState, now: Instant) {
    for key in collect_due_key_frame_keys(&st.browser_key_frames, now) {
        request_browser_key_frame(st, &key, now);
    }
}

pub(crate) fn recompute_browser_demands(st: &mut HubState, keys: impl IntoIterator<Item = PanelKey>) {
    let unique: HashSet<PanelKey> = keys.into_iter().collect();
    for key in unique {
        let demand = aggregate_demand_for_key(st, &key);
        let prev = st.browser_demands.get(&key);
        let changed = match prev {
            Some(old) => old != &demand,
            None => demand.active_watchers > 0,
        };
        if !changed {
            continue;
        }
        if demand.active_watchers == 0 {
            st.browser_demands.remove(&key);
            if let Some(state) = st.browser_key_frames.get_mut(&key) {
                state.on_watchers_cleared();
            }
        } else {
            st.browser_demands.insert(key.clone(), demand.clone());
        }
        push_demand_to_owner(st, &key.0, demand);
    }
}

pub(crate) fn sync_node_browser_demands(st: &mut HubState, node_id: &str) {
    let keys: HashSet<PanelKey> = st
        .sessions
        .values()
        .flat_map(|s| s.browser.watched_keys())
        .filter(|k| k.0 == node_id)
        .collect();
    for key in keys {
        let demand = aggregate_demand_for_key(st, &key);
        if demand.active_watchers > 0 {
            st.browser_demands.insert(key, demand.clone());
            push_demand_to_owner(st, node_id, demand);
        }
    }
}

pub(crate) fn on_node_disconnect(st: &mut HubState, node_id: &str) {
    st.browser_frames.remove_node(node_id);
    st.browser_demands.retain(|k, _| k.0 != node_id);
    st.browser_key_frames.retain(|k, _| k.0 != node_id);
    for slot in st.sessions.values_mut() {
        slot.browser.reset_node(node_id);
    }
}

pub(crate) fn prune_browser_state(st: &mut HubState) {
    st.browser_frames.retain_panels(&st.panel_heads);
    st.browser_key_frames.retain(|k, _| st.panel_heads.contains_key(k));
    let gone: Vec<PanelKey> = st
        .browser_demands
        .keys()
        .filter(|k| !st.panel_heads.contains_key(*k))
        .cloned()
        .collect();
    for key in gone {
        st.browser_demands.remove(&key);
        push_demand_to_owner(st, &key.0, aggregate_browser_watch_demand(&key.0, &key.1, []));
    }
}

fn aggregate_demand_for_key(st: &HubState, key: &PanelKey) -> BrowserWatchDemand {
    let mut all_watchers_video_capable = true;
    let targets: Vec<BrowserWatchTarget> = st
        .sessions
        .values()
        .filter_map(|slot| {
            let target = slot.browser.effective_watch_target(key)?;
            if !slot.capabilities.contains(CAPABILITY_BROWSER_VIDEO_V1) {
                all_watchers_video_capable = false;
            }
            Some(target)
        })
        .collect();
    let mut demand = aggregate_browser_watch_demand(&key.0, &key.1, targets.iter());
    if demand.active_watchers > 0 {
        let owner_video_capable = st
            .active_node_conn
            .get(&key.0)
            .and_then(|cid| st.sessions.get(cid))
            .is_some_and(|slot| slot.capabilities.contains(CAPABILITY_BROWSER_VIDEO_V1));
        if demand.format == BrowserFrameFormat::H264 as i32 && (!all_watchers_video_capable || !owner_video_capable) {
            demand.format = BrowserFrameFormat::Jpeg as i32;
        }
        demand.key_frame_epoch = if demand.format == BrowserFrameFormat::H264 as i32 {
            st.browser_key_frames.get(key).map_or(0, |kf| kf.epoch)
        } else {
            0
        };
    }
    demand
}

fn push_demand_to_owner(st: &mut HubState, node_id: &str, demand: BrowserWatchDemand) {
    if let Some(&owner_cid) = st.active_node_conn.get(node_id)
        && let Some(owner_slot) = st.sessions.get_mut(&owner_cid)
    {
        owner_slot.push_control(EnvelopePayload::BrowserWatchDemand(demand));
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use horizon_sync_protocol::BrowserFrameFormat;

    use super::*;
    use crate::frame_relay::{FRAME_IN_FLIGHT_TIMEOUT as BROWSER_FRAME_IN_FLIGHT_TIMEOUT, H264_IN_FLIGHT_WINDOW};

    fn mk_frame(panel: &str, rev: u64, size: usize) -> BrowserFrame {
        let mut data = vec![0xFF, 0xD8, 0xFF, 0xE0];
        data.resize(size.max(4), 0x42);
        BrowserFrame {
            node_id: "node-a".into(),
            panel_id: panel.into(),
            frame_rev: rev,
            viewport_width: 800,
            viewport_height: 600,
            format: BrowserFrameFormat::Jpeg as i32,
            data,
            captured_at_ms: rev * 100,
            dirty_rect: None,
            key_frame: false,
            stream_id: 0,
            scroll_overlay: None,
            field_focus: 0,
        }
    }

    #[test]
    fn browser_frame_cache_enforces_lru_cap_and_monotonic_revisions() {
        let mut cache = BrowserFrameCache::new(100);
        assert!(cache.insert(mk_frame("p1", 1, 40)));
        assert!(cache.insert(mk_frame("p2", 1, 40)));
        assert_eq!((cache.len(), cache.total_bytes()), (2, 80));

        // Touch p1 so p2 becomes least recently used
        assert_eq!(
            cache.get_mut(&("node-a".into(), "p1".into())).map(|f| f.frame_rev),
            Some(1)
        );

        // Stale revision is ignored
        assert!(!cache.insert(mk_frame("p1", 1, 40)));

        // Inserting p3 (40 bytes) evicts LRU p2, keeping p1 and p3
        assert!(cache.insert(mk_frame("p3", 1, 40)));
        assert_eq!((cache.len(), cache.total_bytes()), (2, 80));
        assert!(cache.get_mut(&("node-a".into(), "p2".into())).is_none());
        assert!(cache.get_mut(&("node-a".into(), "p1".into())).is_some());
        assert!(cache.get_mut(&("node-a".into(), "p3".into())).is_some());

        // Newer revision replaces in-place without growing count
        assert!(cache.insert(mk_frame("p1", 2, 50)));
        assert_eq!((cache.len(), cache.total_bytes()), (2, 90));

        // Removing node clears all entries and resets total_bytes to 0
        cache.remove_node("node-a");
        assert_eq!((cache.len(), cache.total_bytes()), (0, 0));
    }

    fn mk_h264(panel: &str, rev: u64, stream_id: u64, key_frame: bool, size: usize) -> BrowserFrame {
        let mut data = vec![0x00, 0x00, 0x00, 0x01, if key_frame { 0x65 } else { 0x41 }];
        data.resize(size.max(5), 0x33);
        BrowserFrame {
            node_id: "node-a".into(),
            panel_id: panel.into(),
            frame_rev: rev,
            viewport_width: 1_280,
            viewport_height: 720,
            format: BrowserFrameFormat::H264 as i32,
            data,
            captured_at_ms: rev * 50,
            dirty_rect: None,
            key_frame,
            stream_id,
            scroll_overlay: None,
            field_focus: 0,
        }
    }

    #[test]
    fn browser_h264_group_and_cursor_unit_tests() {
        // Count cap and byte cap drop the group and report NeedsKeyFrame.
        let mut cache = BrowserFrameCache::with_limits(512, 3, 256);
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
        assert_eq!(
            cache.insert_h264(mk_h264("p1", 4, 1, false, 64)),
            H264InsertOutcome::NeedsKeyFrame
        );
        assert_eq!((cache.len(), cache.total_bytes()), (0, 0));

        // Byte cap drops group on overflow.
        assert_eq!(
            cache.insert_h264(mk_h264("p1", 5, 1, true, 150)),
            H264InsertOutcome::Stored
        );
        assert_eq!(
            cache.insert_h264(mk_h264("p1", 6, 1, false, 150)),
            H264InsertOutcome::NeedsKeyFrame
        );
        assert_eq!((cache.len(), cache.total_bytes()), (0, 0));
    }

    #[test]
    fn browser_h264_cursor_window_and_timeout_unit_tests() {
        // In-flight window of 8 delivers key frame + deltas in order, never skips, and resets on 3s timeout.
        let mut big_cache = BrowserFrameCache::new(65_536);
        assert_eq!(
            big_cache.insert_h264(mk_h264("br-1", 1, 1, true, 64)),
            H264InsertOutcome::Stored
        );
        for rev in 2..=12u64 {
            assert_eq!(
                big_cache.insert_h264(mk_h264("br-1", rev, 1, false, 64)),
                H264InsertOutcome::Stored
            );
        }
        let mut slot = BrowserSlotState::default();
        let _ = slot.replace_watches(vec![BrowserWatchTarget {
            node_id: "node-a".into(),
            panel_id: "br-1".into(),
            max_width: 1_280,
            max_height: 720,
            max_fps: 20,
            quality: 75,
            preferred_format: BrowserFrameFormat::H264 as i32,
            key_frame_epoch: 0,
        }]);
        let t0 = Instant::now();
        // Subscriber without browser-video-v1 receives nothing.
        assert!(slot.collect_ready_frames(&mut big_cache, false, t0, 16).0.is_empty());

        // Eligible subscriber receives exactly 8 frames (window cap), revs 1..=8 in order.
        let (batch1, to1) = slot.collect_ready_frames(&mut big_cache, true, t0, 16);
        assert!(to1.is_empty());
        assert_eq!(
            batch1.iter().map(|f| f.frame_rev).collect::<Vec<_>>(),
            (1..=8).collect::<Vec<_>>()
        );
        assert!(slot.collect_ready_frames(&mut big_cache, true, t0, 16).0.is_empty());

        // Acking rev 2 opens 2 slots and delivers revs 9 and 10 in order.
        slot.ack_frame(
            &BrowserFrameAck {
                node_id: "node-a".into(),
                panel_id: "br-1".into(),
                frame_rev: 2,
            },
            t0 + Duration::from_millis(20),
        );
        let (batch2, _) = slot.collect_ready_frames(&mut big_cache, true, t0 + Duration::from_millis(50), 16);
        assert_eq!(batch2.iter().map(|f| f.frame_rev).collect::<Vec<_>>(), vec![9, 10]);

        // 3s timeout resets cursor to NeedsKeyFrame and skips the stale group until a new key frame arrives.
        let (batch3, timed_out) =
            slot.collect_ready_frames(&mut big_cache, true, t0 + BROWSER_FRAME_IN_FLIGHT_TIMEOUT, 16);
        assert!(batch3.is_empty());
        assert_eq!(timed_out, vec![("node-a".into(), "br-1".into())]);
        assert!(
            slot.collect_ready_frames(&mut big_cache, true, t0 + Duration::from_secs(4), 16)
                .0
                .is_empty()
        );

        // New key frame (rev 13) unblocks the lagging subscriber from that key frame.
        assert_eq!(
            big_cache.insert_h264(mk_h264("br-1", 13, 1, true, 64)),
            H264InsertOutcome::Stored
        );
        assert_eq!(
            big_cache.insert_h264(mk_h264("br-1", 14, 1, false, 64)),
            H264InsertOutcome::Stored
        );
        let (recovered, _) = slot.collect_ready_frames(&mut big_cache, true, t0 + Duration::from_secs(4), 16);
        assert_eq!(recovered.iter().map(|f| f.frame_rev).collect::<Vec<_>>(), vec![13, 14]);
    }

    #[test]
    fn browser_has_ready_frames_tracks_jpeg_in_flight_h264_window_and_timeouts() {
        let t0 = Instant::now();
        let mut cache = BrowserFrameCache::new(65_536);
        let mut slot = BrowserSlotState::default();
        let _ = slot.replace_watches(vec![BrowserWatchTarget {
            node_id: "node-a".into(),
            panel_id: "br-1".into(),
            max_width: 1_280,
            max_height: 720,
            max_fps: 20,
            quality: 75,
            preferred_format: BrowserFrameFormat::H264 as i32,
            key_frame_epoch: 0,
        }]);
        assert!(!slot.has_ready_frames(&cache, true, t0));

        assert_eq!(
            cache.insert_h264(mk_h264("br-1", 1, 1, true, 64)),
            H264InsertOutcome::Stored
        );
        for rev in 2..=10u64 {
            assert_eq!(
                cache.insert_h264(mk_h264("br-1", rev, 1, false, 64)),
                H264InsertOutcome::Stored
            );
        }
        assert!(slot.has_ready_frames(&cache, true, t0));
        assert!(!slot.has_ready_frames(&cache, false, t0));

        let (batch, _) = slot.collect_ready_frames(&mut cache, true, t0, H264_IN_FLIGHT_WINDOW);
        assert_eq!(batch.len(), H264_IN_FLIGHT_WINDOW);
        assert!(!slot.has_ready_frames(&cache, true, t0));
        assert!(slot.has_ready_frames(&cache, true, t0 + BROWSER_FRAME_IN_FLIGHT_TIMEOUT));

        slot.ack_frame(
            &BrowserFrameAck {
                node_id: "node-a".into(),
                panel_id: "br-1".into(),
                frame_rev: 8,
            },
            t0 + Duration::from_millis(5),
        );
        assert!(slot.has_ready_frames(&cache, true, t0 + Duration::from_millis(5)));
    }

    #[test]
    fn browser_slot_abr_scales_effective_watch_target_on_sustained_high_rtt_and_timeout() {
        let t0 = Instant::now();
        let key = ("node-a".to_string(), "br-1".to_string());
        let mut cache = BrowserFrameCache::new(65_536);
        let mut slot = BrowserSlotState::default();
        let _ = slot.replace_watches(vec![BrowserWatchTarget {
            node_id: "node-a".into(),
            panel_id: "br-1".into(),
            max_width: 1_600,
            max_height: 900,
            max_fps: 20,
            quality: 80,
            preferred_format: BrowserFrameFormat::H264 as i32,
            key_frame_epoch: 0,
        }]);
        assert_eq!(slot.effective_watch_target(&key).map(|t| t.quality), Some(80));

        // Establish a clean 25 ms baseline RTT on frame 1, then send and ACK
        // frames with 260 ms queuing bloat across > 1.5 s -> steps down to Tier 1.
        assert_eq!(
            cache.insert_h264(mk_h264("br-1", 1, 1, true, 64)),
            H264InsertOutcome::Stored
        );
        let (sent0, _) = slot.collect_ready_frames(&mut cache, true, t0, 8);
        assert_eq!(sent0.len(), 1);
        assert!(!slot.ack_frame(
            &BrowserFrameAck {
                node_id: "node-a".into(),
                panel_id: "br-1".into(),
                frame_rev: 1,
            },
            t0 + Duration::from_millis(25),
        ));

        let mut tier_changed = false;
        for rev in 2..=8u64 {
            let sent_at = t0 + Duration::from_millis((rev - 1) * 400);
            assert_eq!(
                cache.insert_h264(mk_h264("br-1", rev, 1, false, 64)),
                H264InsertOutcome::Stored
            );
            let (sent, _) = slot.collect_ready_frames(&mut cache, true, sent_at, 8);
            assert_eq!(sent.len(), 1);
            if slot.ack_frame(
                &BrowserFrameAck {
                    node_id: "node-a".into(),
                    panel_id: "br-1".into(),
                    frame_rev: rev,
                },
                sent_at + Duration::from_millis(260),
            ) {
                tier_changed = true;
            }
        }
        assert!(tier_changed, "sustained queuing bloat must step down ABR tier");
        let t1 = slot.effective_watch_target(&key).expect("target");
        assert_eq!((t1.max_width, t1.max_height, t1.quality), (1_600, 900, 66));

        // Timeout drops 2 more tiers immediately to Tier 3 (65% dims, 45% quality, 60% fps).
        let send_t = t0 + Duration::from_secs(6);
        assert_eq!(
            cache.insert_h264(mk_h264("br-1", 9, 1, false, 64)),
            H264InsertOutcome::Stored
        );
        let (sent, _) = slot.collect_ready_frames(&mut cache, true, send_t, 8);
        assert_eq!(sent.len(), 1);
        let (_, timed_out) = slot.collect_ready_frames(&mut cache, true, send_t + BROWSER_FRAME_IN_FLIGHT_TIMEOUT, 8);
        assert_eq!(timed_out, vec![key.clone()]);
        let t3 = slot.effective_watch_target(&key).expect("target");
        assert!(t3.max_width < 1_600 && t3.quality < 50 && t3.max_fps < 20);
    }
}
