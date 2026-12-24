//! Clock, random numbers and planned gaps of the simulated link.
//!
//! All timing math operates in monotonic nanoseconds relative to a session origin so
//! unit tests can inject a fake clock and verify every boundary deterministically.

use std::time::{Duration, Instant};

pub use crate::metrics::{
    DelayHistogram, DirectionMeasurement, LinkMeasurements, LinkMetrics, LinkMetricsGuard, LinkStateSnapshot,
};
use crate::profile::GapSchedule;

/// Payload bytes of one modeled TCP segment (a 1500-byte MTU minus IP and TCP headers).
pub(crate) const SEGMENT_BYTES: u64 = 1_448;

/// Monotonic clock abstraction for deterministic scheduling and proxy tests.
pub trait Clock: Send + Sync {
    /// Returns elapsed nanoseconds since the clock's origin.
    fn now_ns(&self) -> u64;

    /// Optional cap on one `Condvar::wait_timeout` slice in [`crate::LinkProxy`] while
    /// waiting for `now_ns()` to reach a scheduled departure time.
    ///
    /// Real monotonic clocks return `None` so the proxy sleeps for the full remaining
    /// duration without polling. Stepped test clocks return a short slice (for example 1 ms)
    /// so advancing the clock wakes waiting proxy writers promptly.
    fn max_wait_slice(&self) -> Option<Duration> {
        None
    }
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

/// Half-open periodic blackout/gap window `[start_ns, end_ns)` on the shared simulation clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GapWindow {
    /// Inclusive start timestamp of the gap window in monotonic nanoseconds.
    pub start_ns: u64,
    /// Exclusive end timestamp of the gap window in monotonic nanoseconds.
    pub end_ns: u64,
}

/// Returns the last planned gap that a packet meets on its way from `sent_ns` to `arrival_ns`.
///
/// Each cycle starts open for the interval of the schedule and then has no link for its duration.
pub(crate) fn gap_meeting(gap: GapSchedule, sent_ns: u64, arrival_ns: u64) -> Option<GapWindow> {
    if gap.duration_ms == 0 || gap.interval_ms == 0 {
        return None;
    }
    let interval_ns = gap.interval_ms.saturating_mul(1_000_000);
    let cycle_ns = interval_ns.saturating_add(gap.duration_ms.saturating_mul(1_000_000));
    let cycle = arrival_ns.checked_sub(interval_ns)? / cycle_ns;
    let window = GapWindow {
        start_ns: cycle.saturating_mul(cycle_ns).saturating_add(interval_ns),
        end_ns: cycle.saturating_add(1).saturating_mul(cycle_ns),
    };
    (window.end_ns > sent_ns).then_some(window)
}

/// How one segment crossed the link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkDecision {
    /// Time when the receiver has the segment and all data before it, on the shared simulation clock.
    pub depart_ns: u64,
    /// Time from the sender's application to the receiver's application in milliseconds.
    pub applied_delay_ms: u64,
    /// Whether the random loss of the profile took at least one transmission of the segment.
    pub stalled: bool,
    /// Whether this segment is the first of its direction that met this planned gap.
    pub entered_new_gap: bool,
    /// The planned gap that took a transmission of the segment.
    pub gap_window: Option<GapWindow>,
}

/// Converts a nanosecond delta to a `Duration`.
#[must_use]
pub const fn ns_to_duration(ns: u64) -> Duration {
    Duration::from_nanos(ns)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::profile::{Direction, ProfileName};

    struct FakeClock(AtomicU64);

    impl FakeClock {
        const fn new(start_ns: u64) -> Self {
            Self(AtomicU64::new(start_ns))
        }
    }

    impl Clock for FakeClock {
        fn now_ns(&self) -> u64 {
            self.0.load(Ordering::Relaxed)
        }
    }

    #[test]
    fn a_packet_meets_a_gap_when_a_part_of_its_way_is_in_the_gap() {
        let gap = GapSchedule::new(15_000, 1_000);
        let ms = |time: u64| time * 1_000_000;
        let window = |start, end| {
            Some(GapWindow {
                start_ns: ms(start),
                end_ns: ms(end),
            })
        };
        for (sent, arrival, expected) in [
            (0, 14_999, None),
            (14_900, 15_000, window(15_000, 16_000)),
            (15_500, 15_700, window(15_000, 16_000)),
            (15_999, 16_200, window(15_000, 16_000)),
            (14_000, 17_000, window(15_000, 16_000)),
            (16_000, 16_200, None),
            (31_200, 31_300, window(31_000, 32_000)),
        ] {
            assert_eq!(gap_meeting(gap, ms(sent), ms(arrival)), expected, "{sent} to {arrival}");
        }
        assert_eq!(gap_meeting(GapSchedule::new(0, 1_000), 0, ms(50)), None);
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

    /// Data that arrives 150 ms after `sent_ns`, or after the gap from 30 to 35 s.
    fn arrival(sent_ns: u64, stalled: bool) -> ChunkDecision {
        let gap = GapWindow {
            start_ns: 30_000_000_000,
            end_ns: 35_000_000_000,
        };
        let is_held = (gap.start_ns..gap.end_ns).contains(&sent_ns);
        let depart_ns = if is_held { gap.end_ns } else { sent_ns + 150_000_000 };
        ChunkDecision {
            depart_ns,
            applied_delay_ms: (depart_ns - sent_ns) / 1_000_000,
            stalled,
            entered_new_gap: sent_ns == gap.start_ns,
            gap_window: is_held.then_some(gap),
        }
    }

    #[test]
    fn link_metrics_tracks_deterministic_stream_reconnects_blackouts_and_reset() {
        let profile = ProfileName::Blackout.profile(); // 150 +- 20 ms, 2% loss, 5 s gap every 30 s
        let gap = profile.gap.expect("blackout gap");
        let metrics = Arc::new(LinkMetrics::with_clock(Arc::new(FakeClock::new(0))));
        let guard = metrics
            .attach_at(
                LinkStateSnapshot {
                    gap: Some(gap),
                    manual_blackout: false,
                    awaiting_first_frame: false,
                },
                0,
            )
            .expect("attach");

        // Initial connection (connection #1 -> reconnects_seen stays 0).
        guard.record_connection();

        let mut expected_up_stalls = 0u64;
        let mut expected_down_stalls = 0u64;
        for i in 0..20u64 {
            // Arrivals spaced by 2 s -> t = 0..38 s, crossing the 30..35 s gap window once.
            let t_ns = i * 2_000_000_000;
            let up = arrival(t_ns, i % 5 == 0);
            expected_up_stalls += u64::from(up.stalled);
            guard.record_delivered_at(Direction::Up, 512, up, up.depart_ns);

            let down = arrival(t_ns, i % 7 == 0);
            expected_down_stalls += u64::from(down.stalled);
            guard.record_delivered_at(Direction::Down, 1_024, down, down.depart_ns);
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
        // Clock-based blackout integration: [30s, 35s) elapsed once.
        assert_eq!(snap.blackout_count, 1);
        assert_eq!(snap.blackout_total_ms, gap.duration_ms);
        assert!(!snap.blackout_in_progress);
        assert_eq!(snap.reconnects_seen, 0);
        assert!(snap.first_frame_after_reconnect_ms.is_some());

        // Second connection increments reconnects_seen and records time to first forwarded frame.
        guard.record_connection();
        guard.record_forwarded_at(Direction::Down, 64, 41_250_000_000);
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
        assert!(!zeroed.blackout_in_progress);
        assert_eq!(zeroed.reconnects_seen, 0);
        assert_eq!(zeroed.first_frame_after_reconnect_ms, None);

        guard.record_connection();
        guard.record_forwarded_at(Direction::Up, 128, 50_420_000_000);
        let after_reset_reconn = metrics.snapshot_at(51_000_000_000);
        assert_eq!(after_reset_reconn.elapsed_ms, 1_000);
        assert_eq!(after_reset_reconn.reconnects_seen, 1);
        assert_eq!(after_reset_reconn.first_frame_after_reconnect_ms, Some(420));
    }
}
