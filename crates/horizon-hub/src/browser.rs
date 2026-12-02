use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    BrowserFrame, BrowserFrameAck, BrowserWatch, BrowserWatchDemand, BrowserWatchTarget, EnvelopePayload,
    MAX_BROWSER_HUB_FRAME_BYTES, aggregate_browser_watch_demand,
};

use crate::server::HubState;

pub(crate) type PanelKey = (String, String);

/// Maximum time a subscriber's single in-flight browser frame can remain unacknowledged before
/// the hub allows delivering a newer revision (so a lost ACK never freezes a live viewer).
const BROWSER_FRAME_IN_FLIGHT_TIMEOUT: Duration = Duration::from_secs(3);

/// Bounded, RAM-only latest-slot cache for [`BrowserFrame`]s.
///
/// Browser frames are never persisted to SQLite. Each `(node_id, panel_id)` keeps only the
/// newest `frame_rev`, and total encoded payload bytes across all panels stay within `max_bytes`
/// using LRU eviction.
pub(crate) struct BrowserFrameCache {
    max_bytes: usize,
    total_bytes: usize,
    tick: u64,
    entries: HashMap<PanelKey, (BrowserFrame, u64)>,
}

impl Default for BrowserFrameCache {
    fn default() -> Self {
        Self::new(MAX_BROWSER_HUB_FRAME_BYTES)
    }
}

impl BrowserFrameCache {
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

    pub(crate) fn insert(&mut self, frame: BrowserFrame) -> bool {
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

    pub(crate) fn get_mut(&mut self, key: &PanelKey) -> Option<&BrowserFrame> {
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

/// Per-subscriber browser watch state and 1-in-flight ACK pacer.
#[derive(Default)]
pub(crate) struct BrowserSlotState {
    watches: HashMap<PanelKey, BrowserWatchTarget>,
    in_flight: HashMap<PanelKey, (u64, Instant)>,
    last_sent_rev: HashMap<PanelKey, u64>,
}

impl BrowserSlotState {
    pub(crate) fn replace_watches(&mut self, targets: Vec<BrowserWatchTarget>) -> Vec<PanelKey> {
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

    pub(crate) fn watch_target(&self, key: &PanelKey) -> Option<&BrowserWatchTarget> {
        self.watches.get(key)
    }

    pub(crate) fn ack_frame(&mut self, ack: &BrowserFrameAck) {
        let key = (ack.node_id.clone(), ack.panel_id.clone());
        if let Some(&(in_flight_rev, _)) = self.in_flight.get(&key)
            && ack.frame_rev >= in_flight_rev
        {
            self.in_flight.remove(&key);
        }
    }

    pub(crate) fn collect_ready_frames(
        &mut self,
        cache: &mut BrowserFrameCache,
        now: Instant,
        max_frames: usize,
    ) -> Vec<BrowserFrame> {
        let mut out = Vec::new();
        let keys: Vec<PanelKey> = self.watches.keys().cloned().collect();
        for key in keys {
            if out.len() >= max_frames {
                break;
            }
            if let Some(&(_, sent_at)) = self.in_flight.get(&key) {
                if now.saturating_duration_since(sent_at) < BROWSER_FRAME_IN_FLIGHT_TIMEOUT {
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

pub(crate) fn apply_browser_watch(st: &mut HubState, conn_id: u64, watch: BrowserWatch) {
    let affected = {
        let Some(slot) = st.sessions.get_mut(&conn_id) else {
            return;
        };
        slot.browser.replace_watches(watch.targets)
    };
    recompute_browser_demands(st, affected);
}

pub(crate) fn apply_browser_frame_ack(st: &mut HubState, conn_id: u64, ack: &BrowserFrameAck) {
    if let Some(slot) = st.sessions.get_mut(&conn_id) {
        slot.browser.ack_frame(ack);
    }
}

pub(crate) fn ingest_browser_frame(st: &mut HubState, owned: Option<&str>, frame: BrowserFrame) -> bool {
    if owned != Some(frame.node_id.as_str()) {
        return false;
    }
    let key = (frame.node_id.clone(), frame.panel_id.clone());
    if !st.panel_heads.contains_key(&key) {
        return true;
    }
    let _ = st.browser_frames.insert(frame);
    true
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
    for slot in st.sessions.values_mut() {
        slot.browser.reset_node(node_id);
    }
}

pub(crate) fn prune_browser_state(st: &mut HubState) {
    st.browser_frames.retain_panels(&st.panel_heads);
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
    let targets: Vec<&BrowserWatchTarget> = st
        .sessions
        .values()
        .filter_map(|slot| slot.browser.watch_target(key))
        .collect();
    aggregate_browser_watch_demand(&key.0, &key.1, targets)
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
    use horizon_sync_protocol::BrowserFrameFormat;

    use super::*;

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
}
