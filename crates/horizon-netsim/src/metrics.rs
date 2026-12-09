//! Link measurement collector, delay histogram, and clock-based blackout timeline.
//!
//! Blackout counters (`blackout_count`, `blackout_total_ms`, `blackout_in_progress`) are a
//! pure function of elapsed time on the shared [`Clock`] and the active profile/schedule
//! gap segments (plus any manual blackouts). Traffic counters (`bytes_forwarded`,
//! `frames_forwarded`, `frames_dropped_by_loss`, `frames_delayed`, delay percentiles,
//! `reconnects_seen`, `first_frame_after_reconnect_ms`) are recorded only when each event
//! actually happens on the link clock (accept time or delivery time), never at scheduling time.

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::model::{ChunkDecision, Clock, SystemClock};
use crate::profile::{Direction, GapSchedule};

const HIST_BUCKETS: usize = 167;
const NO_SAMPLE: u64 = u64::MAX;

/// Fixed-size atomic histogram of applied chunk delays in milliseconds.
///
/// Uses bounded memory (~1.3 KiB), zero per-frame allocations, and relaxed atomics
/// so proxy threads never contend or block on locks.
#[derive(Debug)]
pub struct DelayHistogram {
    buckets: [AtomicU64; HIST_BUCKETS],
    max_ms: AtomicU64,
}

impl Default for DelayHistogram {
    fn default() -> Self {
        Self::new()
    }
}

impl DelayHistogram {
    /// Creates a zeroed delay histogram.
    #[must_use]
    pub fn new() -> Self {
        Self {
            buckets: std::array::from_fn(|_| AtomicU64::new(0)),
            max_ms: AtomicU64::new(0),
        }
    }

    /// Records one applied delay sample in milliseconds.
    pub fn record(&self, delay_ms: u64) {
        let idx = delay_bucket_index(delay_ms);
        self.buckets[idx].fetch_add(1, Ordering::Relaxed);
        self.max_ms.fetch_max(delay_ms, Ordering::Relaxed);
    }

    /// Returns `(p50_ms, p95_ms, max_ms)` from the recorded samples, or `(0, 0, 0)` when empty.
    #[must_use]
    pub fn percentiles(&self) -> (u64, u64, u64) {
        let mut counts = [0u64; HIST_BUCKETS];
        let mut total = 0u64;
        for (slot, bucket) in counts.iter_mut().zip(self.buckets.iter()) {
            let n = bucket.load(Ordering::Relaxed);
            *slot = n;
            total = total.saturating_add(n);
        }
        if total == 0 {
            return (0, 0, 0);
        }
        let max_ms = self.max_ms.load(Ordering::Relaxed);
        let p50 = percentile_from_counts(&counts, total, 50).min(max_ms);
        let p95 = percentile_from_counts(&counts, total, 95).min(max_ms);
        (p50, p95, max_ms)
    }

    /// Resets all buckets and the recorded maximum to zero.
    pub fn reset(&self) {
        for bucket in &self.buckets {
            bucket.store(0, Ordering::Relaxed);
        }
        self.max_ms.store(0, Ordering::Relaxed);
    }
}

fn delay_bucket_index(ms: u64) -> usize {
    let idx = if ms <= 40 {
        ms
    } else if ms <= 240 {
        40 + (ms - 40).div_ceil(5)
    } else if ms <= 1_040 {
        80 + (ms - 240).div_ceil(20)
    } else if ms <= 4_040 {
        120 + (ms - 1_040).div_ceil(100)
    } else if ms <= 19_040 {
        150 + (ms - 4_040).div_ceil(1_000)
    } else {
        (HIST_BUCKETS - 1) as u64
    };
    usize::try_from(idx).unwrap_or(HIST_BUCKETS - 1).min(HIST_BUCKETS - 1)
}

const fn delay_bucket_upper_ms(idx: usize) -> u64 {
    let i = idx as u64;
    if i <= 40 {
        i
    } else if i <= 80 {
        40 + (i - 40) * 5
    } else if i <= 120 {
        240 + (i - 80) * 20
    } else if i <= 150 {
        1_040 + (i - 120) * 100
    } else if i <= 165 {
        4_040 + (i - 150) * 1_000
    } else {
        u64::MAX
    }
}

fn percentile_from_counts(counts: &[u64; HIST_BUCKETS], total: u64, pct: u64) -> u64 {
    let target = total.saturating_mul(pct).div_ceil(100).max(1);
    let mut seen = 0u64;
    for (idx, &n) in counts.iter().enumerate() {
        seen = seen.saturating_add(n);
        if seen >= target {
            return delay_bucket_upper_ms(idx);
        }
    }
    u64::MAX
}

/// Snapshot of per-direction traffic measurements owned by [`LinkMetrics`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DirectionMeasurement {
    /// Forwarded payload bytes in this direction.
    ///
    /// - Basis: traffic.
    /// - Unit: payload bytes.
    /// - When recorded: at delivery time, after the chunk waits until `depart_ns` on the
    ///   shared clock and destination `write_all` + `flush` succeed.
    /// - Reset: zeroed to `0`.
    pub bytes_forwarded: u64,
    /// Forwarded chunks/frames in this direction.
    ///
    /// - Basis: traffic.
    /// - Unit: TCP read chunks.
    /// - When recorded: at delivery time, after destination `write_all` + `flush` succeed.
    /// - Reset: zeroed to `0`.
    pub frames_forwarded: u64,
    /// Chunks/frames that experienced simulated packet loss (modeled as RTO stalls on TCP).
    ///
    /// - Basis: traffic.
    /// - Unit: chunks with `ChunkDecision::stalled == true`.
    /// - When recorded: at delivery time, when the stalled chunk completes its wait and is
    ///   written and flushed to the destination socket (never at scheduling time).
    /// - Reset: zeroed to `0`.
    pub frames_dropped_by_loss: u64,
    /// Chunks/frames that incurred non-zero applied delay.
    ///
    /// - Basis: traffic.
    /// - Unit: chunks with `applied_delay_ms > 0`.
    /// - When recorded: at delivery time, when the delayed chunk is written and flushed to
    ///   the destination socket (never at scheduling time).
    /// - Reset: zeroed to `0`.
    pub frames_delayed: u64,
    /// Median (50th-percentile) applied chunk delay in milliseconds (`0` when no chunks were delivered).
    ///
    /// - Basis: traffic (`(depart_ns - arrival_ns) / 1_000_000` on the shared [`LinkMetrics`] clock).
    /// - Unit: whole milliseconds (histogram bucket upper bound clamped to `delay_max_ms`).
    /// - When recorded: sampled at delivery time, when each chunk is written and flushed to
    ///   the destination socket (never at scheduling time).
    /// - Reset: clears the histogram so this returns `0`.
    pub delay_p50_ms: u64,
    /// 95th-percentile applied chunk delay in milliseconds (`0` when no chunks were delivered).
    ///
    /// - Basis: traffic (`(depart_ns - arrival_ns) / 1_000_000` on the shared [`LinkMetrics`] clock).
    /// - Unit: whole milliseconds (histogram bucket upper bound clamped to `delay_max_ms`).
    /// - When recorded: sampled at delivery time, when each chunk is written and flushed to
    ///   the destination socket (never at scheduling time).
    /// - Reset: clears the histogram so this returns `0`.
    pub delay_p95_ms: u64,
    /// Maximum applied chunk delay in milliseconds (`0` when no chunks were delivered).
    ///
    /// - Basis: traffic (`(depart_ns - arrival_ns) / 1_000_000` on the shared [`LinkMetrics`] clock).
    /// - Unit: whole milliseconds.
    /// - When recorded: sampled at delivery time, when each chunk is written and flushed to
    ///   the destination socket (never at scheduling time).
    /// - Reset: cleared to `0`.
    pub delay_max_ms: u64,
}

/// Snapshot of cumulative measurements across a simulated link session.
///
/// Every counter and timestamp in this snapshot is owned by one [`LinkMetrics`] instance and
/// evaluated against that collector's single shared [`Clock`], including across reconnects,
/// concurrent connections, both directions, resets, and schedule step transitions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LinkMeasurements {
    /// Elapsed milliseconds since [`LinkMetrics`] creation or the last reset.
    ///
    /// - Basis: clock (`(now_ns - epoch_offset_ns) / 1_000_000` on the shared [`LinkMetrics`] clock).
    /// - Unit: whole milliseconds.
    /// - When recorded: computed on read (`snapshot` / `snapshot_at`).
    /// - Reset: re-anchors `epoch_offset_ns` to `now_ns` so this restarts from `0`.
    pub elapsed_ms: u64,
    /// Client -> target (away -> home) traffic counters and applied delay percentiles.
    pub up: DirectionMeasurement,
    /// Target -> client (home -> away) traffic counters and applied delay percentiles.
    pub down: DirectionMeasurement,
    /// Number of distinct contiguous blackout/gap windows that have elapsed in the current epoch.
    ///
    /// - Basis: clock (pure function of elapsed time on the shared [`LinkMetrics`] clock and
    ///   active profile/schedule gap segments plus manual blackouts; independent of traffic,
    ///   connection count, and directions).
    /// - Unit: count of distinct contiguous blackout intervals with at least 1 ns elapsed in
    ///   `[epoch_offset_ns, now_ns)`. Touching blackout windows across a schedule step change
    ///   merge into one contiguous blackout; future windows count `0`.
    /// - When recorded: integrated on read (`snapshot` / `snapshot_at`).
    /// - Reset: prunes prior segments and re-anchors the active segment at `now_ns`, so this
    ///   restarts from `0` and an ongoing blackout counts only after post-reset time elapses.
    pub blackout_count: u64,
    /// Total elapsed blackout/gap duration in milliseconds in the current epoch.
    ///
    /// - Basis: clock (pure function of elapsed time on the shared [`LinkMetrics`] clock and
    ///   active profile/schedule gap segments plus manual blackouts; independent of traffic).
    /// - Unit: whole milliseconds (`total_elapsed_blackout_ns / 1_000_000`). A window in
    ///   progress contributes only its elapsed portion up to `now_ns`; future windows contribute `0`.
    /// - When recorded: integrated on read (`snapshot` / `snapshot_at`).
    /// - Reset: prunes prior segments and re-anchors the active segment at `now_ns`, so this
    ///   restarts from `0`.
    pub blackout_total_ms: u64,
    /// Whether a blackout/gap window is currently in progress at the snapshot timestamp.
    ///
    /// - Basis: clock (active profile gap schedule and manual blackout state at `now_ns`;
    ///   independent of traffic).
    /// - Unit: boolean (`true` when `now_ns` falls inside an active blackout window).
    /// - When recorded: evaluated on read (`snapshot` / `snapshot_at`).
    /// - Reset: reflects the live clock state at `now_ns` (remains `true` if reset inside a window).
    pub blackout_in_progress: bool,
    /// Number of additional proxied TCP connections accepted after the initial connection.
    ///
    /// - Basis: traffic.
    /// - Unit: accepted proxied TCP connections after connection #1 of this [`LinkMetrics`] lifetime.
    /// - When recorded: at TCP accept time (`record_connection`), after upstream connect succeeds.
    /// - Reset: zeroed to `0` while keeping the record that connection #1 already occurred.
    pub reconnects_seen: u64,
    /// Milliseconds from start (or last reset) to the first forwarded frame after the latest
    /// accepted proxied connection.
    ///
    /// - Basis: traffic, timestamped on the shared [`LinkMetrics`] clock.
    /// - Unit: whole milliseconds (`(now_ns - epoch_offset_ns) / 1_000_000`), or `None`.
    /// - When recorded: at delivery time of the first forwarded chunk in either direction after
    ///   the most recent accepted connection (`record_delivered` / `record_delivered_at`).
    /// - Reset: cleared to `None` and disarms any pending post-connection wait until another
    ///   connection is accepted.
    pub first_frame_after_reconnect_ms: Option<u64>,
}

#[derive(Debug, Default)]
struct DirectionMetrics {
    bytes_forwarded: AtomicU64,
    frames_forwarded: AtomicU64,
    frames_dropped_by_loss: AtomicU64,
    frames_delayed: AtomicU64,
    delay: DelayHistogram,
}

impl DirectionMetrics {
    fn snapshot(&self) -> DirectionMeasurement {
        let (delay_p50_ms, delay_p95_ms, delay_max_ms) = self.delay.percentiles();
        DirectionMeasurement {
            bytes_forwarded: self.bytes_forwarded.load(Ordering::Relaxed),
            frames_forwarded: self.frames_forwarded.load(Ordering::Relaxed),
            frames_dropped_by_loss: self.frames_dropped_by_loss.load(Ordering::Relaxed),
            frames_delayed: self.frames_delayed.load(Ordering::Relaxed),
            delay_p50_ms,
            delay_p95_ms,
            delay_max_ms,
        }
    }

    fn reset(&self) {
        self.bytes_forwarded.store(0, Ordering::Relaxed);
        self.frames_forwarded.store(0, Ordering::Relaxed);
        self.frames_dropped_by_loss.store(0, Ordering::Relaxed);
        self.frames_delayed.store(0, Ordering::Relaxed);
        self.delay.reset();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GapSegment {
    start_ns: u64,
    end_ns: Option<u64>,
    gap: Option<GapSchedule>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ManualBlackout {
    start_ns: u64,
    end_ns: Option<u64>,
}

#[derive(Debug, Clone, Copy, Default)]
struct SegmentIntegration {
    count: u64,
    total_ns: u128,
    touches_start: bool,
    touches_end: bool,
}

#[derive(Debug, Default)]
struct IntegrationAcc {
    count: u64,
    total_ns: u128,
    prev_blackout_end_ns: Option<u64>,
}

impl IntegrationAcc {
    fn fold(&mut self, a: u64, b: u64, part: SegmentIntegration) {
        if part.count > 0 {
            let merged = self.prev_blackout_end_ns == Some(a) && part.touches_start;
            self.count = self.count.saturating_add(part.count - u64::from(merged));
            self.total_ns = self.total_ns.saturating_add(part.total_ns);
            self.prev_blackout_end_ns = part.touches_end.then_some(b);
        } else {
            self.prev_blackout_end_ns = None;
        }
    }
}

#[derive(Debug)]
struct BlackoutTimeline {
    epoch_ns: u64,
    segments: Vec<GapSegment>,
    manual_blackouts: Vec<ManualBlackout>,
}

impl BlackoutTimeline {
    fn new(start_ns: u64, initial_gap: Option<GapSchedule>) -> Self {
        Self {
            epoch_ns: start_ns,
            segments: vec![GapSegment {
                start_ns,
                end_ns: None,
                gap: initial_gap,
            }],
            manual_blackouts: Vec::new(),
        }
    }

    fn set_gap_schedule(&mut self, gap: Option<GapSchedule>, now_ns: u64) {
        if let Some(last) = self.segments.last_mut() {
            if last.gap == gap {
                return;
            }
            let change_ns = now_ns.max(last.start_ns);
            if change_ns == last.start_ns {
                last.gap = gap;
                return;
            }
            last.end_ns = Some(change_ns);
            self.segments.push(GapSegment {
                start_ns: change_ns,
                end_ns: None,
                gap,
            });
        } else {
            self.segments.push(GapSegment {
                start_ns: now_ns,
                end_ns: None,
                gap,
            });
        }
    }

    fn set_manual_blackout(&mut self, active: bool, now_ns: u64) {
        if active {
            if self.manual_blackouts.last().is_some_and(|m| m.end_ns.is_none()) {
                return;
            }
            self.manual_blackouts.push(ManualBlackout {
                start_ns: now_ns,
                end_ns: None,
            });
        } else if let Some(last) = self.manual_blackouts.last_mut()
            && last.end_ns.is_none()
        {
            let end_ns = now_ns.max(last.start_ns);
            if end_ns == last.start_ns {
                self.manual_blackouts.pop();
            } else {
                last.end_ns = Some(end_ns);
            }
        }
    }

    fn reset(&mut self, now_ns: u64) {
        self.epoch_ns = now_ns;
        self.segments.retain_mut(|seg| {
            if let Some(end_ns) = seg.end_ns
                && end_ns <= now_ns
            {
                return false;
            }
            seg.start_ns = seg.start_ns.max(now_ns);
            true
        });
        if self.segments.is_empty() {
            self.segments.push(GapSegment {
                start_ns: now_ns,
                end_ns: None,
                gap: None,
            });
        }
        self.manual_blackouts.retain_mut(|m| {
            if let Some(end_ns) = m.end_ns
                && end_ns <= now_ns
            {
                return false;
            }
            m.start_ns = m.start_ns.max(now_ns);
            true
        });
    }

    fn active_gap_at(&self, now_ns: u64) -> Option<GapSchedule> {
        self.segments
            .iter()
            .rev()
            .find(|seg| seg.start_ns <= now_ns && seg.end_ns.is_none_or(|e| now_ns < e))
            .and_then(|seg| seg.gap)
    }

    fn is_in_progress(&self, now_ns: u64) -> bool {
        let manual_active = self
            .manual_blackouts
            .iter()
            .any(|m| m.start_ns <= now_ns && m.end_ns.is_none_or(|e| now_ns < e));
        manual_active || is_in_gap(self.active_gap_at(now_ns), now_ns)
    }

    fn evaluate(&self, now_ns: u64) -> (u64, u64, u64, bool) {
        let elapsed_ms = now_ns.saturating_sub(self.epoch_ns) / 1_000_000;
        let in_progress = self.is_in_progress(now_ns);
        if now_ns <= self.epoch_ns {
            return (elapsed_ms, 0, 0, in_progress);
        }

        let mut acc = IntegrationAcc::default();
        if self.manual_blackouts.is_empty() {
            for seg in &self.segments {
                let a = seg.start_ns.max(self.epoch_ns);
                let b = seg.end_ns.unwrap_or(now_ns).min(now_ns);
                if a >= b {
                    continue;
                }
                let part = seg
                    .gap
                    .map_or_else(SegmentIntegration::default, |gap| integrate_gap_segment(a, b, gap));
                acc.fold(a, b, part);
            }
        } else {
            let manuals = self.merged_manual_intervals(now_ns);
            for seg in &self.segments {
                let a = seg.start_ns.max(self.epoch_ns);
                let b = seg.end_ns.unwrap_or(now_ns).min(now_ns);
                if a >= b {
                    continue;
                }
                integrate_segment_with_manuals(&mut acc, a, b, seg.gap, &manuals);
            }
        }

        let total_ms = u64::try_from(acc.total_ns / 1_000_000).unwrap_or(u64::MAX);
        (elapsed_ms, acc.count, total_ms, in_progress)
    }

    fn merged_manual_intervals(&self, now_ns: u64) -> Vec<(u64, u64)> {
        let mut intervals: Vec<(u64, u64)> = self
            .manual_blackouts
            .iter()
            .filter_map(|m| {
                let s = m.start_ns.max(self.epoch_ns);
                let e = m.end_ns.unwrap_or(now_ns).min(now_ns);
                (s < e).then_some((s, e))
            })
            .collect();
        intervals.sort_unstable();
        let mut merged: Vec<(u64, u64)> = Vec::with_capacity(intervals.len());
        for (s, e) in intervals {
            if let Some(last) = merged.last_mut()
                && s <= last.1
            {
                last.1 = last.1.max(e);
            } else {
                merged.push((s, e));
            }
        }
        merged
    }
}

fn integrate_segment_with_manuals(
    acc: &mut IntegrationAcc,
    a: u64,
    b: u64,
    gap: Option<GapSchedule>,
    manuals: &[(u64, u64)],
) {
    let mut cursor = a;
    for &(ms, me) in manuals {
        if me <= cursor {
            continue;
        }
        if ms >= b {
            break;
        }
        if ms > cursor {
            let part = gap.map_or_else(SegmentIntegration::default, |g| integrate_gap_segment(cursor, ms, g));
            acc.fold(cursor, ms, part);
            cursor = ms;
        }
        let m_end = me.min(b);
        if m_end > cursor {
            acc.fold(
                cursor,
                m_end,
                SegmentIntegration {
                    count: 1,
                    total_ns: u128::from(m_end - cursor),
                    touches_start: true,
                    touches_end: true,
                },
            );
            cursor = m_end;
        }
    }
    if cursor < b {
        let part = gap.map_or_else(SegmentIntegration::default, |g| integrate_gap_segment(cursor, b, g));
        acc.fold(cursor, b, part);
    }
}

fn is_in_gap(gap: Option<GapSchedule>, now_ns: u64) -> bool {
    let Some(g) = gap else {
        return false;
    };
    if g.interval_ms == 0 || g.duration_ms == 0 {
        return false;
    }
    let interval_ns = u128::from(g.interval_ms) * 1_000_000;
    let duration_ns = u128::from(g.duration_ms) * 1_000_000;
    let cycle_ns = interval_ns + duration_ns;
    (u128::from(now_ns) % cycle_ns) >= interval_ns
}

fn integrate_gap_segment(a: u64, b: u64, gap: GapSchedule) -> SegmentIntegration {
    if a >= b || gap.interval_ms == 0 || gap.duration_ms == 0 {
        return SegmentIntegration::default();
    }
    let interval_ns = u128::from(gap.interval_ms) * 1_000_000;
    let duration_ns = u128::from(gap.duration_ms) * 1_000_000;
    let cycle_ns = interval_ns + duration_ns;
    let a128 = u128::from(a);
    let b128 = u128::from(b);

    if b128 <= interval_ns {
        return SegmentIntegration::default();
    }
    let k_min = a128 / cycle_ns;
    let k_max = (b128 - 1 - interval_ns) / cycle_ns;
    if k_min > k_max {
        return SegmentIntegration::default();
    }

    let count = u64::try_from(k_max - k_min + 1).unwrap_or(u64::MAX);
    if k_min == k_max {
        let w_start = k_min * cycle_ns + interval_ns;
        let w_end = (k_min + 1) * cycle_ns;
        let clipped_start = w_start.max(a128);
        let clipped_end = w_end.min(b128);
        return SegmentIntegration {
            count,
            total_ns: clipped_end.saturating_sub(clipped_start),
            touches_start: w_start <= a128,
            touches_end: w_end >= b128,
        };
    }

    let first_start = k_min * cycle_ns + interval_ns;
    let first_end = (k_min + 1) * cycle_ns;
    let first_ns = first_end - first_start.max(a128);

    let last_start = k_max * cycle_ns + interval_ns;
    let last_end = (k_max + 1) * cycle_ns;
    let last_ns = last_end.min(b128) - last_start;

    let mid_ns = (k_max - k_min - 1) * duration_ns;

    SegmentIntegration {
        count,
        total_ns: first_ns + mid_ns + last_ns,
        touches_start: first_start <= a128,
        touches_end: last_end >= b128,
    }
}

/// Shared measurement collector attached to one or more [`crate::LinkProxy`] sessions.
///
/// Owns one [`Clock`] and every measurement counter for the simulated link session.
/// Proxy data-plane threads update only atomic traffic counters at delivery time; clock-based
/// blackout metrics are integrated across profile segments on read (`snapshot` / `snapshot_at`).
pub struct LinkMetrics {
    clock: Arc<dyn Clock>,
    epoch_offset_ns: AtomicU64,
    up: DirectionMetrics,
    down: DirectionMetrics,
    has_initial_connection: AtomicBool,
    reconnects_seen: AtomicU64,
    awaiting_first_frame: AtomicBool,
    first_frame_after_reconnect_ms: AtomicU64,
    blackout_timeline: Mutex<BlackoutTimeline>,
}

impl fmt::Debug for LinkMetrics {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LinkMetrics")
            .field("epoch_offset_ns", &self.epoch_offset_ns.load(Ordering::Relaxed))
            .field("reconnects_seen", &self.reconnects_seen.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl Default for LinkMetrics {
    fn default() -> Self {
        Self::new()
    }
}

impl LinkMetrics {
    /// Creates a new zeroed collector anchored at a fresh [`SystemClock`] (origin `0`).
    #[must_use]
    pub fn new() -> Self {
        Self::with_clock_at(Arc::new(SystemClock::new()), 0, None)
    }

    /// Creates a new zeroed collector anchored at `clock.now_ns()` on an injected [`Clock`].
    #[must_use]
    pub fn with_clock(clock: Arc<dyn Clock>) -> Self {
        let start_ns = clock.now_ns();
        Self::with_clock_at(clock, start_ns, None)
    }

    /// Creates a new zeroed collector anchored at `clock.now_ns()` with an initial periodic gap schedule.
    #[must_use]
    pub fn with_clock_and_gap(clock: Arc<dyn Clock>, gap: Option<GapSchedule>) -> Self {
        let start_ns = clock.now_ns();
        Self::with_clock_at(clock, start_ns, gap)
    }

    fn with_clock_at(clock: Arc<dyn Clock>, start_ns: u64, initial_gap: Option<GapSchedule>) -> Self {
        Self {
            clock,
            epoch_offset_ns: AtomicU64::new(start_ns),
            up: DirectionMetrics::default(),
            down: DirectionMetrics::default(),
            has_initial_connection: AtomicBool::new(false),
            reconnects_seen: AtomicU64::new(0),
            awaiting_first_frame: AtomicBool::new(false),
            first_frame_after_reconnect_ms: AtomicU64::new(NO_SAMPLE),
            blackout_timeline: Mutex::new(BlackoutTimeline::new(start_ns, initial_gap)),
        }
    }

    /// Returns a handle to the single shared [`Clock`] owned by this collector.
    #[must_use]
    pub fn clock(&self) -> Arc<dyn Clock> {
        Arc::clone(&self.clock)
    }

    /// Returns the current monotonic timestamp in nanoseconds on this collector's clock.
    #[must_use]
    pub fn now_ns(&self) -> u64 {
        self.clock.now_ns()
    }

    fn dir(&self, direction: Direction) -> &DirectionMetrics {
        match direction {
            Direction::Up => &self.up,
            Direction::Down => &self.down,
        }
    }

    fn elapsed_ms_at(&self, now_ns: u64) -> u64 {
        let offset = self.epoch_offset_ns.load(Ordering::Acquire);
        now_ns.saturating_sub(offset) / 1_000_000
    }

    /// Transitions the active periodic gap schedule at `clock.now_ns()`, closing the previous
    /// profile segment and opening the next.
    pub fn set_gap_schedule(&self, gap: Option<GapSchedule>) {
        self.set_gap_schedule_at(gap, self.clock.now_ns());
    }

    /// Deterministic variant of [`Self::set_gap_schedule`] evaluated at `now_ns`.
    pub fn set_gap_schedule_at(&self, gap: Option<GapSchedule>, now_ns: u64) {
        let mut timeline = self
            .blackout_timeline
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        timeline.set_gap_schedule(gap, now_ns);
    }

    /// Starts or ends a manual full-link blackout at `clock.now_ns()`.
    pub fn set_manual_blackout(&self, active: bool) {
        self.set_manual_blackout_at(active, self.clock.now_ns());
    }

    /// Deterministic variant of [`Self::set_manual_blackout`] evaluated at `now_ns`.
    pub fn set_manual_blackout_at(&self, active: bool, now_ns: u64) {
        let mut timeline = self
            .blackout_timeline
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        timeline.set_manual_blackout(active, now_ns);
    }

    /// Records a newly accepted proxied TCP connection without disturbing blackout accounting.
    pub fn record_connection(&self) {
        if self.has_initial_connection.swap(true, Ordering::AcqRel) {
            self.reconnects_seen.fetch_add(1, Ordering::Relaxed);
        }
        self.awaiting_first_frame.store(true, Ordering::Release);
    }

    /// Records a delivered chunk at `clock.now_ns()` (bytes, frames, loss stall, applied delay,
    /// and first-frame-after-reconnect timestamp).
    pub fn record_delivered(&self, direction: Direction, bytes: u64, decision: ChunkDecision) {
        self.record_delivered_at(direction, bytes, decision, self.clock.now_ns());
    }

    /// Deterministic variant of [`Self::record_delivered`] using an explicit delivery timestamp.
    pub fn record_delivered_at(&self, direction: Direction, bytes: u64, decision: ChunkDecision, now_ns: u64) {
        let dir = self.dir(direction);
        dir.bytes_forwarded.fetch_add(bytes, Ordering::Relaxed);
        dir.frames_forwarded.fetch_add(1, Ordering::Relaxed);
        if decision.stalled {
            dir.frames_dropped_by_loss.fetch_add(1, Ordering::Relaxed);
        }
        if decision.applied_delay_ms > 0 {
            dir.frames_delayed.fetch_add(1, Ordering::Relaxed);
        }
        dir.delay.record(decision.applied_delay_ms);
        if self.awaiting_first_frame.swap(false, Ordering::AcqRel) {
            let elapsed = self.elapsed_ms_at(now_ns);
            self.first_frame_after_reconnect_ms.store(elapsed, Ordering::Relaxed);
        }
    }

    /// Convenience helper recording an undelayed, unstalled forwarded chunk at `clock.now_ns()`.
    pub fn record_forwarded(&self, direction: Direction, bytes: u64) {
        self.record_forwarded_at(direction, bytes, self.clock.now_ns());
    }

    /// Deterministic variant of [`Self::record_forwarded`] using an explicit delivery timestamp.
    pub fn record_forwarded_at(&self, direction: Direction, bytes: u64, now_ns: u64) {
        self.record_delivered_at(
            direction,
            bytes,
            ChunkDecision {
                depart_ns: now_ns,
                applied_delay_ms: 0,
                stalled: false,
                entered_new_gap: false,
                gap_window: None,
            },
            now_ns,
        );
    }

    /// Resets all counters, histograms, and the measurement window origin to `clock.now_ns()`.
    pub fn reset(&self) {
        self.reset_at(self.clock.now_ns());
    }

    /// Deterministic variant of [`Self::reset`] anchored at `now_ns`.
    pub fn reset_at(&self, now_ns: u64) {
        let mut timeline = self
            .blackout_timeline
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.epoch_offset_ns.store(now_ns, Ordering::Release);
        timeline.reset(now_ns);
        self.up.reset();
        self.down.reset();
        self.reconnects_seen.store(0, Ordering::Relaxed);
        self.awaiting_first_frame.store(false, Ordering::Release);
        self.first_frame_after_reconnect_ms.store(NO_SAMPLE, Ordering::Relaxed);
    }

    /// Takes a consistent snapshot of all clock-based and traffic-based measurements at `clock.now_ns()`.
    #[must_use]
    pub fn snapshot(&self) -> LinkMeasurements {
        self.snapshot_at(self.clock.now_ns())
    }

    /// Deterministic variant of [`Self::snapshot`] evaluated at `now_ns`.
    #[must_use]
    pub fn snapshot_at(&self, now_ns: u64) -> LinkMeasurements {
        let (elapsed_ms, blackout_count, blackout_total_ms, blackout_in_progress) = {
            let timeline = self
                .blackout_timeline
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            timeline.evaluate(now_ns)
        };
        let first_raw = self.first_frame_after_reconnect_ms.load(Ordering::Relaxed);
        LinkMeasurements {
            elapsed_ms,
            up: self.up.snapshot(),
            down: self.down.snapshot(),
            blackout_count,
            blackout_total_ms,
            blackout_in_progress,
            reconnects_seen: self.reconnects_seen.load(Ordering::Relaxed),
            first_frame_after_reconnect_ms: (first_raw != NO_SAMPLE).then_some(first_raw),
        }
    }
}
