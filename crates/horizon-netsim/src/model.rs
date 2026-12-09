//! Deterministic link impairment model (PRNG, clock, rate limiter, gaps, stalls).
//!
//! All timing math operates in monotonic nanoseconds relative to a session origin so
//! unit tests can inject a fake clock and verify every boundary deterministically.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::profile::{Direction, GapSchedule, NetworkProfile};

/// Default burst size in bytes for the token-bucket rate limiter (16 KiB).
pub const DEFAULT_BURST_BYTES: u64 = 16_384;
/// Payload bytes of one modeled TCP segment (a 1500-byte MTU minus IP and TCP headers).
pub const SEGMENT_BYTES: u64 = 1_448;
const MAX_SEGMENTS_PER_CHUNK: u64 = 64;

/// Monotonic clock abstraction for deterministic scheduling tests.
pub trait Clock: Send + Sync {
    /// Returns elapsed nanoseconds since the clock's origin.
    fn now_ns(&self) -> u64;
}

/// Real monotonic clock backed by `std::time::Instant`.
#[derive(Debug)]
pub struct SystemClock {
    origin: Instant,
}

impl SystemClock {
    /// Creates a new system clock anchored at `Instant::now()`.
    #[must_use]
    pub fn new() -> Self {
        Self { origin: Instant::now() }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now_ns(&self) -> u64 {
        u64::try_from(self.origin.elapsed().as_nanos()).unwrap_or(u64::MAX)
    }
}

/// Small, fast, deterministic 64-bit PRNG (`SplitMix64`).
#[derive(Debug, Clone, Copy)]
pub struct SeededRng {
    state: u64,
}

impl SeededRng {
    /// Creates a PRNG seeded with `seed` (mixed once so seed `0` is well-distributed).
    #[must_use]
    pub const fn new(seed: u64) -> Self {
        Self {
            state: seed.wrapping_add(0x9e37_79b9_7f4a_7c15),
        }
    }

    /// Generates the next pseudorandom `u64`.
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// Returns a uniform value in `0..bound` (or `0` when `bound == 0`).
    pub fn next_bounded(&mut self, bound: u64) -> u64 {
        if bound == 0 {
            return 0;
        }
        self.next_u64() % bound
    }
}

/// Exact nanosecond-credit token bucket for a single direction.
///
/// Credits are stored in nanoseconds of transmission time at `rate_kbit`,
/// up to `burst_ns`. This avoids integer-division truncation drift for small chunks.
#[derive(Debug, Clone)]
pub struct TokenBucket {
    rate_bps: u64,
    burst_ns: u64,
    credit_ns: u64,
    last_ns: u64,
}

impl TokenBucket {
    /// Creates a token bucket for `rate_kbit` kbit/s with `burst_bytes` initial burst.
    #[must_use]
    pub fn new(rate_kbit: u64, burst_bytes: u64) -> Self {
        let rate_bps = rate_kbit.saturating_mul(1_000).max(1);
        let burst_ns = bytes_to_ns(burst_bytes, rate_bps);
        Self {
            rate_bps,
            burst_ns,
            credit_ns: burst_ns,
            last_ns: 0,
        }
    }

    /// Computes the earliest departure timestamp (in nanoseconds) for `bytes` arriving
    /// at `ready_ns`, updating the bucket credit state.
    pub fn schedule(&mut self, ready_ns: u64, bytes: u64) -> u64 {
        let now = ready_ns.max(self.last_ns);
        let elapsed = now.saturating_sub(self.last_ns);
        self.credit_ns = self.credit_ns.saturating_add(elapsed).min(self.burst_ns);
        self.last_ns = now;

        let need_ns = bytes_to_ns(bytes, self.rate_bps);
        if self.credit_ns >= need_ns {
            self.credit_ns -= need_ns;
            now
        } else {
            let wait_ns = need_ns - self.credit_ns;
            self.credit_ns = 0;
            let depart = now.saturating_add(wait_ns);
            self.last_ns = depart;
            depart
        }
    }
}

fn bytes_to_ns(bytes: u64, rate_bps: u64) -> u64 {
    let bits = u128::from(bytes).saturating_mul(8);
    let nanos = bits.saturating_mul(1_000_000_000) / u128::from(rate_bps.max(1));
    u64::try_from(nanos).unwrap_or(u64::MAX)
}

/// Outcome of evaluating a periodic gap schedule at a candidate departure timestamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScheduleOutcome {
    /// Effective departure timestamp in nanoseconds (pushed past the gap if inside one).
    pub depart_ns: u64,
    /// Zero-based gap cycle index if this timestamp was held by a gap.
    pub held_by_gap_cycle: Option<u64>,
}

/// Evaluates whether `candidate_ns` falls inside a periodic gap window.
///
/// Each cycle starts open for `interval_ms`, then closes for `duration_ms`.
/// Timestamps falling in `[k*cycle + interval, (k+1)*cycle)` are deferred to
/// `(k+1)*cycle` so no bytes pass during the gap while TCP connections stay open.
#[must_use]
pub fn apply_gap_schedule(gap: GapSchedule, candidate_ns: u64) -> ScheduleOutcome {
    if gap.duration_ms == 0 || gap.interval_ms == 0 {
        return ScheduleOutcome {
            depart_ns: candidate_ns,
            held_by_gap_cycle: None,
        };
    }
    let interval_ns = gap.interval_ms.saturating_mul(1_000_000);
    let duration_ns = gap.duration_ms.saturating_mul(1_000_000);
    let cycle_ns = interval_ns.saturating_add(duration_ns);
    if cycle_ns == 0 {
        return ScheduleOutcome {
            depart_ns: candidate_ns,
            held_by_gap_cycle: None,
        };
    }
    let cycle_idx = candidate_ns / cycle_ns;
    let offset = candidate_ns % cycle_ns;
    if offset >= interval_ns {
        let gap_end = cycle_idx.saturating_add(1).saturating_mul(cycle_ns);
        ScheduleOutcome {
            depart_ns: gap_end,
            held_by_gap_cycle: Some(cycle_idx),
        }
    } else {
        ScheduleOutcome {
            depart_ns: candidate_ns,
            held_by_gap_cycle: None,
        }
    }
}

/// Scheduling decision for one chunk passing through a [`DirectionShaper`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkDecision {
    /// Monotonic departure timestamp in nanoseconds from the shaper's origin.
    pub depart_ns: u64,
    /// Total applied delay in milliseconds (`(depart_ns - arrival_ns) / 1_000_000`).
    pub applied_delay_ms: u64,
    /// Whether this chunk incurred a simulated RTO retransmission stall.
    pub stalled: bool,
    /// Whether this chunk was the first chunk delayed by a new periodic gap window.
    pub entered_new_gap: bool,
    /// Zero-based periodic gap cycle index when `entered_new_gap` is true.
    pub gap_cycle: Option<u64>,
}

/// Per-direction deterministic shaper implementing delay, jitter without reordering,
/// RTO-like loss stalls, token-bucket rate limiting, and periodic gaps.
#[derive(Debug)]
pub struct DirectionShaper {
    profile: NetworkProfile,
    gap: Option<GapSchedule>,
    rng: SeededRng,
    bucket: Option<TokenBucket>,
    prev_depart_ns: u64,
    last_gap_cycle: Option<u64>,
}

impl DirectionShaper {
    /// Creates a new per-direction shaper for `profile`, `direction`, and `seed`.
    #[must_use]
    pub fn new(profile: NetworkProfile, direction: Direction, seed: u64, gap: Option<GapSchedule>) -> Self {
        let dir_salt: u64 = match direction {
            Direction::Up => 0x517c_c1b7_2722_0a95,
            Direction::Down => 0x2545_f491_4f6c_dd1d,
        };
        let bucket = profile
            .rate_kbit(direction)
            .map(|kbit| TokenBucket::new(kbit, DEFAULT_BURST_BYTES));
        Self {
            profile,
            gap,
            rng: SeededRng::new(seed ^ dir_salt),
            bucket,
            prev_depart_ns: 0,
            last_gap_cycle: None,
        }
    }

    /// Returns the active periodic gap schedule.
    #[must_use]
    pub const fn active_gap(&self) -> Option<GapSchedule> {
        self.gap
    }

    /// Computes the departure time for a chunk of `bytes` arriving at `arrival_ns`.
    ///
    /// Order preservation: `depart_ns` is always `>= prev_depart_ns` so jitter never
    /// reorders bytes inside a single TCP stream.
    pub fn schedule_chunk(&mut self, arrival_ns: u64, bytes: u64, stalls_enabled: bool) -> ChunkDecision {
        // 1. One-way propagation delay + symmetric jitter in [-jitter, +jitter].
        let base_ms = self.profile.delay_ms;
        let jit_ms = self.profile.jitter_ms;
        let mut delay_ms = if jit_ms == 0 {
            base_ms
        } else {
            let spread = self.rng.next_bounded(jit_ms.saturating_mul(2).saturating_add(1));
            base_ms.saturating_add(spread).saturating_sub(jit_ms)
        };

        // 2. RTO-like stall model for simulated packet loss: the chunk stalls when any
        //    of the TCP segments it spans is lost, so large chunks stall more often.
        let stalled = stalls_enabled && self.profile.loss_permille > 0 && self.any_segment_lost(bytes);
        if stalled {
            delay_ms = delay_ms.saturating_add(self.profile.rto_stall_ms());
        }

        // 3. Enforce FIFO ordering across chunks in one TCP stream.
        let mut depart_ns = arrival_ns
            .saturating_add(delay_ms.saturating_mul(1_000_000))
            .max(self.prev_depart_ns);

        // 4. Periodic full-link gap (bytes wait until the gap ends; TCP stays open).
        //    The gap comes before the rate limit, so bytes held during a gap leave at the
        //    link rate afterwards instead of in one burst.
        let mut gap_cycle = self.hold_for_gap(&mut depart_ns);

        // 5. Token-bucket rate limit (per direction). A departure that the rate limit
        //    pushes into the next gap waits for that gap as well.
        if let Some(bucket) = &mut self.bucket {
            depart_ns = bucket.schedule(depart_ns, bytes);
            if let Some(next_cycle) = self.hold_for_gap(&mut depart_ns) {
                gap_cycle = Some(next_cycle);
            }
        }

        self.prev_depart_ns = depart_ns;
        let applied_delay_ms = depart_ns.saturating_sub(arrival_ns) / 1_000_000;
        ChunkDecision {
            depart_ns,
            applied_delay_ms,
            stalled,
            entered_new_gap: gap_cycle.is_some(),
            gap_cycle,
        }
    }
}

impl DirectionShaper {
    fn hold_for_gap(&mut self, depart_ns: &mut u64) -> Option<u64> {
        let gap = self.gap?;
        let outcome = apply_gap_schedule(gap, *depart_ns);
        *depart_ns = outcome.depart_ns;
        match outcome.held_by_gap_cycle {
            Some(cycle) if self.last_gap_cycle != Some(cycle) => {
                self.last_gap_cycle = Some(cycle);
                Some(cycle)
            }
            _ => None,
        }
    }

    fn any_segment_lost(&mut self, bytes: u64) -> bool {
        let segments = bytes.div_ceil(SEGMENT_BYTES).clamp(1, MAX_SEGMENTS_PER_CHUNK);
        let threshold = u64::from(self.profile.loss_permille);
        let mut any_lost = false;
        for _ in 0..segments {
            any_lost |= self.rng.next_bounded(1_000) < threshold;
        }
        any_lost
    }
}

/// Converts a nanosecond delta to a `Duration`.
#[must_use]
pub const fn ns_to_duration(ns: u64) -> Duration {
    Duration::from_nanos(ns)
}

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

/// Snapshot of per-direction measurements from [`LinkMetrics`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DirectionMeasurement {
    /// Bytes forwarded in this direction.
    pub bytes_forwarded: u64,
    /// Chunks/frames forwarded in this direction.
    pub frames_forwarded: u64,
    /// Chunks/frames that experienced simulated packet loss (modeled as RTO stalls on TCP).
    pub frames_dropped_by_loss: u64,
    /// Chunks/frames that incurred non-zero applied delay.
    pub frames_delayed: u64,
    /// Median applied delay in milliseconds.
    pub delay_p50_ms: u64,
    /// 95th-percentile applied delay in milliseconds.
    pub delay_p95_ms: u64,
    /// Maximum applied delay in milliseconds.
    pub delay_max_ms: u64,
}

/// Snapshot of cumulative measurements across a simulated link session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LinkMeasurements {
    /// Elapsed milliseconds since simulation start (or last reset).
    pub elapsed_ms: u64,
    /// Client -> target (away -> home) counters and applied delay percentiles.
    pub up: DirectionMeasurement,
    /// Target -> client (home -> away) counters and applied delay percentiles.
    pub down: DirectionMeasurement,
    /// Number of blackout/gap windows entered.
    pub blackout_count: u64,
    /// Total blackout/gap duration in milliseconds.
    pub blackout_total_ms: u64,
    /// Number of proxy reconnects seen after the initial proxied connection.
    pub reconnects_seen: u64,
    /// Milliseconds from start (or last reset) to the first forwarded frame after a reconnect.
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

/// Shared lock-free measurement collector attached to one or more [`crate::LinkProxy`] sessions.
///
/// Keeps bounded memory (~2.7 KiB total), uses only atomic operations on proxy threads,
/// and survives reconnects and schedule step transitions when shared via `Arc<LinkMetrics>`.
#[derive(Debug)]
pub struct LinkMetrics {
    clock: SystemClock,
    epoch_offset_ns: AtomicU64,
    up: DirectionMetrics,
    down: DirectionMetrics,
    has_initial_connection: AtomicBool,
    reconnects_seen: AtomicU64,
    blackout_count: AtomicU64,
    blackout_total_ms: AtomicU64,
    last_gap_cycle: AtomicU64,
    awaiting_first_frame: AtomicBool,
    first_frame_after_reconnect_ms: AtomicU64,
}

impl Default for LinkMetrics {
    fn default() -> Self {
        Self::new()
    }
}

impl LinkMetrics {
    /// Creates a new zeroed collector anchored at the current monotonic instant.
    #[must_use]
    pub fn new() -> Self {
        Self {
            clock: SystemClock::new(),
            epoch_offset_ns: AtomicU64::new(0),
            up: DirectionMetrics::default(),
            down: DirectionMetrics::default(),
            has_initial_connection: AtomicBool::new(false),
            reconnects_seen: AtomicU64::new(0),
            blackout_count: AtomicU64::new(0),
            blackout_total_ms: AtomicU64::new(0),
            last_gap_cycle: AtomicU64::new(NO_SAMPLE),
            awaiting_first_frame: AtomicBool::new(false),
            first_frame_after_reconnect_ms: AtomicU64::new(NO_SAMPLE),
        }
    }

    fn dir(&self, direction: Direction) -> &DirectionMetrics {
        match direction {
            Direction::Up => &self.up,
            Direction::Down => &self.down,
        }
    }

    fn elapsed_ms_at(&self, now_ns: u64) -> u64 {
        let offset = self.epoch_offset_ns.load(Ordering::Relaxed);
        now_ns.saturating_sub(offset) / 1_000_000
    }

    /// Records a newly accepted proxied TCP connection.
    pub fn record_connection(&self) {
        if self.has_initial_connection.swap(true, Ordering::AcqRel) {
            self.reconnects_seen.fetch_add(1, Ordering::Relaxed);
        }
        self.last_gap_cycle.store(NO_SAMPLE, Ordering::Relaxed);
        self.awaiting_first_frame.store(true, Ordering::Release);
    }

    /// Records a chunk scheduling decision (loss stall, applied delay, periodic gap entry).
    pub fn record_scheduled(&self, direction: Direction, decision: ChunkDecision, gap_duration_ms: u64) {
        let dir = self.dir(direction);
        if decision.stalled {
            dir.frames_dropped_by_loss.fetch_add(1, Ordering::Relaxed);
        }
        if decision.applied_delay_ms > 0 {
            dir.frames_delayed.fetch_add(1, Ordering::Relaxed);
        }
        dir.delay.record(decision.applied_delay_ms);
        if let Some(cycle) = decision.gap_cycle
            && self.last_gap_cycle.swap(cycle, Ordering::AcqRel) != cycle
        {
            self.blackout_count.fetch_add(1, Ordering::Relaxed);
            self.blackout_total_ms.fetch_add(gap_duration_ms, Ordering::Relaxed);
        }
    }

    /// Records a forwarded chunk and timestamps the first forwarded frame after a reconnect.
    pub fn record_forwarded(&self, direction: Direction, bytes: u64) {
        self.record_forwarded_at(direction, bytes, self.clock.now_ns());
    }

    /// Deterministic variant of [`Self::record_forwarded`] using an explicit monotonic timestamp.
    pub fn record_forwarded_at(&self, direction: Direction, bytes: u64, now_ns: u64) {
        let dir = self.dir(direction);
        dir.bytes_forwarded.fetch_add(bytes, Ordering::Relaxed);
        dir.frames_forwarded.fetch_add(1, Ordering::Relaxed);
        if self.awaiting_first_frame.swap(false, Ordering::AcqRel) {
            let elapsed = self.elapsed_ms_at(now_ns);
            self.first_frame_after_reconnect_ms.store(elapsed, Ordering::Relaxed);
        }
    }

    /// Records a manual full blackout event of `duration_ms`.
    pub fn record_manual_blackout(&self, duration_ms: u64) {
        self.blackout_count.fetch_add(1, Ordering::Relaxed);
        self.blackout_total_ms.fetch_add(duration_ms, Ordering::Relaxed);
    }

    /// Resets all counters, histograms, and the measurement window origin to zero.
    pub fn reset(&self) {
        self.reset_at(self.clock.now_ns());
    }

    /// Deterministic variant of [`Self::reset`] anchored at `now_ns`.
    pub fn reset_at(&self, now_ns: u64) {
        self.epoch_offset_ns.store(now_ns, Ordering::Relaxed);
        self.up.reset();
        self.down.reset();
        self.reconnects_seen.store(0, Ordering::Relaxed);
        self.blackout_count.store(0, Ordering::Relaxed);
        self.blackout_total_ms.store(0, Ordering::Relaxed);
        self.last_gap_cycle.store(NO_SAMPLE, Ordering::Relaxed);
        self.awaiting_first_frame.store(false, Ordering::Release);
        self.first_frame_after_reconnect_ms.store(NO_SAMPLE, Ordering::Relaxed);
    }

    /// Takes a consistent snapshot of all counters and applied delay percentiles.
    #[must_use]
    pub fn snapshot(&self) -> LinkMeasurements {
        self.snapshot_at(self.clock.now_ns())
    }

    /// Deterministic variant of [`Self::snapshot`] evaluated at `now_ns`.
    #[must_use]
    pub fn snapshot_at(&self, now_ns: u64) -> LinkMeasurements {
        let first_raw = self.first_frame_after_reconnect_ms.load(Ordering::Relaxed);
        LinkMeasurements {
            elapsed_ms: self.elapsed_ms_at(now_ns),
            up: self.up.snapshot(),
            down: self.down.snapshot(),
            blackout_count: self.blackout_count.load(Ordering::Relaxed),
            blackout_total_ms: self.blackout_total_ms.load(Ordering::Relaxed),
            reconnects_seen: self.reconnects_seen.load(Ordering::Relaxed),
            first_frame_after_reconnect_ms: (first_raw != NO_SAMPLE).then_some(first_raw),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::profile::ProfileName;

    struct FakeClock(AtomicU64);

    impl FakeClock {
        const fn new(start_ns: u64) -> Self {
            Self(AtomicU64::new(start_ns))
        }

        fn advance_ms(&self, ms: u64) {
            self.0.fetch_add(ms * 1_000_000, Ordering::Relaxed);
        }
    }

    impl Clock for FakeClock {
        fn now_ns(&self) -> u64 {
            self.0.load(Ordering::Relaxed)
        }
    }

    #[test]
    fn clean_profile_adds_zero_delay_and_no_stalls() {
        let clock = FakeClock::new(10_000_000);
        let mut shaper = DirectionShaper::new(ProfileName::Clean.profile(), Direction::Up, 42, None);
        for _ in 0..20 {
            let d = shaper.schedule_chunk(clock.now_ns(), 1024, true);
            assert_eq!(d.depart_ns, clock.now_ns());
            assert!(!d.stalled);
            assert!(!d.entered_new_gap);
            clock.advance_ms(5);
        }
    }

    #[test]
    fn jitter_never_reorders_chunks_and_seed_is_repeatable() {
        let profile = ProfileName::LongHaul.profile();
        let mut s1 = DirectionShaper::new(profile, Direction::Down, 7, None);
        let mut s2 = DirectionShaper::new(profile, Direction::Down, 7, None);
        let mut prev = 0u64;
        for i in 0..200u64 {
            let arrival = i * 2_000_000;
            let d1 = s1.schedule_chunk(arrival, 512, true);
            let d2 = s2.schedule_chunk(arrival, 512, true);
            assert_eq!(d1, d2, "same seed must produce identical schedule");
            assert!(d1.depart_ns >= prev, "chunks must stay in FIFO order");
            prev = d1.depart_ns;
        }
    }

    #[test]
    fn stall_model_triggers_near_configured_loss_rate_and_respects_toggle() {
        let profile = ProfileName::LossyMobile.profile(); // 4% loss, 400 ms RTO
        let mut shaper = DirectionShaper::new(profile, Direction::Up, 12345, None);
        let mut stalls = 0u64;
        let total = 2_000u64;
        for i in 0..total {
            // Space arrivals 1 s apart so FIFO never masks individual stall durations.
            let arrival = i * 1_000_000_000;
            let d = shaper.schedule_chunk(arrival, 64, true);
            if d.stalled {
                stalls += 1;
                let added_ms = (d.depart_ns - arrival) / 1_000_000;
                assert!(
                    added_ms >= profile.delay_ms - profile.jitter_ms + profile.rto_stall_ms(),
                    "stalled chunk delay {added_ms}ms too small"
                );
            }
        }
        // Expected ~80 stalls (4% of 2000). Allow wide deterministic band [50, 115].
        assert!((50..=115).contains(&stalls), "unexpected stall count {stalls}");

        // With stalls disabled, zero stalls occur.
        for i in total..(total + 200) {
            let d = shaper.schedule_chunk(i * 1_000_000_000, 64, false);
            assert!(!d.stalled);
        }
    }

    #[test]
    fn large_chunks_stall_per_segment_not_per_chunk() {
        let profile = ProfileName::LossyMobile.profile(); // 4% per segment
        let mut shaper = DirectionShaper::new(profile, Direction::Down, 7, None);
        let total = 2_000u64;
        let stalls = (0..total)
            .filter(|i| shaper.schedule_chunk(i * 1_000_000_000, 16_384, true).stalled)
            .count();
        // 16 KiB spans 12 segments: 1 - 0.96^12 is about 39%, so about 780 of 2000.
        assert!((650..=900).contains(&stalls), "unexpected stall count {stalls}");
    }

    #[test]
    fn gap_schedule_holds_traffic_only_during_gap_windows() {
        let gap = GapSchedule::new(15_000, 1_000); // 15s open, 1s gap, 16s cycle
        let ms = |m: u64| m * 1_000_000;

        assert_eq!(
            apply_gap_schedule(gap, ms(0)),
            ScheduleOutcome {
                depart_ns: ms(0),
                held_by_gap_cycle: None
            }
        );
        assert_eq!(
            apply_gap_schedule(gap, ms(14_999)),
            ScheduleOutcome {
                depart_ns: ms(14_999),
                held_by_gap_cycle: None
            }
        );
        assert_eq!(
            apply_gap_schedule(gap, ms(15_000)),
            ScheduleOutcome {
                depart_ns: ms(16_000),
                held_by_gap_cycle: Some(0)
            }
        );
        assert_eq!(
            apply_gap_schedule(gap, ms(15_500)),
            ScheduleOutcome {
                depart_ns: ms(16_000),
                held_by_gap_cycle: Some(0)
            }
        );
        assert_eq!(
            apply_gap_schedule(gap, ms(16_000)),
            ScheduleOutcome {
                depart_ns: ms(16_000),
                held_by_gap_cycle: None
            }
        );
        assert_eq!(
            apply_gap_schedule(gap, ms(31_200)),
            ScheduleOutcome {
                depart_ns: ms(32_000),
                held_by_gap_cycle: Some(1)
            }
        );
    }

    #[test]
    fn token_bucket_allows_initial_burst_then_enforces_exact_rate() {
        // 1000 kbit/s = 125,000 bytes/s. Burst = 16,384 bytes.
        let mut bucket = TokenBucket::new(1_000, DEFAULT_BURST_BYTES);
        // First 16 KiB depart immediately at t = 0.
        assert_eq!(bucket.schedule(0, 8_192), 0);
        assert_eq!(bucket.schedule(0, 8_192), 0);
        // Next 125,000 bytes take exactly 1.000 s.
        let depart = bucket.schedule(0, 125_000);
        assert_eq!(depart, 1_000_000_000);
        // After 1 second of idle (t = 2.0 s), full 16 KiB burst is refilled.
        assert_eq!(bucket.schedule(2_000_000_000, 16_384), 2_000_000_000);
    }

    #[test]
    fn rate_limit_paces_bytes_held_by_a_gap() {
        // 1000 kbit/s up, 3 s gap each 60 s: arrivals during the gap must still leave
        // at the link rate after the gap, not in one burst.
        let profile = ProfileName::LossyMobile.profile();
        let gap = GapSchedule::new(1_000, 3_000);
        let mut shaper = DirectionShaper::new(profile, Direction::Up, 3, Some(gap));
        let chunk = 16_384u64;
        let chunks = 40u64;
        let mut last = 0;
        for i in 0..chunks {
            // All chunks arrive at 1.2 s, inside the gap window [1 s, 4 s).
            last = shaper.schedule_chunk(1_200_000_000 + i, chunk, false).depart_ns;
        }
        let gap_end_ns = 4_000_000_000u64;
        let sent_bits = (chunks * chunk - DEFAULT_BURST_BYTES) * 8;
        let min_span_ns = sent_bits * 1_000_000_000 / 1_000_000;
        assert!(last >= gap_end_ns + min_span_ns, "burst after gap: last={last}");
    }

    #[test]
    fn shaper_counts_each_entered_gap_window_once() {
        let mut shaper = DirectionShaper::new(
            ProfileName::Satellite.profile(),
            Direction::Up,
            1,
            Some(GapSchedule::new(1_000, 500)),
        );
        // Arrive at 1050 ms (inside first gap [1000, 1500)).
        let d1 = shaper.schedule_chunk(1_050_000_000, 100, false);
        assert!(d1.entered_new_gap);
        assert_eq!(d1.depart_ns, 1_500_000_000);
        // Second chunk in same gap does not double-count gap entry.
        let d2 = shaper.schedule_chunk(1_100_000_000, 100, false);
        assert!(!d2.entered_new_gap);
        assert_eq!(d2.depart_ns, 1_500_000_000);
    }

    #[test]
    fn delay_histogram_computes_p50_p95_max_and_resets() {
        let hist = DelayHistogram::new();
        assert_eq!(hist.percentiles(), (0, 0, 0));

        // 100 deterministic samples: 50 at 20 ms, 45 at 200 ms, 5 at 600 ms.
        for _ in 0..50 {
            hist.record(20);
        }
        for _ in 0..45 {
            hist.record(200);
        }
        for _ in 0..5 {
            hist.record(600);
        }
        assert_eq!(hist.percentiles(), (20, 200, 600));

        hist.reset();
        assert_eq!(hist.percentiles(), (0, 0, 0));
    }

    #[test]
    fn link_metrics_tracks_deterministic_stream_reconnects_blackouts_and_reset() {
        let metrics = LinkMetrics::new();
        let profile = ProfileName::Blackout.profile(); // 150 +- 20 ms, 2% loss, 5 s gap every 30 s
        let gap = profile.gap.expect("blackout gap");
        let mut up = DirectionShaper::new(profile, Direction::Up, 9, Some(gap));
        let mut down = DirectionShaper::new(profile, Direction::Down, 9, Some(gap));

        // Initial connection (connection #1 -> reconnects_seen stays 0).
        metrics.record_connection();

        let mut expected_up_stalls = 0u64;
        let mut expected_down_stalls = 0u64;
        for i in 0..20u64 {
            // Arrivals spaced by 2 s -> t = 0..38 s, crossing the 30..35 s gap window once.
            let t_ns = i * 2_000_000_000;
            let du = up.schedule_chunk(t_ns, 512, true);
            if du.stalled {
                expected_up_stalls += 1;
            }
            metrics.record_scheduled(Direction::Up, du, gap.duration_ms);
            metrics.record_forwarded_at(Direction::Up, 512, du.depart_ns);

            let dd = down.schedule_chunk(t_ns, 1_024, true);
            if dd.stalled {
                expected_down_stalls += 1;
            }
            metrics.record_scheduled(Direction::Down, dd, gap.duration_ms);
            metrics.record_forwarded_at(Direction::Down, 1_024, dd.depart_ns);
        }

        let snap = metrics.snapshot_at(40_000_000_000);
        assert_eq!(snap.elapsed_ms, 40_000);
        assert_eq!(snap.up.bytes_forwarded, 20 * 512);
        assert_eq!(snap.up.frames_forwarded, 20);
        assert_eq!(snap.up.frames_dropped_by_loss, expected_up_stalls);
        assert_eq!(snap.up.frames_delayed, 20);
        assert!(snap.up.delay_p50_ms >= 130 && snap.up.delay_p50_ms <= 200);
        assert!(
            snap.up.delay_max_ms >= 1_000,
            "gap must raise max delay: {}",
            snap.up.delay_max_ms
        );
        assert_eq!(snap.down.bytes_forwarded, 20 * 1_024);
        assert_eq!(snap.down.frames_forwarded, 20);
        assert_eq!(snap.down.frames_dropped_by_loss, expected_down_stalls);
        assert_eq!(snap.down.frames_delayed, 20);
        // Both directions entered gap cycle 0; blackout must be counted once.
        assert_eq!(snap.blackout_count, 1);
        assert_eq!(snap.blackout_total_ms, gap.duration_ms);
        assert_eq!(snap.reconnects_seen, 0);
        assert!(snap.first_frame_after_reconnect_ms.is_some());

        // Second connection increments reconnects_seen and records time to first forwarded frame.
        metrics.record_connection();
        metrics.record_forwarded_at(Direction::Down, 64, 41_250_000_000);
        let after_reconn = metrics.snapshot_at(42_000_000_000);
        assert_eq!(after_reconn.reconnects_seen, 1);
        assert_eq!(after_reconn.first_frame_after_reconnect_ms, Some(41_250));

        // Reset zeroes counters and moves epoch origin, while subsequent reconnect still counts.
        metrics.reset_at(50_000_000_000);
        let zeroed = metrics.snapshot_at(50_000_000_000);
        assert_eq!(zeroed.elapsed_ms, 0);
        assert_eq!(zeroed.up, DirectionMeasurement::default());
        assert_eq!(zeroed.down, DirectionMeasurement::default());
        assert_eq!(zeroed.blackout_count, 0);
        assert_eq!(zeroed.blackout_total_ms, 0);
        assert_eq!(zeroed.reconnects_seen, 0);
        assert_eq!(zeroed.first_frame_after_reconnect_ms, None);

        metrics.record_connection();
        metrics.record_forwarded_at(Direction::Up, 128, 50_420_000_000);
        let after_reset_reconn = metrics.snapshot_at(51_000_000_000);
        assert_eq!(after_reset_reconn.elapsed_ms, 1_000);
        assert_eq!(after_reset_reconn.reconnects_seen, 1);
        assert_eq!(after_reset_reconn.first_frame_after_reconnect_ms, Some(420));
    }
}
