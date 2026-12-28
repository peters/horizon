//! In-memory idempotency cache, concurrent in-flight deduplication, and
//! per-device start rate limiting for `stories-v1` actions.

use std::collections::{HashMap, VecDeque};

use super::StoryActionCachedResult;

/// Maximum number of completed `action_id` results kept in memory and in SQLite.
pub const MAX_ACTION_RESULTS: usize = 256;

/// Retention duration for completed `action_id` results (24 hours in milliseconds).
pub const ACTION_RESULT_TTL_MS: i64 = 86_400_000;

/// Maximum story starts (`start` + `hand_over`) per device in one minute.
pub const START_RATE_MINUTE_MAX: usize = 6;

/// One-minute window in milliseconds.
pub const START_RATE_MINUTE_MS: i64 = 60_000;

/// Maximum story starts (`start` + `hand_over`) per device in one hour.
pub const START_RATE_HOUR_MAX: usize = 30;

/// One-hour window in milliseconds.
pub const START_RATE_HOUR_MS: i64 = 3_600_000;

const MAX_RATE_DEVICES: usize = 128;
const MAX_IN_FLIGHT_ACTIONS: usize = 64;

/// Decision returned by [`ActionResultMemory::begin_or_attach`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActionDispatch {
    /// A non-expired cached result already exists for this `action_id`.
    Cached(StoryActionCachedResult),
    /// Another request with the same `action_id` is already running; this waiter was attached.
    JoinedInFlight,
    /// First active request for this `action_id`; the caller should execute it once.
    Start,
    /// Too many distinct actions are currently in flight.
    Busy,
}

/// Bounded idempotency cache and concurrent in-flight deduplicator keyed by 16-byte `action_id`.
#[derive(Debug)]
pub struct ActionResultMemory<W> {
    order: VecDeque<[u8; 16]>,
    completed: HashMap<[u8; 16], StoryActionCachedResult>,
    in_flight: HashMap<[u8; 16], Vec<W>>,
}

impl<W> Default for ActionResultMemory<W> {
    fn default() -> Self {
        Self {
            order: VecDeque::new(),
            completed: HashMap::new(),
            in_flight: HashMap::new(),
        }
    }
}

impl<W> ActionResultMemory<W> {
    /// Seeds the cache with persisted rows loaded from `stories.sqlite` on startup.
    pub fn seed(&mut self, mut rows: Vec<StoryActionCachedResult>, now_ms: i64) {
        rows.sort_by_key(|row| (row.created_ms, row.action_id));
        for row in rows {
            if is_fresh(row.created_ms, now_ms) {
                self.insert_completed(row);
            }
        }
    }

    /// Prunes entries older than [`ACTION_RESULT_TTL_MS`].
    pub fn prune_expired(&mut self, now_ms: i64) {
        self.completed.retain(|_, entry| is_fresh(entry.created_ms, now_ms));
        self.order.retain(|id| self.completed.contains_key(id));
    }

    /// Looks up a non-expired cached result for `action_id`.
    pub fn lookup(&mut self, action_id: [u8; 16], now_ms: i64) -> Option<StoryActionCachedResult> {
        self.prune_expired(now_ms);
        self.completed.get(&action_id).cloned()
    }

    /// Checks cache, attaches to an already in-flight execution, or starts a new one.
    pub fn begin_or_attach(&mut self, action_id: [u8; 16], waiter: W, now_ms: i64) -> ActionDispatch {
        self.prune_expired(now_ms);
        if let Some(cached) = self.completed.get(&action_id) {
            return ActionDispatch::Cached(cached.clone());
        }
        if let Some(waiters) = self.in_flight.get_mut(&action_id) {
            waiters.push(waiter);
            return ActionDispatch::JoinedInFlight;
        }
        if self.in_flight.len() >= MAX_IN_FLIGHT_ACTIONS {
            return ActionDispatch::Busy;
        }
        self.in_flight.insert(action_id, vec![waiter]);
        ActionDispatch::Start
    }

    /// Completes an in-flight `action_id`, optionally caching `result`, and returns all waiting callers.
    pub fn finish(
        &mut self,
        action_id: [u8; 16],
        result: StoryActionCachedResult,
        cache_result: bool,
        now_ms: i64,
    ) -> Vec<W> {
        self.prune_expired(now_ms);
        if cache_result {
            self.insert_completed(result);
        }
        self.in_flight.remove(&action_id).unwrap_or_default()
    }

    /// Number of currently cached completed results.
    #[must_use]
    pub fn cached_len(&self) -> usize {
        self.completed.len()
    }

    /// Number of currently in-flight distinct action IDs.
    #[must_use]
    pub fn in_flight_len(&self) -> usize {
        self.in_flight.len()
    }

    fn insert_completed(&mut self, result: StoryActionCachedResult) {
        let id = result.action_id;
        if let std::collections::hash_map::Entry::Occupied(mut entry) = self.completed.entry(id) {
            entry.insert(result);
            return;
        }
        while self.order.len() >= MAX_ACTION_RESULTS {
            if let Some(oldest) = self.order.pop_front() {
                self.completed.remove(&oldest);
            }
        }
        self.order.push_back(id);
        self.completed.insert(id, result);
    }
}

fn is_fresh(created_ms: i64, now_ms: i64) -> bool {
    now_ms.saturating_sub(created_ms) < ACTION_RESULT_TTL_MS
}

/// Per-device start rate limiter: at most 6 starts in 1 minute and 30 in 1 hour.
#[derive(Debug, Default)]
pub struct StartRateLimiter {
    by_device: HashMap<String, VecDeque<i64>>,
}

impl StartRateLimiter {
    /// Checks whether `device_id` may perform a start at `now_ms`, and records it if allowed.
    pub fn check_and_record(&mut self, device_id: &str, now_ms: i64) -> bool {
        self.prune(now_ms);
        if !self.by_device.contains_key(device_id) && self.by_device.len() >= MAX_RATE_DEVICES {
            return false;
        }
        let hits = self.by_device.entry(device_id.to_owned()).or_default();
        if hits.len() >= START_RATE_HOUR_MAX {
            return false;
        }
        let last_minute = hits
            .iter()
            .rev()
            .take_while(|&&ts| now_ms.saturating_sub(ts) < START_RATE_MINUTE_MS)
            .count();
        if last_minute >= START_RATE_MINUTE_MAX {
            return false;
        }
        hits.push_back(now_ms);
        true
    }

    fn prune(&mut self, now_ms: i64) {
        self.by_device.retain(|_, hits| {
            while hits
                .front()
                .is_some_and(|&ts| now_ms.saturating_sub(ts) >= START_RATE_HOUR_MS)
            {
                hits.pop_front();
            }
            !hits.is_empty()
        });
    }
}
