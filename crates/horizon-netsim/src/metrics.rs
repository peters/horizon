//! Link measurement collector, delay histogram, and owned clock-based blackout timeline.
//!
//! # Level-fact ownership
//!
//! Every open interval or "in progress" level fact in [`LinkMetrics`] is owned by at most
//! one live link controller at a time, represented by [`LinkMetricsGuard`]. Attaching a
//! second live owner while one is already attached is forbidden and returns
//! [`NetSimError::MetricsAlreadyAttached`].
//!
//! | Level fact | Owner | Set by | Closed by |
//! | --- | --- | --- | --- |
//! | Active link attachment (`active_owner`) | Single live [`LinkMetricsGuard`] (held by [`crate::LinkProxy`]) | [`LinkMetrics::attach`] / [`LinkMetrics::attach_at`] | [`LinkMetricsGuard::detach`] / [`LinkMetricsGuard::detach_at`] / `Drop` |
//! | Active periodic gap schedule (open `GapSegment`) | Single live [`LinkMetricsGuard`] | [`LinkMetrics::attach`] / [`LinkMetrics::attach_at`] (`LinkStateSnapshot::gap`), [`LinkMetricsGuard::set_gap_schedule`] / `set_gap_schedule_at` | Next `set_gap_schedule` / `set_gap_schedule_at`, or [`LinkMetricsGuard::detach`] / `detach_at` / `Drop` |
//! | Manual full-link blackout (open `ManualBlackout`) | Single live [`LinkMetricsGuard`] | [`LinkMetrics::attach`] / [`LinkMetrics::attach_at`] (`LinkStateSnapshot::manual_blackout`), [`LinkMetricsGuard::set_manual_blackout`] / `set_manual_blackout_at` | `set_manual_blackout(false)` / `set_manual_blackout_at(false, now_ns)`, or [`LinkMetricsGuard::detach`] / `detach_at` / `Drop` |
//! | Post-connection first-frame wait (`awaiting_first_frame`) | Single live [`LinkMetricsGuard`] | [`LinkMetrics::attach`] / [`LinkMetrics::attach_at`] (`LinkStateSnapshot::awaiting_first_frame`), [`LinkMetricsGuard::record_connection`] | First [`LinkMetricsGuard::record_delivered`] / `record_delivered_at`, [`LinkMetrics::reset`] / `reset_at`, or [`LinkMetricsGuard::detach`] / `detach_at` / `Drop` |
//! | `blackout_in_progress` (reported snapshot level) | Derived from live [`LinkMetricsGuard`]'s open `GapSegment` and `ManualBlackout` | Live owner attached and `now_ns` inside open manual blackout or open gap window | Automatically `false` whenever detached or outside both intervals |
//!
//! Traffic counters (`bytes_forwarded`, `frames_forwarded`, `frames_dropped_by_loss`,
//! `frames_delayed`, delay percentiles, `reconnects_seen`, `first_frame_after_reconnect_ms`)
//! are cumulative event counters recorded only when each event actually happens on the link
//! clock (accept time or delivery time), never at scheduling time.

mod timeline;

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use self::timeline::BlackoutTimeline;
use crate::NetSimError;
use crate::model::{ChunkDecision, Clock, SystemClock};
use crate::profile::{Direction, GapSchedule};

const HIST_BUCKETS: usize = 167;
const NO_SAMPLE: u64 = u64::MAX;
const NO_OWNER: u64 = 0;

/// Full initial state of every level fact owned by a live link controller when attaching
/// to a [`LinkMetrics`] collector.
///
/// Intentionally does not implement `Default`: every caller must supply every field
/// explicitly so no level fact can be silently inherited from a prior owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkStateSnapshot {
    /// Active periodic gap schedule of the attaching link (`None` when periodic gaps are disabled).
    pub gap: Option<GapSchedule>,
    /// Whether the attaching link starts with a manual full-link blackout active.
    pub manual_blackout: bool,
    /// Whether the attaching link is currently awaiting the first delivered frame after an
    /// accepted connection.
    pub awaiting_first_frame: bool,
}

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
    /// - Unit: segments of at most 1448 bytes.
    /// - When recorded: at delivery time, after destination `write_all` + `flush` succeed.
    /// - Reset: zeroed to `0`.
    pub frames_forwarded: u64,
    /// Segments that arrived after a simulated random loss.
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
/// concurrent connections, both directions, resets, proxy replacements, and schedule steps.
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
    /// Number of distinct contiguous blackout/gap windows that have elapsed while an owner was live.
    ///
    /// - Basis: clock (pure function of elapsed time on the shared [`LinkMetrics`] clock during
    ///   intervals when an owner was attached and in a scheduled gap or manual blackout;
    ///   independent of traffic, connection count, and directions).
    /// - Unit: count of distinct contiguous blackout intervals with at least 1 ns elapsed in
    ///   `[epoch_offset_ns, now_ns)`. Touching blackout windows across a step change or instant
    ///   replacement merge into one contiguous blackout; future windows and detached intervals
    ///   count `0`.
    /// - When recorded: integrated on read (`snapshot` / `snapshot_at`).
    /// - Reset: prunes prior segments and re-anchors any active live-owner segment or manual
    ///   blackout at `now_ns`, so this restarts from `0` and an ongoing blackout counts only
    ///   after post-reset time elapses.
    pub blackout_count: u64,
    /// Total elapsed blackout/gap duration in milliseconds in the current epoch while an owner was live.
    ///
    /// - Basis: clock (pure function of elapsed time on the shared [`LinkMetrics`] clock during
    ///   intervals when an owner was attached and in blackout; independent of traffic).
    /// - Unit: whole milliseconds (`total_elapsed_blackout_ns / 1_000_000`). A window in
    ///   progress contributes only its elapsed portion up to `now_ns`; future windows and detached
    ///   intervals contribute `0`.
    /// - When recorded: integrated on read (`snapshot` / `snapshot_at`).
    /// - Reset: prunes prior segments and re-anchors any active live-owner segment or manual
    ///   blackout at `now_ns`, so this restarts from `0`.
    pub blackout_total_ms: u64,
    /// Whether the currently attached live owner is in a blackout/gap window at the snapshot timestamp.
    ///
    /// - Basis: clock + owner presence (`false` whenever no owner is attached).
    /// - Unit: boolean (`true` only when a live owner is attached and `now_ns` falls inside its
    ///   active manual blackout or periodic gap window).
    /// - When recorded: evaluated on read (`snapshot` / `snapshot_at`).
    /// - Reset: reflects the live owner's state at `now_ns` (stays `true` if reset while a live
    ///   owner is in a manual or scheduled blackout; `false` when detached).
    pub blackout_in_progress: bool,
    /// Number of additional proxied TCP connections accepted after the initial connection.
    ///
    /// - Basis: traffic.
    /// - Unit: accepted proxied TCP connections after connection #1 of this [`LinkMetrics`] lifetime.
    /// - When recorded: when the upstream connect succeeds (`record_connection`), after the
    ///   simulated connection setup.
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

/// Exclusive ownership guard for one live link controller attached to a [`LinkMetrics`] collector.
///
/// Every level-mutating and event-recording operation on [`LinkMetrics`] requires this guard.
/// Dropping the guard detaches at `clock.now_ns()`, closing every open blackout interval and
/// zeroing every level fact. Calling [`Self::detach`] or [`Self::detach_at`] detaches eagerly
/// and idempotently.
#[derive(Debug)]
pub struct LinkMetricsGuard {
    metrics: Arc<LinkMetrics>,
    owner_id: u64,
    attached: AtomicBool,
}

impl LinkMetricsGuard {
    /// Returns a shared handle to the underlying [`LinkMetrics`] collector.
    #[must_use]
    pub fn collector(&self) -> Arc<LinkMetrics> {
        Arc::clone(&self.metrics)
    }

    /// Returns a handle to the single shared [`Clock`] owned by the collector.
    #[must_use]
    pub fn clock(&self) -> Arc<dyn Clock> {
        self.metrics.clock()
    }

    /// Returns `true` while this guard still owns the collector.
    #[must_use]
    pub fn is_attached(&self) -> bool {
        self.attached.load(Ordering::Acquire)
    }

    /// Takes a snapshot of all collector measurements at `clock.now_ns()`.
    #[must_use]
    pub fn snapshot(&self) -> LinkMeasurements {
        self.metrics.snapshot()
    }

    /// Takes a snapshot of all collector measurements at `now_ns`.
    #[must_use]
    pub fn snapshot_at(&self, now_ns: u64) -> LinkMeasurements {
        self.metrics.snapshot_at(now_ns)
    }

    /// Transitions the active periodic gap schedule at `clock.now_ns()`, closing the previous
    /// segment and opening the next. No-op once detached.
    pub fn set_gap_schedule(&self, gap: Option<GapSchedule>) {
        self.set_gap_schedule_at(gap, self.metrics.now_ns());
    }

    /// Deterministic variant of [`Self::set_gap_schedule`] evaluated at `now_ns`.
    pub fn set_gap_schedule_at(&self, gap: Option<GapSchedule>, now_ns: u64) {
        if !self.attached.load(Ordering::Acquire) {
            return;
        }
        let mut timeline = self
            .metrics
            .blackout_timeline
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        timeline.set_gap_schedule(self.owner_id, gap, now_ns);
    }

    /// Starts or ends a manual full-link blackout at `clock.now_ns()`. No-op once detached.
    pub fn set_manual_blackout(&self, active: bool) {
        self.set_manual_blackout_at(active, self.metrics.now_ns());
    }

    /// Deterministic variant of [`Self::set_manual_blackout`] evaluated at `now_ns`.
    pub fn set_manual_blackout_at(&self, active: bool, now_ns: u64) {
        if !self.attached.load(Ordering::Acquire) {
            return;
        }
        let mut timeline = self
            .metrics
            .blackout_timeline
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        timeline.set_manual_blackout(self.owner_id, active, now_ns);
    }

    /// Counts the connections of all proxies that used this collector. A reset does not restart it.
    pub(crate) fn next_connection_number(&self) -> u64 {
        self.metrics.connection_numbers.fetch_add(1, Ordering::Relaxed)
    }

    /// Records a newly accepted proxied TCP connection without disturbing blackout accounting.
    /// No-op once detached.
    pub fn record_connection(&self) {
        if !self.attached.load(Ordering::Acquire) {
            return;
        }
        self.metrics.record_connection_for(self.owner_id);
    }

    /// Records a delivered chunk at `clock.now_ns()` (bytes, frames, loss stall, applied delay,
    /// and first-frame-after-reconnect timestamp). No-op once detached.
    pub fn record_delivered(&self, direction: Direction, bytes: u64, decision: ChunkDecision) {
        self.record_delivered_at(direction, bytes, decision, self.metrics.now_ns());
    }

    /// Deterministic variant of [`Self::record_delivered`] using an explicit delivery timestamp.
    pub fn record_delivered_at(&self, direction: Direction, bytes: u64, decision: ChunkDecision, now_ns: u64) {
        if !self.attached.load(Ordering::Acquire) {
            return;
        }
        self.metrics
            .record_delivered_for(self.owner_id, direction, bytes, decision, now_ns);
    }

    /// Convenience helper recording an undelayed, unstalled forwarded chunk at `clock.now_ns()`.
    pub fn record_forwarded(&self, direction: Direction, bytes: u64) {
        self.record_forwarded_at(direction, bytes, self.metrics.now_ns());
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

    /// Detaches this owner at `clock.now_ns()`, closing every open blackout interval and
    /// zeroing every level fact. Idempotent.
    pub fn detach(&self) {
        self.detach_at(self.metrics.now_ns());
    }

    /// Deterministic variant of [`Self::detach`] evaluated at `now_ns`. Idempotent.
    pub fn detach_at(&self, now_ns: u64) {
        if self.attached.swap(false, Ordering::AcqRel) {
            self.metrics.detach_owner(self.owner_id, now_ns);
        }
    }
}

impl Drop for LinkMetricsGuard {
    fn drop(&mut self) {
        self.detach();
    }
}

/// Shared measurement collector for a simulated link session.
///
/// Owns one [`Clock`] and every measurement counter for the session. At most one live
/// controller may be attached at a time via [`Self::attach`] / [`Self::attach_at`], which
/// returns a [`LinkMetricsGuard`] whose `Drop` closes every open interval and zeroes every
/// level fact. While detached, cumulative event counters and closed blackout intervals
/// remain readable, and `blackout_in_progress` is always `false`.
pub struct LinkMetrics {
    clock: Arc<dyn Clock>,
    epoch_offset_ns: AtomicU64,
    active_owner_id: AtomicU64,
    up: DirectionMetrics,
    down: DirectionMetrics,
    has_initial_connection: AtomicBool,
    reconnects_seen: AtomicU64,
    connection_numbers: AtomicU64,
    awaiting_first_frame: AtomicBool,
    first_frame_after_reconnect_ms: AtomicU64,
    blackout_timeline: Mutex<BlackoutTimeline>,
}

impl fmt::Debug for LinkMetrics {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LinkMetrics")
            .field("epoch_offset_ns", &self.epoch_offset_ns.load(Ordering::Relaxed))
            .field("attached", &self.is_attached())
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
    /// Creates a new detached, zeroed collector anchored at a fresh [`SystemClock`] (origin `0`).
    #[must_use]
    pub fn new() -> Self {
        Self::with_clock_at(Arc::new(SystemClock::new()), 0)
    }

    /// Creates a new detached, zeroed collector anchored at `clock.now_ns()` on an injected [`Clock`].
    #[must_use]
    pub fn with_clock(clock: Arc<dyn Clock>) -> Self {
        let start_ns = clock.now_ns();
        Self::with_clock_at(clock, start_ns)
    }

    fn with_clock_at(clock: Arc<dyn Clock>, start_ns: u64) -> Self {
        Self {
            clock,
            epoch_offset_ns: AtomicU64::new(start_ns),
            active_owner_id: AtomicU64::new(NO_OWNER),
            up: DirectionMetrics::default(),
            down: DirectionMetrics::default(),
            has_initial_connection: AtomicBool::new(false),
            reconnects_seen: AtomicU64::new(0),
            connection_numbers: AtomicU64::new(0),
            awaiting_first_frame: AtomicBool::new(false),
            first_frame_after_reconnect_ms: AtomicU64::new(NO_SAMPLE),
            blackout_timeline: Mutex::new(BlackoutTimeline::new(start_ns)),
        }
    }

    /// Attaches a live link controller at `clock.now_ns()`, initializing every level fact
    /// from `snapshot`.
    ///
    /// # Errors
    /// Returns [`NetSimError::MetricsAlreadyAttached`] if another live owner is already attached.
    pub fn attach(self: &Arc<Self>, snapshot: LinkStateSnapshot) -> Result<LinkMetricsGuard, NetSimError> {
        self.attach_at(snapshot, self.clock.now_ns())
    }

    /// Deterministic variant of [`Self::attach`] evaluated at `now_ns`.
    ///
    /// # Errors
    /// Returns [`NetSimError::MetricsAlreadyAttached`] if another live owner is already attached.
    pub fn attach_at(
        self: &Arc<Self>,
        snapshot: LinkStateSnapshot,
        now_ns: u64,
    ) -> Result<LinkMetricsGuard, NetSimError> {
        let mut timeline = self
            .blackout_timeline
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let owner_id = timeline.attach(snapshot, now_ns)?;
        self.active_owner_id.store(owner_id, Ordering::Release);
        self.awaiting_first_frame
            .store(snapshot.awaiting_first_frame, Ordering::Release);
        drop(timeline);
        Ok(LinkMetricsGuard {
            metrics: Arc::clone(self),
            owner_id,
            attached: AtomicBool::new(true),
        })
    }

    /// Returns `true` if a live link controller is currently attached to this collector.
    #[must_use]
    pub fn is_attached(&self) -> bool {
        self.active_owner_id.load(Ordering::Acquire) != NO_OWNER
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

    fn detach_owner(&self, owner_id: u64, now_ns: u64) {
        let mut timeline = self
            .blackout_timeline
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if timeline.detach(owner_id, now_ns) {
            self.active_owner_id.store(NO_OWNER, Ordering::Release);
            self.awaiting_first_frame.store(false, Ordering::Release);
        }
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

    fn record_connection_for(&self, owner_id: u64) {
        if self.active_owner_id.load(Ordering::Acquire) != owner_id {
            return;
        }
        if self.has_initial_connection.swap(true, Ordering::AcqRel) {
            self.reconnects_seen.fetch_add(1, Ordering::Relaxed);
        }
        self.awaiting_first_frame.store(true, Ordering::Release);
    }

    fn record_delivered_for(
        &self,
        owner_id: u64,
        direction: Direction,
        bytes: u64,
        decision: ChunkDecision,
        now_ns: u64,
    ) {
        if self.active_owner_id.load(Ordering::Acquire) != owner_id {
            return;
        }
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

    /// Resets all counters, histograms, and the measurement window origin to `clock.now_ns()`.
    ///
    /// If a live owner is currently attached and in a manual or scheduled blackout, that open
    /// interval restarts at `clock.now_ns()` and stays in progress.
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
