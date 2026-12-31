use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use crate::abr::AdaptiveQualityState;

pub(crate) type PanelKey = (String, String);

/// Maximum time a subscriber's in-flight frame can remain unacknowledged before
/// the hub recovers (latest-slot releases the newer revision; H.264 resets to needing a key frame).
pub(crate) const FRAME_IN_FLIGHT_TIMEOUT: Duration = Duration::from_secs(3);

/// Maximum number of frames (key frame plus deltas) retained in one panel's H.264 group.
pub(crate) const MAX_H264_GROUP_FRAMES: usize = 120;

/// Maximum encoded payload bytes retained in one panel's H.264 group (inside the cache byte cap).
pub(crate) const MAX_H264_GROUP_BYTES: usize = 8 * 1024 * 1024;

/// Maximum unacknowledged H.264 frames in flight per subscriber per panel so 30 fps is reachable.
pub(crate) const H264_IN_FLIGHT_WINDOW: usize = 8;

/// Minimum interval between hub-to-node H.264 key frame requests for one panel.
pub(crate) const KEY_FRAME_REQUEST_INTERVAL: Duration = Duration::from_secs(1);

/// Minimal frame metadata needed by the generic RAM-only cache and per-subscriber pacer.
pub(crate) trait RelayFrame: Clone {
    fn node_id(&self) -> &str;
    fn panel_id(&self) -> &str;
    fn frame_rev(&self) -> u64;
    fn payload_len(&self) -> usize;
    fn is_video(&self) -> bool;
    fn key_frame(&self) -> bool;
    fn stream_id(&self) -> u64;
}

/// Per-panel hub-side key frame request epoch and rate-limit state.
#[derive(Default)]
pub(crate) struct PanelKeyFrameState {
    pub(crate) epoch: u64,
    pub(crate) needs_key_frame: bool,
    pub(crate) last_requested_at: Option<Instant>,
}

impl PanelKeyFrameState {
    pub(crate) fn on_key_frame_stored(&mut self) {
        self.needs_key_frame = false;
    }

    pub(crate) fn on_watchers_cleared(&mut self) {
        // The epoch stays: it only goes up while the owning node connection lives.
        self.needs_key_frame = false;
        self.last_requested_at = None;
    }

    /// Marks the panel as needing a key frame and advances `epoch` if the rate-limit interval
    /// has elapsed. Returns `true` when `epoch` advanced and callers should push updated demand.
    pub(crate) fn request(&mut self, now: Instant) -> bool {
        self.needs_key_frame = true;
        if self
            .last_requested_at
            .is_some_and(|prev| now.saturating_duration_since(prev) < KEY_FRAME_REQUEST_INTERVAL)
        {
            return false;
        }
        self.epoch = self.epoch.saturating_add(1);
        self.last_requested_at = Some(now);
        true
    }

    pub(crate) fn is_deferred_due(&self, now: Instant) -> bool {
        self.needs_key_frame
            && self
                .last_requested_at
                .is_none_or(|prev| now.saturating_duration_since(prev) >= KEY_FRAME_REQUEST_INTERVAL)
    }
}

pub(crate) fn collect_due_key_frame_keys(
    states: &HashMap<PanelKey, PanelKeyFrameState>,
    now: Instant,
) -> Vec<PanelKey> {
    states
        .iter()
        .filter(|(_, state)| state.is_deferred_due(now))
        .map(|(key, _)| key.clone())
        .collect()
}

/// Ordered RAM-only H.264 group: `frames[0]` is always a key frame and `frames[1..]` are deltas.
pub(crate) struct H264Group<F> {
    pub(crate) group_id: u64,
    pub(crate) stream_id: u64,
    pub(crate) frames: Vec<F>,
    pub(crate) bytes: usize,
}

impl<F: RelayFrame> H264Group<F> {
    fn latest_rev(&self) -> u64 {
        self.frames.last().map_or(0, RelayFrame::frame_rev)
    }
}

pub(crate) enum FrameCacheEntry<F> {
    Latest(F),
    H264(H264Group<F>),
}

impl<F: RelayFrame> FrameCacheEntry<F> {
    fn bytes(&self) -> usize {
        match self {
            Self::Latest(f) => f.payload_len(),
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

/// Bounded, RAM-only cache for [`RelayFrame`]s.
///
/// Frames are never persisted to `SQLite`. For latest-slot entries (JPEG), each `(node_id, panel_id)`
/// keeps only the newest `frame_rev`. For H.264, each `(node_id, panel_id)` keeps one bounded group
/// (newest key frame plus ordered deltas). Total encoded payload bytes across all panels stay within
/// `max_bytes` using LRU eviction.
pub(crate) struct FrameCache<F> {
    max_bytes: usize,
    max_group_frames: usize,
    max_group_bytes: usize,
    total_bytes: usize,
    tick: u64,
    next_group_id: u64,
    entries: HashMap<PanelKey, (FrameCacheEntry<F>, u64)>,
}

impl<F: RelayFrame> FrameCache<F> {
    pub(crate) fn new(max_bytes: usize) -> Self {
        Self::with_limits(max_bytes, MAX_H264_GROUP_FRAMES, MAX_H264_GROUP_BYTES.min(max_bytes))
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

    pub(crate) fn insert(&mut self, frame: F) -> bool {
        let key = (frame.node_id().to_owned(), frame.panel_id().to_owned());
        let new_bytes = frame.payload_len();
        if new_bytes > self.max_bytes {
            return false;
        }
        if let Some((prev, _)) = self.entries.get(&key) {
            if let FrameCacheEntry::Latest(prev_latest) = prev
                && frame.frame_rev() <= prev_latest.frame_rev()
            {
                return false;
            }
            self.total_bytes = self.total_bytes.saturating_sub(prev.bytes());
        }
        self.tick = self.tick.saturating_add(1);
        let stamp = self.tick;
        self.total_bytes = self.total_bytes.saturating_add(new_bytes);
        self.entries.insert(key, (FrameCacheEntry::Latest(frame), stamp));
        self.evict_lru();
        true
    }

    pub(crate) fn insert_h264(&mut self, frame: F) -> H264InsertOutcome {
        let key = (frame.node_id().to_owned(), frame.panel_id().to_owned());
        let new_bytes = frame.payload_len();
        let group_byte_cap = self.max_group_bytes.min(self.max_bytes);
        if new_bytes > group_byte_cap {
            self.remove_entry(&key);
            return H264InsertOutcome::NeedsKeyFrame;
        }
        if frame.key_frame() {
            if let Some((FrameCacheEntry::H264(prev), _)) = self.entries.get(&key)
                && prev.stream_id == frame.stream_id()
                && frame.frame_rev() <= prev.latest_rev()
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
                stream_id: frame.stream_id(),
                frames: vec![frame],
                bytes: new_bytes,
            };
            self.entries.insert(key, (FrameCacheEntry::H264(group), stamp));
            self.evict_lru();
            return H264InsertOutcome::Stored;
        }

        let action = match self.entries.get(&key) {
            Some((FrameCacheEntry::H264(group), _)) => {
                if group.stream_id != frame.stream_id() {
                    Err(H264InsertOutcome::NeedsKeyFrame)
                } else if frame.frame_rev() <= group.latest_rev() {
                    Err(H264InsertOutcome::Ignored)
                } else if group.frames.len() >= self.max_group_frames
                    || group.bytes.saturating_add(new_bytes) > group_byte_cap
                {
                    Err(H264InsertOutcome::NeedsKeyFrame)
                } else {
                    Ok(())
                }
            }
            Some((FrameCacheEntry::Latest(_), _)) | None => return H264InsertOutcome::NeedsKeyFrame,
        };

        if let Err(outcome) = action {
            if outcome == H264InsertOutcome::NeedsKeyFrame {
                self.remove_entry(&key);
            }
            return outcome;
        }

        self.tick = self.tick.saturating_add(1);
        let stamp = self.tick;
        if let Some((FrameCacheEntry::H264(group), entry_stamp)) = self.entries.get_mut(&key) {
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
            Some((FrameCacheEntry::H264(g), _)) if !g.frames.is_empty() => Some(g.group_id),
            _ => None,
        }
    }

    pub(crate) fn get_entry(&self, key: &PanelKey) -> Option<&FrameCacheEntry<F>> {
        self.entries.get(key).map(|(entry, _)| entry)
    }

    pub(crate) fn get_entry_mut(&mut self, key: &PanelKey) -> Option<&FrameCacheEntry<F>> {
        let entry = self.entries.get_mut(key)?;
        self.tick = self.tick.saturating_add(1);
        entry.1 = self.tick;
        Some(&entry.0)
    }

    #[cfg(test)]
    pub(crate) fn get_mut(&mut self, key: &PanelKey) -> Option<&F> {
        match self.get_entry_mut(key)? {
            FrameCacheEntry::Latest(f) => Some(f),
            FrameCacheEntry::H264(g) => g.frames.last(),
        }
    }

    pub(crate) fn remove_entry(&mut self, key: &PanelKey) {
        if let Some((evicted, _)) = self.entries.remove(key) {
            self.total_bytes = self.total_bytes.saturating_sub(evicted.bytes());
        }
    }

    pub(crate) fn retain_panels<V>(&mut self, live: &HashMap<PanelKey, V>) {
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

/// Per-subscriber 1-in-flight pacer for latest-slot frames and ordered H.264 group cursors.
#[derive(Default)]
pub(crate) struct FramePacer {
    in_flight: HashMap<PanelKey, (u64, Instant)>,
    last_sent_rev: HashMap<PanelKey, u64>,
    h264_cursors: HashMap<PanelKey, H264Cursor>,
    last_key_frame_epoch: HashMap<PanelKey, u64>,
    abr: HashMap<PanelKey, AdaptiveQualityState>,
    last_served: Option<PanelKey>,
}

impl FramePacer {
    /// Updates key-frame epoch tracking for a watched target and clears any H.264 cursor when
    /// the subscriber no longer prefers H.264. Returns `true` when the subscriber raised
    /// `key_frame_epoch` while preferring H.264.
    pub(crate) fn record_watch_target(&mut self, key: &PanelKey, prefers_h264: bool, key_frame_epoch: u64) -> bool {
        let mut requested = false;
        let prev_epoch = self.last_key_frame_epoch.get(key).copied().unwrap_or(0);
        if key_frame_epoch > prev_epoch {
            self.last_key_frame_epoch.insert(key.clone(), key_frame_epoch);
            if prefers_h264 {
                requested = true;
            }
        }
        if !prefers_h264 {
            self.h264_cursors.remove(key);
        }
        requested
    }

    pub(crate) fn retain_watched<T>(&mut self, watches: &HashMap<PanelKey, T>) {
        self.in_flight.retain(|k, _| watches.contains_key(k));
        self.last_sent_rev.retain(|k, _| watches.contains_key(k));
        self.h264_cursors.retain(|k, _| watches.contains_key(k));
        self.last_key_frame_epoch.retain(|k, _| watches.contains_key(k));
        self.abr.retain(|k, _| watches.contains_key(k));
    }

    #[must_use]
    pub(crate) fn adaptive_quality(&self, key: &PanelKey) -> AdaptiveQualityState {
        self.abr.get(key).copied().unwrap_or_default()
    }

    pub(crate) fn rewind_h264_cursor(&mut self, key: &PanelKey, group_id: Option<u64>) {
        let cursor = self.h264_cursors.entry(key.clone()).or_default();
        cursor.group_id = group_id;
        cursor.next_index = 0;
        cursor.in_flight.clear();
        cursor.skip_group_id = None;
    }

    pub(crate) fn ack(&mut self, key: &PanelKey, frame_rev: u64, now: Instant) -> bool {
        let mut ack_sample: Option<(Duration, usize)> = None;
        if let Some(&(in_flight_rev, sent_at)) = self.in_flight.get(key)
            && frame_rev >= in_flight_rev
        {
            self.in_flight.remove(key);
            ack_sample = Some((now.saturating_duration_since(sent_at), 1));
        }
        if let Some(cursor) = self.h264_cursors.get_mut(key) {
            let depth_before = cursor.in_flight.len();
            let mut matched_sent_at = None;
            while cursor.in_flight.front().is_some_and(|&(rev, _)| rev <= frame_rev) {
                if let Some((_, sent_at)) = cursor.in_flight.pop_front() {
                    matched_sent_at = Some(sent_at);
                }
            }
            if let Some(sent_at) = matched_sent_at {
                ack_sample = Some((now.saturating_duration_since(sent_at), depth_before));
            }
        }
        if let Some((rtt, depth)) = ack_sample {
            return self.abr.entry(key.clone()).or_default().record_ack(rtt, depth, now);
        }
        false
    }

    pub(crate) fn has_ready_frames<'a, F: RelayFrame>(
        &self,
        cache: &FrameCache<F>,
        watched: impl IntoIterator<Item = (&'a PanelKey, bool)>,
        supports_video: bool,
        now: Instant,
    ) -> bool {
        for (key, preferred_h264) in watched {
            if let Some(cursor) = self.h264_cursors.get(key)
                && let Some(&(_, oldest_sent)) = cursor.in_flight.front()
                && now.saturating_duration_since(oldest_sent) >= FRAME_IN_FLIGHT_TIMEOUT
            {
                return true;
            }
            let Some(entry) = cache.get_entry(key) else {
                continue;
            };
            match entry {
                FrameCacheEntry::Latest(frame) => {
                    if let Some(&(_, sent_at)) = self.in_flight.get(key)
                        && now.saturating_duration_since(sent_at) < FRAME_IN_FLIGHT_TIMEOUT
                    {
                        continue;
                    }
                    let last_sent = self.last_sent_rev.get(key).copied().unwrap_or(0);
                    if frame.frame_rev() > last_sent {
                        return true;
                    }
                }
                FrameCacheEntry::H264(group) => {
                    if !supports_video || !preferred_h264 || group.frames.is_empty() {
                        continue;
                    }
                    let Some(cursor) = self.h264_cursors.get(key) else {
                        return true;
                    };
                    if cursor.skip_group_id == Some(group.group_id) || cursor.in_flight.len() >= H264_IN_FLIGHT_WINDOW {
                        continue;
                    }
                    if cursor.group_id != Some(group.group_id) || cursor.next_index < group.frames.len() {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// The watched panels take turns: the first one is the panel after the last one that got a frame.
    pub(crate) fn collect_ready_frames<F: RelayFrame>(
        &mut self,
        cache: &mut FrameCache<F>,
        watched: impl IntoIterator<Item = (PanelKey, bool)>,
        supports_video: bool,
        now: Instant,
        max_frames: usize,
    ) -> (Vec<F>, Vec<PanelKey>) {
        let mut out = Vec::new();
        let mut timed_out = Vec::new();
        for (key, preferred_h264) in self.in_turn(watched) {
            if let Some(cursor) = self.h264_cursors.get_mut(&key)
                && let Some(&(_, oldest_sent)) = cursor.in_flight.front()
                && now.saturating_duration_since(oldest_sent) >= FRAME_IN_FLIGHT_TIMEOUT
            {
                cursor.in_flight.clear();
                cursor.group_id = None;
                cursor.next_index = 0;
                cursor.skip_group_id = cache.has_h264_group(&key);
                let _ = self.abr.entry(key.clone()).or_default().record_timeout(now);
                timed_out.push(key);
                continue;
            }
            if out.len() >= max_frames {
                continue;
            }
            let Some(entry) = cache.get_entry_mut(&key) else {
                continue;
            };
            match entry {
                FrameCacheEntry::Latest(frame) => {
                    if let Some(&(_, sent_at)) = self.in_flight.get(&key) {
                        if now.saturating_duration_since(sent_at) < FRAME_IN_FLIGHT_TIMEOUT {
                            continue;
                        }
                        self.in_flight.remove(&key);
                    }
                    let last_sent = self.last_sent_rev.get(&key).copied().unwrap_or(0);
                    let frame_rev = frame.frame_rev();
                    if frame_rev <= last_sent {
                        continue;
                    }
                    self.last_sent_rev.insert(key.clone(), frame_rev);
                    self.in_flight.insert(key.clone(), (frame_rev, now));
                    self.last_served = Some(key);
                    out.push(frame.clone());
                }
                FrameCacheEntry::H264(group) => {
                    if !supports_video || !preferred_h264 {
                        continue;
                    }
                    let cursor = self.h264_cursors.entry(key.clone()).or_default();
                    if cursor.skip_group_id == Some(group.group_id) {
                        continue;
                    }
                    if cursor.group_id != Some(group.group_id) {
                        cursor.group_id = Some(group.group_id);
                        cursor.next_index = 0;
                        cursor.skip_group_id = None;
                    }
                    while out.len() < max_frames
                        && cursor.in_flight.len() < H264_IN_FLIGHT_WINDOW
                        && cursor.next_index < group.frames.len()
                    {
                        let frame = &group.frames[cursor.next_index];
                        cursor.next_index += 1;
                        cursor.in_flight.push_back((frame.frame_rev(), now));
                        self.last_served = Some(key.clone());
                        out.push(frame.clone());
                    }
                }
            }
        }
        (out, timed_out)
    }

    fn in_turn(&self, watched: impl IntoIterator<Item = (PanelKey, bool)>) -> Vec<(PanelKey, bool)> {
        let mut watched: Vec<_> = watched.into_iter().collect();
        watched.sort_unstable();
        if let Some(last) = &self.last_served {
            let next = watched.partition_point(|(key, _)| key <= last);
            watched.rotate_left(next);
        }
        watched
    }

    pub(crate) fn reset_node(&mut self, node_id: &str) {
        self.in_flight.retain(|k, _| k.0 != node_id);
        self.last_sent_rev.retain(|k, _| k.0 != node_id);
        self.h264_cursors.retain(|k, _| k.0 != node_id);
        self.last_key_frame_epoch.retain(|k, _| k.0 != node_id);
        self.abr.retain(|k, _| k.0 != node_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Debug)]
    struct TestFrame {
        node_id: String,
        panel_id: String,
        frame_rev: u64,
        payload_len: usize,
        video: bool,
        key_frame: bool,
        stream_id: u64,
    }

    impl RelayFrame for TestFrame {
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
            self.payload_len
        }

        fn is_video(&self) -> bool {
            self.video
        }

        fn key_frame(&self) -> bool {
            self.key_frame
        }

        fn stream_id(&self) -> u64 {
            self.stream_id
        }
    }

    fn mk_h264(panel: &str, rev: u64, stream_id: u64, key_frame: bool, size: usize) -> TestFrame {
        TestFrame {
            node_id: "node-a".into(),
            panel_id: panel.into(),
            frame_rev: rev,
            payload_len: size.max(5),
            video: true,
            key_frame,
            stream_id,
        }
    }

    #[test]
    fn panel_key_frame_state_rate_limits_and_preserves_epoch() {
        let t0 = Instant::now();
        let mut state = PanelKeyFrameState::default();
        assert!(!state.is_deferred_due(t0));
        assert!(state.request(t0));
        assert_eq!(state.epoch, 1);
        assert!(state.needs_key_frame);

        // Second request inside the 1s interval is held back.
        let t_mid = t0 + Duration::from_millis(500);
        assert!(!state.request(t_mid));
        assert_eq!(state.epoch, 1);
        assert!(!state.is_deferred_due(t_mid));

        // Once the interval elapses, the deferred request is due and advances epoch.
        let t_due = t0 + KEY_FRAME_REQUEST_INTERVAL;
        assert!(state.is_deferred_due(t_due));
        assert!(state.request(t_due));
        assert_eq!(state.epoch, 2);

        // Storing a key frame clears needs_key_frame; clearing watchers preserves epoch.
        state.on_key_frame_stored();
        assert!(!state.needs_key_frame);
        state.on_watchers_cleared();
        assert_eq!(state.epoch, 2);
        assert!(state.last_requested_at.is_none());
    }

    #[test]
    fn watched_panels_take_turns_when_one_frame_goes_at_a_time() {
        let mut cache = FrameCache::with_limits(4_096, 4, 128);
        for panel in ["p1", "p2", "p3"] {
            for rev in 1..=2 {
                let stored = cache.insert_h264(mk_h264(panel, rev, 1, rev == 1, 64));
                assert_eq!(stored, H264InsertOutcome::Stored);
            }
        }
        let watched = ["p1", "p2", "p3"].map(|panel| (("node-a".to_string(), panel.to_string()), true));
        let mut pacer = FramePacer::default();
        let mut served = Vec::new();
        for _ in 0..6 {
            let (frames, _) = pacer.collect_ready_frames(&mut cache, watched.clone(), true, Instant::now(), 1);
            served.extend(frames.into_iter().map(|frame| (frame.panel_id, frame.frame_rev)));
        }
        let expected = [("p1", 1), ("p2", 1), ("p3", 1), ("p1", 2), ("p2", 2), ("p3", 2)];
        assert_eq!(served, expected.map(|(panel, rev)| (panel.to_string(), rev)));
    }

    #[test]
    fn frame_cache_h264_oversize_key_frame_clears_existing_group() {
        let mut cache = FrameCache::with_limits(512, 4, 128);
        assert_eq!(
            cache.insert_h264(mk_h264("p1", 1, 1, true, 64)),
            H264InsertOutcome::Stored
        );
        assert_eq!(
            cache.insert_h264(mk_h264("p1", 2, 1, true, 200)),
            H264InsertOutcome::NeedsKeyFrame
        );
        assert_eq!((cache.len(), cache.total_bytes()), (0, 0));
    }

    #[test]
    fn reset_node_clears_key_frame_epoch_so_post_reconnect_requests_are_honored() {
        let mut pacer = FramePacer::default();
        let node_a = ("node-a".to_string(), "br-1".to_string());
        let node_b = ("node-b".to_string(), "br-2".to_string());
        assert!(pacer.record_watch_target(&node_a, true, 2));
        assert!(pacer.record_watch_target(&node_b, true, 2));
        assert!(!pacer.record_watch_target(&node_a, true, 2));

        pacer.reset_node("node-a");
        assert!(
            pacer.record_watch_target(&node_a, true, 1),
            "reconnected node must accept fresh subscriber key-frame epochs"
        );
        assert!(
            !pacer.record_watch_target(&node_b, true, 2),
            "other nodes keep their tracked key-frame epoch"
        );
    }
}
