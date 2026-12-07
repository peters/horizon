use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    CAPABILITY_DEVICE_VIDEO_V1, DeviceFrame, DeviceFrameAck, DeviceFrameFormat, DeviceWatch, DeviceWatchDemand,
    DeviceWatchTarget, EnvelopePayload, MAX_DEVICE_FPS, MAX_DEVICE_HUB_FRAME_BYTES, MIN_DEVICE_FPS,
    aggregate_device_watch_demand,
};

use crate::browser::PanelKey;
use crate::server::HubState;

/// Maximum time a subscriber's in-flight device frame can remain unacknowledged before
/// the hub recovers (JPEG releases the newer revision; H.264 resets to needing a key frame).
const DEVICE_FRAME_IN_FLIGHT_TIMEOUT: Duration = Duration::from_secs(3);

/// Maximum number of frames (key frame plus deltas) retained in one panel's H.264 group.
pub(crate) const MAX_DEVICE_H264_GROUP_FRAMES: usize = 120;

/// Maximum encoded payload bytes retained in one panel's H.264 group (inside `MAX_DEVICE_HUB_FRAME_BYTES`).
pub(crate) const MAX_DEVICE_H264_GROUP_BYTES: usize = 8 * 1024 * 1024;

/// Maximum unacknowledged H.264 frames in flight per subscriber per panel so 30 fps is reachable.
pub(crate) const DEVICE_H264_IN_FLIGHT_WINDOW: usize = 8;

/// Minimum interval between hub-to-node H.264 key frame requests for one panel.
const DEVICE_KEY_FRAME_REQUEST_INTERVAL: Duration = Duration::from_secs(1);

/// Per-panel hub-side key frame request epoch and rate-limit state.
#[derive(Default)]
pub(crate) struct PanelKeyFrameState {
    pub(crate) epoch: u64,
    pub(crate) needs_key_frame: bool,
    pub(crate) last_requested_at: Option<Instant>,
}

/// Ordered RAM-only H.264 group: `frames[0]` is always a key frame and `frames[1..]` are deltas.
pub(crate) struct H264Group {
    pub(crate) group_id: u64,
    pub(crate) stream_id: u64,
    pub(crate) frames: Vec<DeviceFrame>,
    pub(crate) bytes: usize,
}

impl H264Group {
    fn latest_rev(&self) -> u64 {
        self.frames.last().map_or(0, |f| f.frame_rev)
    }
}

pub(crate) enum DeviceCacheEntry {
    Jpeg(DeviceFrame),
    H264(H264Group),
}

impl DeviceCacheEntry {
    fn bytes(&self) -> usize {
        match self {
            Self::Jpeg(f) => f.data.len(),
            Self::H264(g) => g.bytes,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum H264InsertOutcome {
    Stored,
    Ignored,
    NeedsKeyFrame,
}

/// Bounded, RAM-only cache for [`DeviceFrame`]s.
///
/// Device frames are never persisted to `SQLite`. For JPEG, each `(node_id, panel_id)` keeps only
/// the newest `frame_rev`. For H.264, each `(node_id, panel_id)` keeps one bounded group (newest
/// key frame plus ordered deltas). Total encoded payload bytes across all panels stay within
/// `max_bytes` using LRU eviction.
pub(crate) struct DeviceFrameCache {
    max_bytes: usize,
    max_group_frames: usize,
    max_group_bytes: usize,
    total_bytes: usize,
    tick: u64,
    next_group_id: u64,
    entries: HashMap<PanelKey, (DeviceCacheEntry, u64)>,
}

impl Default for DeviceFrameCache {
    fn default() -> Self {
        Self::new(MAX_DEVICE_HUB_FRAME_BYTES)
    }
}

impl DeviceFrameCache {
    pub(crate) fn new(max_bytes: usize) -> Self {
        Self::with_limits(
            max_bytes,
            MAX_DEVICE_H264_GROUP_FRAMES,
            MAX_DEVICE_H264_GROUP_BYTES.min(max_bytes),
        )
    }

    pub(crate) fn with_limits(max_bytes: usize, max_group_frames: usize, max_group_bytes: usize) -> Self {
        Self {
            max_bytes,
            max_group_frames: max_group_frames.max(1),
            max_group_bytes: max_group_bytes.min(max_bytes),
            total_bytes: 0,
            tick: 0,
            next_group_id: 0,
            entries: HashMap::new(),
        }
    }

    pub(crate) fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn insert(&mut self, frame: DeviceFrame) -> bool {
        let key = (frame.node_id.clone(), frame.panel_id.clone());
        let new_bytes = frame.data.len();
        if new_bytes > self.max_bytes {
            return false;
        }
        if let Some((prev, _)) = self.entries.get(&key) {
            if let DeviceCacheEntry::Jpeg(prev_jpeg) = prev
                && frame.frame_rev <= prev_jpeg.frame_rev
            {
                return false;
            }
            self.total_bytes = self.total_bytes.saturating_sub(prev.bytes());
        }
        self.tick = self.tick.saturating_add(1);
        let stamp = self.tick;
        self.total_bytes = self.total_bytes.saturating_add(new_bytes);
        self.entries.insert(key, (DeviceCacheEntry::Jpeg(frame), stamp));
        self.evict_lru();
        true
    }

    pub(crate) fn insert_h264(&mut self, frame: DeviceFrame) -> H264InsertOutcome {
        let key = (frame.node_id.clone(), frame.panel_id.clone());
        let new_bytes = frame.data.len();
        let group_byte_cap = self.max_group_bytes.min(self.max_bytes);
        if new_bytes > group_byte_cap {
            self.remove_entry(&key);
            return H264InsertOutcome::NeedsKeyFrame;
        }
        if frame.key_frame {
            if let Some((DeviceCacheEntry::H264(prev), _)) = self.entries.get(&key)
                && prev.stream_id == frame.stream_id
                && frame.frame_rev <= prev.latest_rev()
            {
                return H264InsertOutcome::Ignored;
            }
            self.remove_entry(&key);
            self.next_group_id = self.next_group_id.saturating_add(1);
            let group_id = self.next_group_id;
            self.tick = self.tick.saturating_add(1);
            let stamp = self.tick;
            self.total_bytes = self.total_bytes.saturating_add(new_bytes);
            let group = H264Group {
                group_id,
                stream_id: frame.stream_id,
                frames: vec![frame],
                bytes: new_bytes,
            };
            self.entries.insert(key, (DeviceCacheEntry::H264(group), stamp));
            self.evict_lru();
            return H264InsertOutcome::Stored;
        }

        let action = match self.entries.get(&key) {
            Some((DeviceCacheEntry::H264(group), _)) => {
                if group.stream_id != frame.stream_id {
                    Err(H264InsertOutcome::NeedsKeyFrame)
                } else if frame.frame_rev <= group.latest_rev() {
                    Err(H264InsertOutcome::Ignored)
                } else if group.frames.len() >= self.max_group_frames
                    || group.bytes.saturating_add(new_bytes) > group_byte_cap
                {
                    Err(H264InsertOutcome::NeedsKeyFrame)
                } else {
                    Ok(())
                }
            }
            Some((DeviceCacheEntry::Jpeg(_), _)) | None => return H264InsertOutcome::NeedsKeyFrame,
        };

        if let Err(outcome) = action {
            if outcome == H264InsertOutcome::NeedsKeyFrame {
                self.remove_entry(&key);
            }
            return outcome;
        }

        self.tick = self.tick.saturating_add(1);
        let stamp = self.tick;
        if let Some((DeviceCacheEntry::H264(group), entry_stamp)) = self.entries.get_mut(&key) {
            group.frames.push(frame);
            group.bytes = group.bytes.saturating_add(new_bytes);
            *entry_stamp = stamp;
            self.total_bytes = self.total_bytes.saturating_add(new_bytes);
        }
        self.evict_lru();
        H264InsertOutcome::Stored
    }

    pub(crate) fn has_h264_group(&self, key: &PanelKey) -> Option<u64> {
        match self.entries.get(key) {
            Some((DeviceCacheEntry::H264(g), _)) if !g.frames.is_empty() => Some(g.group_id),
            _ => None,
        }
    }

    pub(crate) fn get_entry_mut(&mut self, key: &PanelKey) -> Option<&DeviceCacheEntry> {
        let entry = self.entries.get_mut(key)?;
        self.tick = self.tick.saturating_add(1);
        entry.1 = self.tick;
        Some(&entry.0)
    }

    #[cfg(test)]
    pub(crate) fn get_mut(&mut self, key: &PanelKey) -> Option<&DeviceFrame> {
        match self.get_entry_mut(key)? {
            DeviceCacheEntry::Jpeg(f) => Some(f),
            DeviceCacheEntry::H264(g) => g.frames.last(),
        }
    }

    fn remove_entry(&mut self, key: &PanelKey) {
        if let Some((evicted, _)) = self.entries.remove(key) {
            self.total_bytes = self.total_bytes.saturating_sub(evicted.bytes());
        }
    }

    pub(crate) fn retain_panels(&mut self, live: &HashMap<PanelKey, crate::store::PanelHead>) {
        self.entries.retain(|k, (entry, _)| {
            let keep = live.contains_key(k);
            if !keep {
                self.total_bytes = self.total_bytes.saturating_sub(entry.bytes());
            }
            keep
        });
    }

    pub(crate) fn remove_node(&mut self, node_id: &str) {
        self.entries.retain(|k, (entry, _)| {
            let keep = k.0 != node_id;
            if !keep {
                self.total_bytes = self.total_bytes.saturating_sub(entry.bytes());
            }
            keep
        });
    }

    fn evict_lru(&mut self) {
        while self.total_bytes > self.max_bytes {
            let Some(oldest_key) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, stamp))| *stamp)
                .map(|(k, _)| k.clone())
            else {
                self.total_bytes = 0;
                break;
            };
            self.remove_entry(&oldest_key);
        }
    }
}

#[derive(Default)]
struct H264Cursor {
    group_id: Option<u64>,
    next_index: usize,
    in_flight: VecDeque<(u64, Instant)>,
    skip_group_id: Option<u64>,
}

/// Per-subscriber device watch state, JPEG 1-in-flight pacer, and H.264 group cursors.
#[derive(Default)]
pub(crate) struct DeviceSlotState {
    watches: HashMap<PanelKey, DeviceWatchTarget>,
    in_flight: HashMap<PanelKey, (u64, Instant)>,
    last_sent_rev: HashMap<PanelKey, u64>,
    h264_cursors: HashMap<PanelKey, H264Cursor>,
    last_key_frame_epoch: HashMap<PanelKey, u64>,
}

impl DeviceSlotState {
    pub(crate) fn replace_watches(&mut self, targets: Vec<DeviceWatchTarget>) -> (Vec<PanelKey>, Vec<PanelKey>) {
        let mut affected: HashSet<PanelKey> = self.watches.keys().cloned().collect();
        let mut key_frame_requested = Vec::new();
        self.watches.clear();
        for target in targets {
            let key = (target.node_id.clone(), target.panel_id.clone());
            affected.insert(key.clone());
            let prev_epoch = self.last_key_frame_epoch.get(&key).copied().unwrap_or(0);
            if target.key_frame_epoch > prev_epoch {
                self.last_key_frame_epoch.insert(key.clone(), target.key_frame_epoch);
                if target.preferred_format == DeviceFrameFormat::H264 as i32 {
                    key_frame_requested.push(key.clone());
                }
            }
            if target.preferred_format != DeviceFrameFormat::H264 as i32 {
                self.h264_cursors.remove(&key);
            }
            self.watches.insert(key, target);
        }
        self.in_flight.retain(|k, _| self.watches.contains_key(k));
        self.last_sent_rev.retain(|k, _| self.watches.contains_key(k));
        self.h264_cursors.retain(|k, _| self.watches.contains_key(k));
        self.last_key_frame_epoch.retain(|k, _| self.watches.contains_key(k));
        (affected.into_iter().collect(), key_frame_requested)
    }

    pub(crate) fn rewind_h264_cursor(&mut self, key: &PanelKey, group_id: Option<u64>) {
        let cursor = self.h264_cursors.entry(key.clone()).or_default();
        cursor.group_id = group_id;
        cursor.next_index = 0;
        cursor.in_flight.clear();
        cursor.skip_group_id = None;
    }

    pub(crate) fn watched_keys(&self) -> Vec<PanelKey> {
        self.watches.keys().cloned().collect()
    }

    pub(crate) fn watch_target(&self, key: &PanelKey) -> Option<&DeviceWatchTarget> {
        self.watches.get(key)
    }

    pub(crate) fn ack_frame(&mut self, ack: &DeviceFrameAck) {
        let key = (ack.node_id.clone(), ack.panel_id.clone());
        if let Some(&(in_flight_rev, _)) = self.in_flight.get(&key)
            && ack.frame_rev >= in_flight_rev
        {
            self.in_flight.remove(&key);
        }
        if let Some(cursor) = self.h264_cursors.get_mut(&key) {
            while cursor.in_flight.front().is_some_and(|&(rev, _)| rev <= ack.frame_rev) {
                cursor.in_flight.pop_front();
            }
        }
    }

    pub(crate) fn collect_ready_frames(
        &mut self,
        cache: &mut DeviceFrameCache,
        supports_device_video: bool,
        now: Instant,
        max_frames: usize,
    ) -> (Vec<DeviceFrame>, Vec<PanelKey>) {
        let mut out = Vec::new();
        let mut timed_out = Vec::new();
        let keys: Vec<PanelKey> = self.watches.keys().cloned().collect();
        for key in keys {
            if let Some(cursor) = self.h264_cursors.get_mut(&key)
                && let Some(&(_, oldest_sent)) = cursor.in_flight.front()
                && now.saturating_duration_since(oldest_sent) >= DEVICE_FRAME_IN_FLIGHT_TIMEOUT
            {
                cursor.in_flight.clear();
                cursor.group_id = None;
                cursor.next_index = 0;
                cursor.skip_group_id = cache.has_h264_group(&key);
                timed_out.push(key.clone());
                continue;
            }
            if out.len() >= max_frames {
                continue;
            }
            let preferred_h264 = self
                .watches
                .get(&key)
                .is_some_and(|t| t.preferred_format == DeviceFrameFormat::H264 as i32);
            let Some(entry) = cache.get_entry_mut(&key) else {
                continue;
            };
            match entry {
                DeviceCacheEntry::Jpeg(frame) => {
                    if let Some(&(_, sent_at)) = self.in_flight.get(&key) {
                        if now.saturating_duration_since(sent_at) < DEVICE_FRAME_IN_FLIGHT_TIMEOUT {
                            continue;
                        }
                        self.in_flight.remove(&key);
                    }
                    let last_sent = self.last_sent_rev.get(&key).copied().unwrap_or(0);
                    if frame.frame_rev <= last_sent {
                        continue;
                    }
                    self.last_sent_rev.insert(key.clone(), frame.frame_rev);
                    self.in_flight.insert(key, (frame.frame_rev, now));
                    out.push(frame.clone());
                }
                DeviceCacheEntry::H264(group) => {
                    if !supports_device_video || !preferred_h264 {
                        continue;
                    }
                    let cursor = self.h264_cursors.entry(key).or_default();
                    if cursor.skip_group_id == Some(group.group_id) {
                        continue;
                    }
                    if cursor.group_id != Some(group.group_id) {
                        cursor.group_id = Some(group.group_id);
                        cursor.next_index = 0;
                        cursor.skip_group_id = None;
                    }
                    while out.len() < max_frames
                        && cursor.in_flight.len() < DEVICE_H264_IN_FLIGHT_WINDOW
                        && cursor.next_index < group.frames.len()
                    {
                        let frame = &group.frames[cursor.next_index];
                        cursor.next_index += 1;
                        cursor.in_flight.push_back((frame.frame_rev, now));
                        out.push(frame.clone());
                    }
                }
            }
        }
        (out, timed_out)
    }

    pub(crate) fn reset_node(&mut self, node_id: &str) {
        self.in_flight.retain(|k, _| k.0 != node_id);
        self.last_sent_rev.retain(|k, _| k.0 != node_id);
        self.h264_cursors.retain(|k, _| k.0 != node_id);
    }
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
    if !supports_video {
        return;
    }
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

pub(crate) fn apply_device_frame_ack(st: &mut HubState, conn_id: u64, ack: &DeviceFrameAck) {
    if let Some(slot) = st.sessions.get_mut(&conn_id) {
        slot.device.ack_frame(ack);
    }
}

pub(crate) fn ingest_device_frame(st: &mut HubState, owned: Option<&str>, frame: DeviceFrame, now: Instant) -> bool {
    if owned != Some(frame.node_id.as_str()) {
        return false;
    }
    let key = (frame.node_id.clone(), frame.panel_id.clone());
    if !st.panel_heads.contains_key(&key) {
        return true;
    }
    if DeviceFrameFormat::try_from(frame.format).ok() == Some(DeviceFrameFormat::H264) {
        let is_key = frame.key_frame;
        match st.device_frames.insert_h264(frame) {
            H264InsertOutcome::Stored => {
                if is_key && let Some(kf) = st.device_key_frames.get_mut(&key) {
                    kf.needs_key_frame = false;
                }
            }
            H264InsertOutcome::Ignored => {}
            H264InsertOutcome::NeedsKeyFrame => {
                request_device_key_frame(st, &key, now);
            }
        }
    } else {
        let _ = st.device_frames.insert(frame);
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
            state.needs_key_frame = false;
        }
        return;
    }
    let state = st.device_key_frames.entry(key.clone()).or_default();
    state.needs_key_frame = true;
    if state
        .last_requested_at
        .is_some_and(|prev| now.saturating_duration_since(prev) < DEVICE_KEY_FRAME_REQUEST_INTERVAL)
    {
        return;
    }
    state.epoch = state.epoch.saturating_add(1);
    state.last_requested_at = Some(now);
    recompute_device_demands(st, [key.clone()]);
}

/// Sends each key frame request that the rate limit held back, when its interval has ended.
pub(crate) fn flush_deferred_key_frame_requests(st: &mut HubState, now: Instant) {
    let due: Vec<PanelKey> = st
        .device_key_frames
        .iter()
        .filter(|(_, state)| {
            state.needs_key_frame
                && state
                    .last_requested_at
                    .is_none_or(|prev| now.saturating_duration_since(prev) >= DEVICE_KEY_FRAME_REQUEST_INTERVAL)
        })
        .map(|(key, _)| key.clone())
        .collect();
    for key in due {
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
            // The epoch stays: it only goes up while the owning node connection lives.
            if let Some(state) = st.device_key_frames.get_mut(&key) {
                state.needs_key_frame = false;
                state.last_requested_at = None;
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
    let targets: Vec<&DeviceWatchTarget> = st
        .sessions
        .values()
        .filter_map(|slot| {
            let target = slot.device.watch_target(key)?;
            if !slot.capabilities.contains(CAPABILITY_DEVICE_VIDEO_V1) {
                all_watchers_video_capable = false;
            }
            Some(target)
        })
        .collect();
    let mut demand = aggregate_device_watch_demand(&key.0, &key.1, targets);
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
        owner_slot.push_control(EnvelopePayload::DeviceWatchDemand(demand));
    }
}

#[cfg(test)]
mod tests {
    use horizon_sync_protocol::DeviceFrameFormat;

    use super::*;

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
        slot.ack_frame(&DeviceFrameAck {
            node_id: "node-a".into(),
            panel_id: "dev-1".into(),
            frame_rev: 2,
        });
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
}
