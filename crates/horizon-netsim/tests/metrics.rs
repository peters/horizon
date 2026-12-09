//! Per-counter invariant tests and an end-to-end deterministic real-proxy test for `LinkMetrics`.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use horizon_netsim::{
    Clock, DelayHistogram, Direction, DirectionMeasurement, DirectionShaper, GapSchedule, GapWindow, LinkMeasurements,
    LinkMetrics, LinkProxy, NetworkProfile, ProfileName, ProxyConfig,
};

struct SteppedClock(AtomicU64);

impl SteppedClock {
    const fn new(start_ms: u64) -> Self {
        Self(AtomicU64::new(start_ms * 1_000_000))
    }

    fn set_ms(&self, ms: u64) {
        self.0.store(ms * 1_000_000, Ordering::Release);
    }
}

impl Clock for SteppedClock {
    fn now_ns(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }

    fn max_wait_slice(&self) -> Option<Duration> {
        Some(Duration::from_millis(1))
    }
}

const fn ms(m: u64) -> u64 {
    m * 1_000_000
}

fn fixed_profile(delay_ms: u64, loss_permille: u16, gap: Option<GapSchedule>) -> NetworkProfile {
    NetworkProfile {
        name: ProfileName::Clean,
        delay_ms,
        jitter_ms: 0,
        loss_permille,
        rate_down_kbit: None,
        rate_up_kbit: None,
        gap,
    }
}

fn wait_until<F>(desc: &str, mut cond: F)
where
    F: FnMut() -> bool,
{
    let deadline = Instant::now() + Duration::from_secs(5);
    while !cond() {
        assert!(Instant::now() < deadline, "timed out waiting for {desc}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn elapsed_ms_stays_consistent_across_blackout_scenarios() {
    let clock = Arc::new(SteppedClock::new(0));
    let metrics = LinkMetrics::with_clock(Arc::clone(&clock) as Arc<dyn Clock>);
    let gap = GapSchedule::new(30_000, 5_000);
    let profile = fixed_profile(100, 0, Some(gap));
    let mut up1 = DirectionShaper::new(profile, Direction::Up, 1, Some(gap));
    let mut down1 = DirectionShaper::new(profile, Direction::Down, 1, Some(gap));

    // Both directions enter blackout [30s, 35s).
    metrics.record_connection();
    clock.set_ms(31_000);
    metrics.record_scheduled(Direction::Up, up1.schedule_chunk(ms(31_000), 64, true));
    metrics.record_scheduled(Direction::Down, down1.schedule_chunk(ms(31_000), 64, true));
    assert_eq!(metrics.snapshot().elapsed_ms, 31_000);

    // Reconnect and second connection during blackout do not alter elapsed_ms.
    clock.set_ms(32_000);
    metrics.record_connection();
    metrics.record_connection();
    assert_eq!(metrics.snapshot().elapsed_ms, 32_000);

    // Step change during blackout keeps the same clock origin.
    clock.set_ms(33_000);
    let step2_gap = GapSchedule::new(10_000, 5_000);
    let mut up_step2 = DirectionShaper::new(fixed_profile(50, 0, Some(step2_gap)), Direction::Up, 2, Some(step2_gap));
    metrics.record_scheduled(Direction::Up, up_step2.schedule_chunk(ms(33_000), 64, true));
    assert_eq!(metrics.snapshot().elapsed_ms, 33_000);

    // Reset during blackout re-anchors elapsed_ms to 0 at the reset timestamp.
    clock.set_ms(34_000);
    metrics.reset();
    assert_eq!(metrics.snapshot().elapsed_ms, 0);
    clock.set_ms(35_250);
    assert_eq!(metrics.snapshot().elapsed_ms, 1_250);
}

#[test]
fn bytes_forwarded_stays_consistent_across_blackout_scenarios() {
    let clock = Arc::new(SteppedClock::new(0));
    let metrics = LinkMetrics::with_clock(Arc::clone(&clock) as Arc<dyn Clock>);

    // Both directions forward bytes before and after a blackout.
    metrics.record_connection();
    metrics.record_forwarded_at(Direction::Up, 100, ms(1_000));
    metrics.record_forwarded_at(Direction::Down, 250, ms(1_100));

    // Reconnect and second connection during blackout [30s, 35s) accumulate without resetting.
    metrics.record_blackout_window(GapWindow {
        start_ns: ms(30_000),
        end_ns: ms(35_000),
    });
    metrics.record_connection();
    metrics.record_connection();
    metrics.record_forwarded_at(Direction::Up, 200, ms(35_000));
    metrics.record_forwarded_at(Direction::Down, 300, ms(35_050));

    // Step change during blackout preserves totals.
    metrics.record_blackout_window(GapWindow {
        start_ns: ms(32_000),
        end_ns: ms(38_000),
    });
    metrics.record_forwarded_at(Direction::Up, 50, ms(38_000));
    let snap = metrics.snapshot_at(ms(38_100));
    assert_eq!(snap.up.bytes_forwarded, 350);
    assert_eq!(snap.down.bytes_forwarded, 550);

    // Reset during a blackout zeroes both directions and counts only subsequent bytes.
    metrics.reset_at(ms(39_000));
    let zeroed = metrics.snapshot_at(ms(39_000));
    assert_eq!(zeroed.up.bytes_forwarded, 0);
    assert_eq!(zeroed.down.bytes_forwarded, 0);
    metrics.record_forwarded_at(Direction::Up, 77, ms(40_000));
    assert_eq!(metrics.snapshot_at(ms(40_000)).up.bytes_forwarded, 77);
}

#[test]
fn frames_forwarded_stays_consistent_across_blackout_scenarios() {
    let clock = Arc::new(SteppedClock::new(0));
    let metrics = LinkMetrics::with_clock(Arc::clone(&clock) as Arc<dyn Clock>);

    metrics.record_connection();
    metrics.record_forwarded_at(Direction::Up, 64, ms(500));
    metrics.record_forwarded_at(Direction::Down, 64, ms(600));

    // Two connections and a reconnect during one blackout accumulate frames per direction.
    metrics.record_blackout_window(GapWindow {
        start_ns: ms(30_000),
        end_ns: ms(35_000),
    });
    metrics.record_connection();
    metrics.record_connection();
    metrics.record_forwarded_at(Direction::Up, 64, ms(35_000));
    metrics.record_forwarded_at(Direction::Up, 64, ms(35_010));
    metrics.record_forwarded_at(Direction::Down, 64, ms(35_020));

    // Step change during blackout preserves frame counts.
    metrics.record_blackout_window(GapWindow {
        start_ns: ms(34_000),
        end_ns: ms(36_000),
    });
    metrics.record_forwarded_at(Direction::Down, 64, ms(36_000));
    let snap = metrics.snapshot_at(ms(36_100));
    assert_eq!(snap.up.frames_forwarded, 3);
    assert_eq!(snap.down.frames_forwarded, 3);

    // Reset during blackout zeroes both directions.
    metrics.reset_at(ms(35_500));
    assert_eq!(metrics.snapshot_at(ms(35_500)).up.frames_forwarded, 0);
    assert_eq!(metrics.snapshot_at(ms(35_500)).down.frames_forwarded, 0);
    metrics.record_forwarded_at(Direction::Down, 64, ms(36_000));
    assert_eq!(metrics.snapshot_at(ms(36_000)).down.frames_forwarded, 1);
}

#[test]
fn frames_dropped_by_loss_stays_consistent_across_blackout_scenarios() {
    let clock = Arc::new(SteppedClock::new(0));
    let metrics = LinkMetrics::with_clock(Arc::clone(&clock) as Arc<dyn Clock>);
    let gap = GapSchedule::new(30_000, 5_000);
    let lossy = fixed_profile(100, 1_000, Some(gap));
    let clean_gap = fixed_profile(100, 0, Some(gap));

    // Both directions incur loss stalls inside blackout [30s, 35s).
    let mut up1 = DirectionShaper::new(lossy, Direction::Up, 1, Some(gap));
    let mut down1 = DirectionShaper::new(lossy, Direction::Down, 1, Some(gap));
    metrics.record_connection();
    metrics.record_scheduled(Direction::Up, up1.schedule_chunk(ms(31_000), 64, true));
    metrics.record_scheduled(Direction::Down, down1.schedule_chunk(ms(31_000), 64, true));

    // Reconnect and second connection in same blackout.
    metrics.record_connection();
    let mut up2 = DirectionShaper::new(lossy, Direction::Up, 2, Some(gap));
    metrics.record_scheduled(Direction::Up, up2.schedule_chunk(ms(32_000), 64, true));
    metrics.record_connection();
    let mut up3 = DirectionShaper::new(clean_gap, Direction::Up, 3, Some(gap));
    metrics.record_scheduled(Direction::Up, up3.schedule_chunk(ms(32_500), 64, true));

    // Step change during blackout to another lossy step.
    let mut down_step2 = DirectionShaper::new(lossy, Direction::Down, 4, Some(GapSchedule::new(10_000, 5_000)));
    metrics.record_scheduled(Direction::Down, down_step2.schedule_chunk(ms(33_000), 64, true));

    let snap = metrics.snapshot_at(ms(35_000));
    assert_eq!(snap.up.frames_dropped_by_loss, 2);
    assert_eq!(snap.down.frames_dropped_by_loss, 2);

    // Reset during blackout zeroes loss counters.
    metrics.reset_at(ms(34_000));
    assert_eq!(metrics.snapshot_at(ms(34_000)).up.frames_dropped_by_loss, 0);
    assert_eq!(metrics.snapshot_at(ms(34_000)).down.frames_dropped_by_loss, 0);
    metrics.record_scheduled(Direction::Up, up1.schedule_chunk(ms(34_500), 64, true));
    assert_eq!(metrics.snapshot_at(ms(35_000)).up.frames_dropped_by_loss, 1);
}

#[test]
fn frames_delayed_stays_consistent_across_blackout_scenarios() {
    let clock = Arc::new(SteppedClock::new(0));
    let metrics = LinkMetrics::with_clock(Arc::clone(&clock) as Arc<dyn Clock>);
    let gap = GapSchedule::new(30_000, 5_000);
    let zero_delay_gap = fixed_profile(0, 0, Some(gap));
    let delayed_gap = fixed_profile(100, 0, Some(gap));

    // Open window with 0 ms delay does not increment frames_delayed.
    let mut up1 = DirectionShaper::new(zero_delay_gap, Direction::Up, 1, Some(gap));
    let mut down1 = DirectionShaper::new(zero_delay_gap, Direction::Down, 1, Some(gap));
    metrics.record_connection();
    metrics.record_scheduled(Direction::Up, up1.schedule_chunk(ms(1_000), 64, true));
    assert_eq!(metrics.snapshot_at(ms(1_000)).up.frames_delayed, 0);

    // Both directions delayed by blackout [30s, 35s).
    metrics.record_scheduled(Direction::Up, up1.schedule_chunk(ms(31_000), 64, true));
    metrics.record_scheduled(Direction::Down, down1.schedule_chunk(ms(31_000), 64, true));

    // Reconnect and second connection during blackout.
    metrics.record_connection();
    let mut up2 = DirectionShaper::new(delayed_gap, Direction::Up, 2, Some(gap));
    metrics.record_scheduled(Direction::Up, up2.schedule_chunk(ms(32_000), 64, true));
    metrics.record_connection();
    let mut down2 = DirectionShaper::new(delayed_gap, Direction::Down, 3, Some(gap));
    metrics.record_scheduled(Direction::Down, down2.schedule_chunk(ms(32_500), 64, true));

    // Step change during blackout.
    let mut up_step2 = DirectionShaper::new(delayed_gap, Direction::Up, 4, Some(GapSchedule::new(10_000, 5_000)));
    metrics.record_scheduled(Direction::Up, up_step2.schedule_chunk(ms(33_000), 64, true));

    let snap = metrics.snapshot_at(ms(35_000));
    assert_eq!(snap.up.frames_delayed, 3);
    assert_eq!(snap.down.frames_delayed, 2);

    // Reset during blackout zeroes frames_delayed.
    metrics.reset_at(ms(34_000));
    assert_eq!(metrics.snapshot_at(ms(34_000)).up.frames_delayed, 0);
    assert_eq!(metrics.snapshot_at(ms(34_000)).down.frames_delayed, 0);
    metrics.record_scheduled(Direction::Up, up1.schedule_chunk(ms(34_500), 64, true));
    assert_eq!(metrics.snapshot_at(ms(35_000)).up.frames_delayed, 1);
}

#[test]
fn delay_percentiles_stay_consistent_across_blackout_scenarios() {
    let clock = Arc::new(SteppedClock::new(0));
    let metrics = LinkMetrics::with_clock(Arc::clone(&clock) as Arc<dyn Clock>);
    let gap = GapSchedule::new(30_000, 5_000);
    let profile = fixed_profile(20, 0, Some(gap));

    let mut up1 = DirectionShaper::new(profile, Direction::Up, 1, Some(gap));
    let mut down1 = DirectionShaper::new(profile, Direction::Down, 1, Some(gap));
    metrics.record_connection();

    // Open-window baseline: 20 ms delay.
    metrics.record_scheduled(Direction::Up, up1.schedule_chunk(ms(1_000), 64, true));
    metrics.record_scheduled(Direction::Down, down1.schedule_chunk(ms(1_000), 64, true));

    // Both directions in blackout [30s, 35s): 4_000 ms delay at t = 31s.
    metrics.record_scheduled(Direction::Up, up1.schedule_chunk(ms(31_000), 64, true));
    metrics.record_scheduled(Direction::Down, down1.schedule_chunk(ms(31_000), 64, true));

    // Reconnect and second connection in same blackout: 3_000 ms and 2_000 ms delays.
    metrics.record_connection();
    let mut up2 = DirectionShaper::new(profile, Direction::Up, 2, Some(gap));
    metrics.record_scheduled(Direction::Up, up2.schedule_chunk(ms(32_000), 64, true));
    metrics.record_connection();
    let mut up3 = DirectionShaper::new(profile, Direction::Up, 3, Some(gap));
    metrics.record_scheduled(Direction::Up, up3.schedule_chunk(ms(33_000), 64, true));

    // Step change during blackout with 10s/2s gap -> at t = 34s, held until 36s (2_000 ms delay).
    let step2_gap = GapSchedule::new(10_000, 2_000);
    let mut down_step2 = DirectionShaper::new(
        fixed_profile(20, 0, Some(step2_gap)),
        Direction::Down,
        4,
        Some(step2_gap),
    );
    metrics.record_scheduled(Direction::Down, down_step2.schedule_chunk(ms(34_000), 64, true));

    let expected_up = DelayHistogram::new();
    for d in [20, 4_000, 3_000, 2_000] {
        expected_up.record(d);
    }
    let expected_down = DelayHistogram::new();
    for d in [20, 4_000, 2_000] {
        expected_down.record(d);
    }
    let snap = metrics.snapshot_at(ms(36_000));
    assert_eq!(
        (snap.up.delay_p50_ms, snap.up.delay_p95_ms, snap.up.delay_max_ms),
        expected_up.percentiles()
    );
    assert_eq!(
        (snap.down.delay_p50_ms, snap.down.delay_p95_ms, snap.down.delay_max_ms),
        expected_down.percentiles()
    );

    // Reset during blackout clears histograms; post-reset sample reflects only the new delay.
    metrics.reset_at(ms(34_500));
    let zeroed = metrics.snapshot_at(ms(34_500));
    assert_eq!(
        (zeroed.up.delay_p50_ms, zeroed.up.delay_p95_ms, zeroed.up.delay_max_ms),
        (0, 0, 0)
    );
    metrics.record_scheduled(Direction::Up, up1.schedule_chunk(ms(34_500), 64, true));
    let after = metrics.snapshot_at(ms(35_000));
    assert_eq!(
        (after.up.delay_p50_ms, after.up.delay_p95_ms, after.up.delay_max_ms),
        (500, 500, 500)
    );
}

#[test]
fn blackout_count_stays_consistent_across_blackout_scenarios() {
    let clock = Arc::new(SteppedClock::new(0));
    let metrics = LinkMetrics::with_clock(Arc::clone(&clock) as Arc<dyn Clock>);
    let gap = GapSchedule::new(30_000, 5_000); // Gap 0: [30s, 35s), Gap 1: [65s, 70s)
    let profile = fixed_profile(100, 0, Some(gap));

    let mut up1 = DirectionShaper::new(profile, Direction::Up, 1, Some(gap));
    let mut down1 = DirectionShaper::new(profile, Direction::Down, 1, Some(gap));
    metrics.record_connection();

    // 1. Both directions seeing [30s, 35s): counted once.
    metrics.record_scheduled(Direction::Up, up1.schedule_chunk(ms(31_000), 64, true));
    metrics.record_scheduled(Direction::Down, down1.schedule_chunk(ms(31_100), 64, true));
    assert_eq!(metrics.snapshot_at(ms(31_200)).blackout_count, 1);

    // 2. Reconnect during [30s, 35s): NOT double-counted.
    metrics.record_connection();
    let mut up2 = DirectionShaper::new(profile, Direction::Up, 2, Some(gap));
    metrics.record_scheduled(Direction::Up, up2.schedule_chunk(ms(32_000), 64, true));
    assert_eq!(metrics.snapshot_at(ms(32_100)).blackout_count, 1);

    // 3. Second concurrent connection in [30s, 35s): NOT double-counted.
    metrics.record_connection();
    let mut up3 = DirectionShaper::new(profile, Direction::Up, 3, Some(gap));
    metrics.record_scheduled(Direction::Up, up3.schedule_chunk(ms(32_500), 64, true));
    assert_eq!(metrics.snapshot_at(ms(32_600)).blackout_count, 1);

    // 4. Step change during blackout to an overlapping/extending schedule [34s, 36s):
    //    same continuous blackout, so blackout_count remains 1.
    let step2_gap = GapSchedule::new(10_000, 2_000); // cycle 12s -> [34s, 36s), [46s, 48s)
    let mut up_step2 = DirectionShaper::new(
        fixed_profile(100, 0, Some(step2_gap)),
        Direction::Up,
        4,
        Some(step2_gap),
    );
    metrics.record_scheduled(Direction::Up, up_step2.schedule_chunk(ms(34_200), 64, true));
    assert_eq!(metrics.snapshot_at(ms(36_000)).blackout_count, 1);

    // Next disjoint window on step 2 ([46s, 48s)) increments blackout_count to 2, even though
    // a later step change switches to a schedule with cycle index 1 at [65s, 70s).
    metrics.record_scheduled(Direction::Up, up_step2.schedule_chunk(ms(46_500), 64, true));
    assert_eq!(metrics.snapshot_at(ms(48_000)).blackout_count, 2);

    // 5. Reset during a blackout [65s, 70s): zeroes count, then post-reset traffic counts the
    //    remaining window at most once across directions and reconnects.
    metrics.record_scheduled(Direction::Up, up1.schedule_chunk(ms(66_000), 64, true));
    assert_eq!(metrics.snapshot_at(ms(66_500)).blackout_count, 3);
    metrics.reset_at(ms(67_000));
    assert_eq!(metrics.snapshot_at(ms(67_000)).blackout_count, 0);
    metrics.record_scheduled(Direction::Up, up1.schedule_chunk(ms(67_500), 64, true));
    metrics.record_scheduled(Direction::Down, down1.schedule_chunk(ms(68_000), 64, true));
    metrics.record_connection();
    metrics.record_scheduled(Direction::Up, up2.schedule_chunk(ms(68_500), 64, true));
    assert_eq!(metrics.snapshot_at(ms(70_000)).blackout_count, 1);
}

#[test]
fn blackout_total_ms_stays_consistent_across_blackout_scenarios() {
    let clock = Arc::new(SteppedClock::new(0));
    let metrics = LinkMetrics::with_clock(Arc::clone(&clock) as Arc<dyn Clock>);
    let gap = GapSchedule::new(30_000, 5_000); // [30s, 35s)
    let profile = fixed_profile(100, 0, Some(gap));

    let mut up1 = DirectionShaper::new(profile, Direction::Up, 1, Some(gap));
    let mut down1 = DirectionShaper::new(profile, Direction::Down, 1, Some(gap));
    metrics.record_connection();

    // 1. Both directions in [30s, 35s): 5_000 ms once.
    metrics.record_scheduled(Direction::Up, up1.schedule_chunk(ms(31_000), 64, true));
    metrics.record_scheduled(Direction::Down, down1.schedule_chunk(ms(31_100), 64, true));
    assert_eq!(metrics.snapshot_at(ms(31_200)).blackout_total_ms, 5_000);

    // 2. Reconnect and 3. second concurrent connection in [30s, 35s): still 5_000 ms.
    metrics.record_connection();
    let mut up2 = DirectionShaper::new(profile, Direction::Up, 2, Some(gap));
    metrics.record_scheduled(Direction::Up, up2.schedule_chunk(ms(32_000), 64, true));
    metrics.record_connection();
    let mut up3 = DirectionShaper::new(profile, Direction::Up, 3, Some(gap));
    metrics.record_scheduled(Direction::Up, up3.schedule_chunk(ms(32_500), 64, true));
    assert_eq!(metrics.snapshot_at(ms(32_600)).blackout_total_ms, 5_000);

    // 4. Step change during blackout to [34s, 36s): adds only the 1_000 ms extension (total 6_000 ms).
    let step2_gap = GapSchedule::new(10_000, 2_000);
    let mut up_step2 = DirectionShaper::new(
        fixed_profile(100, 0, Some(step2_gap)),
        Direction::Up,
        4,
        Some(step2_gap),
    );
    metrics.record_scheduled(Direction::Up, up_step2.schedule_chunk(ms(34_200), 64, true));
    assert_eq!(metrics.snapshot_at(ms(36_000)).blackout_total_ms, 6_000);

    // 5. Reset at 67s in the middle of [65s, 70s): zeroes total, and post-reset traffic in the
    //    remainder [67s, 70s) adds only 3_000 ms once (never 5_000 ms and never 6_000 ms).
    metrics.record_scheduled(Direction::Up, up1.schedule_chunk(ms(66_000), 64, true));
    assert_eq!(metrics.snapshot_at(ms(66_500)).blackout_total_ms, 11_000);
    metrics.reset_at(ms(67_000));
    assert_eq!(metrics.snapshot_at(ms(67_000)).blackout_total_ms, 0);
    metrics.record_scheduled(Direction::Up, up1.schedule_chunk(ms(67_500), 64, true));
    metrics.record_scheduled(Direction::Down, down1.schedule_chunk(ms(68_000), 64, true));
    metrics.record_connection();
    metrics.record_scheduled(Direction::Up, up2.schedule_chunk(ms(68_500), 64, true));
    assert_eq!(metrics.snapshot_at(ms(70_000)).blackout_total_ms, 3_000);
}

#[test]
fn reconnects_seen_stays_consistent_across_blackout_scenarios() {
    let clock = Arc::new(SteppedClock::new(0));
    let metrics = LinkMetrics::with_clock(Arc::clone(&clock) as Arc<dyn Clock>);

    // Initial connection leaves reconnects_seen == 0.
    metrics.record_connection();
    assert_eq!(metrics.snapshot_at(ms(1_000)).reconnects_seen, 0);

    // Both directions seeing blackout does not touch reconnects_seen.
    metrics.record_blackout_window(GapWindow {
        start_ns: ms(30_000),
        end_ns: ms(35_000),
    });
    assert_eq!(metrics.snapshot_at(ms(31_000)).reconnects_seen, 0);

    // Reconnect during blackout -> 1; second concurrent connection during blackout -> 2.
    metrics.record_connection();
    assert_eq!(metrics.snapshot_at(ms(32_000)).reconnects_seen, 1);
    metrics.record_connection();
    assert_eq!(metrics.snapshot_at(ms(32_500)).reconnects_seen, 2);

    // Step change during blackout that opens a new step proxy connection -> 3.
    metrics.record_connection();
    assert_eq!(metrics.snapshot_at(ms(33_000)).reconnects_seen, 3);

    // Reset during blackout zeroes reconnects_seen, while the next connection counts as 1.
    metrics.reset_at(ms(34_000));
    assert_eq!(metrics.snapshot_at(ms(34_000)).reconnects_seen, 0);
    metrics.record_connection();
    assert_eq!(metrics.snapshot_at(ms(34_500)).reconnects_seen, 1);
}

#[test]
fn first_frame_after_reconnect_ms_stays_consistent_across_blackout_scenarios() {
    let clock = Arc::new(SteppedClock::new(0));
    let metrics = LinkMetrics::with_clock(Arc::clone(&clock) as Arc<dyn Clock>);

    // Initial connection: first frame in either direction records elapsed ms on the shared clock.
    metrics.record_connection();
    assert_eq!(metrics.snapshot_at(ms(50)).first_frame_after_reconnect_ms, None);
    metrics.record_forwarded_at(Direction::Up, 64, ms(120));
    metrics.record_forwarded_at(Direction::Down, 64, ms(240));
    assert_eq!(metrics.snapshot_at(ms(300)).first_frame_after_reconnect_ms, Some(120));

    // Reconnect and second connection during blackout [30s, 35s): first forwarded frame when
    // blackout lifts records 35_000 ms.
    metrics.record_blackout_window(GapWindow {
        start_ns: ms(30_000),
        end_ns: ms(35_000),
    });
    metrics.record_connection();
    metrics.record_connection();
    metrics.record_forwarded_at(Direction::Down, 64, ms(35_000));
    metrics.record_forwarded_at(Direction::Up, 64, ms(35_100));
    assert_eq!(
        metrics.snapshot_at(ms(35_200)).first_frame_after_reconnect_ms,
        Some(35_000)
    );

    // Step change during blackout followed by a new connection: first frame updates to 38_000 ms.
    metrics.record_connection();
    metrics.record_forwarded_at(Direction::Up, 64, ms(38_000));
    assert_eq!(
        metrics.snapshot_at(ms(38_100)).first_frame_after_reconnect_ms,
        Some(38_000)
    );

    // Reset during blackout clears to None; forwarding without a new connection leaves it None;
    // a new connection after reset records ms relative to the reset timestamp.
    metrics.reset_at(ms(40_000));
    assert_eq!(metrics.snapshot_at(ms(40_000)).first_frame_after_reconnect_ms, None);
    metrics.record_forwarded_at(Direction::Up, 64, ms(40_200));
    assert_eq!(metrics.snapshot_at(ms(40_300)).first_frame_after_reconnect_ms, None);
    metrics.record_connection();
    metrics.record_forwarded_at(Direction::Down, 64, ms(40_750));
    assert_eq!(
        metrics.snapshot_at(ms(41_000)).first_frame_after_reconnect_ms,
        Some(750)
    );
}

struct EchoServer {
    addr: std::net::SocketAddr,
    stop: Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl EchoServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind upstream");
        let addr = listener.local_addr().expect("upstream addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            let mut workers = Vec::new();
            while !stop_flag.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_nodelay(true);
                        workers.push(std::thread::spawn(move || {
                            let mut req = [0u8; 64];
                            let reply = [0x5Au8; 96];
                            while stream.read_exact(&mut req).is_ok() {
                                if stream.write_all(&reply).is_err() || stream.flush().is_err() {
                                    break;
                                }
                            }
                        }));
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Err(_) => break,
                }
            }
            for w in workers {
                let _ = w.join();
            }
        });
        Self {
            addr,
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for EchoServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn run_step1_script(upstream_addr: std::net::SocketAddr, clock: &SteppedClock, metrics: &Arc<LinkMetrics>) {
    // Step 1: 100 ms fixed delay, 0% loss, 10 s open / 5 s gap -> gap 0 is [10_000, 15_000).
    let step1_profile = fixed_profile(100, 0, Some(GapSchedule::new(10_000, 5_000)));
    let proxy1 =
        LinkProxy::start(ProxyConfig::for_target(upstream_addr, step1_profile).with_metrics(Arc::clone(metrics)))
            .expect("start proxy1");

    // Exchange 1: Conn 1 in open window at t = 0 ms.
    let mut c1 = TcpStream::connect(proxy1.local_addr()).expect("connect c1");
    c1.set_nodelay(true).expect("nodelay c1");
    c1.write_all(&[1u8; 64]).expect("c1 send 1");
    wait_until("ex1 up scheduled", || metrics.snapshot().up.frames_delayed == 1);
    clock.set_ms(100);
    wait_until("ex1 down scheduled", || metrics.snapshot().down.frames_delayed == 1);
    clock.set_ms(200);
    let mut reply = [0u8; 96];
    c1.read_exact(&mut reply).expect("c1 recv 1");

    // Exchange 2 & 3: Conn 1 and Conn 2 both send inside gap 0 [10_000, 15_000).
    clock.set_ms(11_000);
    c1.write_all(&[2u8; 64]).expect("c1 send 2");
    wait_until("ex2 up scheduled", || metrics.snapshot().up.frames_delayed == 2);

    clock.set_ms(12_000);
    let mut c2 = TcpStream::connect(proxy1.local_addr()).expect("connect c2");
    c2.set_nodelay(true).expect("nodelay c2");
    wait_until("c2 accepted", || metrics.snapshot().reconnects_seen == 1);
    c2.write_all(&[3u8; 64]).expect("c2 send 1");
    wait_until("ex3 up scheduled", || metrics.snapshot().up.frames_delayed == 3);

    // Release gap 0 at t = 15_000 ms; both connections forward up at 15_000 and down at 15_100.
    clock.set_ms(15_000);
    wait_until("ex2+3 down scheduled", || metrics.snapshot().down.frames_delayed == 3);
    clock.set_ms(15_100);
    c1.read_exact(&mut reply).expect("c1 recv 2");
    c2.read_exact(&mut reply).expect("c2 recv 1");
}

#[test]
fn end_to_end_scripted_stream_through_real_proxy_matches_independent_calculation() {
    let server = EchoServer::start();
    let clock = Arc::new(SteppedClock::new(0));
    let metrics = Arc::new(LinkMetrics::with_clock(Arc::clone(&clock) as Arc<dyn Clock>));

    run_step1_script(server.addr, &clock, &metrics);

    // Step 2: 50 ms delay + 100% loss (200 ms RTO -> 250 ms total), 10 s open / 2 s gap.
    // Cycle = 12_000 ms -> gap 1 is [22_000, 24_000), gap 2 is [34_000, 36_000).
    let step2_profile = fixed_profile(50, 1_000, Some(GapSchedule::new(10_000, 2_000)));
    let proxy2 =
        LinkProxy::start(ProxyConfig::for_target(server.addr, step2_profile).with_metrics(Arc::clone(&metrics)))
            .expect("start proxy2");

    // Exchange 4: Conn 3 sends inside step 2's gap [22_000, 24_000) at t = 22_500 ms.
    clock.set_ms(22_500);
    let mut c3 = TcpStream::connect(proxy2.local_addr()).expect("connect c3");
    c3.set_nodelay(true).expect("nodelay c3");
    wait_until("c3 accepted", || metrics.snapshot().reconnects_seen == 2);
    c3.write_all(&[4u8; 64]).expect("c3 send 1");
    wait_until("ex4 up scheduled", || metrics.snapshot().up.frames_delayed == 4);

    clock.set_ms(24_000);
    wait_until("ex4 down scheduled", || metrics.snapshot().down.frames_delayed == 4);
    clock.set_ms(24_250);
    let mut reply = [0u8; 96];
    c3.read_exact(&mut reply).expect("c3 recv 1");
    wait_until("all 4 exchanges forwarded", || {
        let s = metrics.snapshot();
        s.up.frames_forwarded == 4 && s.down.frames_forwarded == 4
    });

    // Independently computed expectations at t = 25_000 ms:
    // - Up delays:   [100, 4_000, 3_000, 1_500] -> sorted [100, 1_500, 3_000, 4_000]
    //   p50 (2nd) = 1_500 -> histogram upper bound 1_540; p95 (4th) = 4_000; max = 4_000.
    // - Down delays: [100, 100, 100, 250] -> p50 = 100; p95 = 250; max = 250.
    // - Blackouts:   [10_000, 15_000) (5_000 ms) + [22_000, 24_000) (2_000 ms) = 2 / 7_000 ms.
    clock.set_ms(25_000);
    let expected_phase1 = LinkMeasurements {
        elapsed_ms: 25_000,
        up: DirectionMeasurement {
            bytes_forwarded: 4 * 64,
            frames_forwarded: 4,
            frames_dropped_by_loss: 1,
            frames_delayed: 4,
            delay_p50_ms: 1_540,
            delay_p95_ms: 4_000,
            delay_max_ms: 4_000,
        },
        down: DirectionMeasurement {
            bytes_forwarded: 4 * 96,
            frames_forwarded: 4,
            frames_dropped_by_loss: 1,
            frames_delayed: 4,
            delay_p50_ms: 100,
            delay_p95_ms: 250,
            delay_max_ms: 250,
        },
        blackout_count: 2,
        blackout_total_ms: 7_000,
        reconnects_seen: 2,
        first_frame_after_reconnect_ms: Some(24_000),
    };
    assert_eq!(proxy2.measurements(), expected_phase1);

    // Phase 2: Reset at t = 34_500 ms inside step 2's gap [34_000, 36_000), then send on c3.
    clock.set_ms(34_500);
    metrics.reset();
    assert_eq!(proxy2.measurements(), LinkMeasurements::default());

    c3.write_all(&[5u8; 64]).expect("c3 send 2");
    wait_until("post-reset up scheduled", || metrics.snapshot().up.frames_delayed == 1);
    clock.set_ms(36_000);
    wait_until("post-reset down scheduled", || {
        metrics.snapshot().down.frames_delayed == 1
    });
    clock.set_ms(36_250);
    c3.read_exact(&mut reply).expect("c3 recv 2");
    wait_until("post-reset forwarded", || {
        let s = metrics.snapshot();
        s.up.frames_forwarded == 1 && s.down.frames_forwarded == 1
    });

    // Post-reset expectations at t = 36_250 ms:
    // - elapsed_ms: 36_250 - 34_500 = 1_750.
    // - Blackout remainder [34_500, 36_000): count = 1, total = 1_500 ms.
    // - No new connection after reset: reconnects_seen = 0, first_frame_after_reconnect_ms = None.
    let expected_phase2 = LinkMeasurements {
        elapsed_ms: 1_750,
        up: DirectionMeasurement {
            bytes_forwarded: 64,
            frames_forwarded: 1,
            frames_dropped_by_loss: 1,
            frames_delayed: 1,
            delay_p50_ms: 1_500,
            delay_p95_ms: 1_500,
            delay_max_ms: 1_500,
        },
        down: DirectionMeasurement {
            bytes_forwarded: 96,
            frames_forwarded: 1,
            frames_dropped_by_loss: 1,
            frames_delayed: 1,
            delay_p50_ms: 250,
            delay_p95_ms: 250,
            delay_max_ms: 250,
        },
        blackout_count: 1,
        blackout_total_ms: 1_500,
        reconnects_seen: 0,
        first_frame_after_reconnect_ms: None,
    };
    assert_eq!(proxy2.measurements(), expected_phase2);
}
