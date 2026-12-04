use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    DeviceFrame, DeviceFrameAck, DeviceWatch, DeviceWatchDemand, DeviceWatchTarget, EnvelopePayload,
    MAX_DEVICE_HUB_FRAME_BYTES, aggregate_device_watch_demand,
};

use crate::browser::PanelKey;
use crate::server::HubState;

/// Maximum time a subscriber's single in-flight device frame can remain unacknowledged before
/// the hub allows delivering a newer revision (so a lost ACK never freezes a live viewer).
const DEVICE_FRAME_IN_FLIGHT_TIMEOUT: Duration = Duration::from_secs(3);

/// Bounded, RAM-only latest-slot cache for [`DeviceFrame`]s.
///
/// Device frames are never persisted to SQLite. Each `(node_id, panel_id)` keeps only the
/// newest `frame_rev`, and total encoded payload bytes across all panels stay within `max_bytes`
/// using LRU eviction.
pub(crate) struct DeviceFrameCache {
    max_bytes: usize,
    total_bytes: usize,
    tick: u64,
    entries: HashMap<PanelKey, (DeviceFrame, u64)>,
}

impl Default for DeviceFrameCache {
    fn default() -> Self {
        Self::new(MAX_DEVICE_HUB_FRAME_BYTES)
    }
}

impl DeviceFrameCache {
    pub(crate) fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            total_bytes: 0,
            tick: 0,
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
            if frame.frame_rev <= prev.frame_rev {
                return false;
            }
            self.total_bytes = self.total_bytes.saturating_sub(prev.data.len());
        }
        self.tick = self.tick.saturating_add(1);
        let stamp = self.tick;
        self.total_bytes = self.total_bytes.saturating_add(new_bytes);
        self.entries.insert(key, (frame, stamp));
        self.evict_lru();
        true
    }

    pub(crate) fn get_mut(&mut self, key: &PanelKey) -> Option<&DeviceFrame> {
        let entry = self.entries.get_mut(key)?;
        self.tick = self.tick.saturating_add(1);
        entry.1 = self.tick;
        Some(&entry.0)
    }

    pub(crate) fn retain_panels(&mut self, live: &HashMap<PanelKey, crate::store::PanelHead>) {
        self.entries.retain(|k, (frame, _)| {
            let keep = live.contains_key(k);
            if !keep {
                self.total_bytes = self.total_bytes.saturating_sub(frame.data.len());
            }
            keep
        });
    }

    pub(crate) fn remove_node(&mut self, node_id: &str) {
        self.entries.retain(|k, (frame, _)| {
            let keep = k.0 != node_id;
            if !keep {
                self.total_bytes = self.total_bytes.saturating_sub(frame.data.len());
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
            if let Some((evicted, _)) = self.entries.remove(&oldest_key) {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.data.len());
            }
        }
    }
}

/// Per-subscriber device watch state and 1-in-flight ACK pacer.
#[derive(Default)]
pub(crate) struct DeviceSlotState {
    watches: HashMap<PanelKey, DeviceWatchTarget>,
    in_flight: HashMap<PanelKey, (u64, Instant)>,
    last_sent_rev: HashMap<PanelKey, u64>,
}

impl DeviceSlotState {
    pub(crate) fn replace_watches(&mut self, targets: Vec<DeviceWatchTarget>) -> Vec<PanelKey> {
        let mut affected: HashSet<PanelKey> = self.watches.keys().cloned().collect();
        self.watches.clear();
        for target in targets {
            let key = (target.node_id.clone(), target.panel_id.clone());
            affected.insert(key.clone());
            self.watches.insert(key, target);
        }
        self.in_flight.retain(|k, _| self.watches.contains_key(k));
        self.last_sent_rev.retain(|k, _| self.watches.contains_key(k));
        affected.into_iter().collect()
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
    }

    pub(crate) fn collect_ready_frames(
        &mut self,
        cache: &mut DeviceFrameCache,
        now: Instant,
        max_frames: usize,
    ) -> Vec<DeviceFrame> {
        let mut out = Vec::new();
        let keys: Vec<PanelKey> = self.watches.keys().cloned().collect();
        for key in keys {
            if out.len() >= max_frames {
                break;
            }
            if let Some(&(_, sent_at)) = self.in_flight.get(&key) {
                if now.saturating_duration_since(sent_at) < DEVICE_FRAME_IN_FLIGHT_TIMEOUT {
                    continue;
                }
                self.in_flight.remove(&key);
            }
            let Some(frame) = cache.get_mut(&key) else {
                continue;
            };
            let last_sent = self.last_sent_rev.get(&key).copied().unwrap_or(0);
            if frame.frame_rev <= last_sent {
                continue;
            }
            self.last_sent_rev.insert(key.clone(), frame.frame_rev);
            self.in_flight.insert(key, (frame.frame_rev, now));
            out.push(frame.clone());
        }
        out
    }

    pub(crate) fn reset_node(&mut self, node_id: &str) {
        self.in_flight.retain(|k, _| k.0 != node_id);
        self.last_sent_rev.retain(|k, _| k.0 != node_id);
    }
}

pub(crate) fn apply_device_watch(st: &mut HubState, conn_id: u64, watch: DeviceWatch) {
    let affected = {
        let Some(slot) = st.sessions.get_mut(&conn_id) else {
            return;
        };
        slot.device.replace_watches(watch.targets)
    };
    recompute_device_demands(st, affected);
}

pub(crate) fn apply_device_frame_ack(st: &mut HubState, conn_id: u64, ack: &DeviceFrameAck) {
    if let Some(slot) = st.sessions.get_mut(&conn_id) {
        slot.device.ack_frame(ack);
    }
}

pub(crate) fn ingest_device_frame(st: &mut HubState, owned: Option<&str>, frame: DeviceFrame) -> bool {
    if owned != Some(frame.node_id.as_str()) {
        return false;
    }
    let key = (frame.node_id.clone(), frame.panel_id.clone());
    if !st.panel_heads.contains_key(&key) {
        return true;
    }
    let _ = st.device_frames.insert(frame);
    true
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
    for slot in st.sessions.values_mut() {
        slot.device.reset_node(node_id);
    }
}

pub(crate) fn prune_device_state(st: &mut HubState) {
    st.device_frames.retain_panels(&st.panel_heads);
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
    let targets: Vec<&DeviceWatchTarget> = st
        .sessions
        .values()
        .filter_map(|slot| slot.device.watch_target(key))
        .collect();
    aggregate_device_watch_demand(&key.0, &key.1, targets)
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
        }]);

        let t0 = Instant::now();
        assert!(cache.insert(mk_frame("dev-1", 1, 64)));
        let first = slot.collect_ready_frames(&mut cache, t0, 2);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].frame_rev, 1);

        // Newer frame arrives while rev 1 is still unacknowledged: held before 3s timeout.
        assert!(cache.insert(mk_frame("dev-1", 2, 64)));
        assert!(
            slot.collect_ready_frames(&mut cache, t0 + Duration::from_secs(2), 2)
                .is_empty()
        );

        // Once the 3s stale-in-flight timeout elapses, rev 2 is released without an ACK.
        let recovered = slot.collect_ready_frames(&mut cache, t0 + DEVICE_FRAME_IN_FLIGHT_TIMEOUT, 2);
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].frame_rev, 2);
    }
}
