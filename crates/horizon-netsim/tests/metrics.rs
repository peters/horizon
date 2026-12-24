//! Per-counter invariant tests, clock-based blackout property tests, and an end-to-end
//! deterministic real-proxy test (including a rate-limited direction) for `LinkMetrics`.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use horizon_netsim::{
    Clock, DelayHistogram, Direction, DirectionMeasurement, DirectionShaper, GapSchedule, LinkMeasurements,
    LinkMetrics, LinkMetricsGuard, LinkProxy, LinkStateSnapshot, NetworkProfile, ProfileName, ProxyConfig, SeededRng,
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

fn attach_gap(clock: Arc<dyn Clock>, gap: Option<GapSchedule>) -> (Arc<LinkMetrics>, LinkMetricsGuard) {
    let metrics = Arc::new(LinkMetrics::with_clock(clock));
    let guard = metrics
        .attach_at(
            LinkStateSnapshot {
                gap,
                manual_blackout: false,
                awaiting_first_frame: false,
            },
            0,
        )
        .expect("attach initial owner");
    (metrics, guard)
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
fn rate_limited_future_gap_never_drops_earlier_window_or_counts_future() {
    // Reported case: gap 0 is [30 s, 35 s), gap 1 is [65 s, 70 s).
    // A rate-limited up direction schedules a large burst at t = 29 s whose departure lands
    // inside [65 s, 70 s) before the down direction sees [30 s, 35 s).
    let gap = GapSchedule::new(30_000, 5_000);
    let mut profile = fixed_profile(100, 0, Some(gap));
    profile.rate_up_kbit = Some(10); // 1,250 bytes/s -> 64 KiB takes ~38 s past 16 KiB burst.

    let clock = Arc::new(SteppedClock::new(0));
    let (metrics, guard) = attach_gap(Arc::clone(&clock) as Arc<dyn Clock>, Some(gap));
    let mut up = DirectionShaper::new(profile, Direction::Up, 1, Some(gap));
    let mut down = DirectionShaper::new(profile, Direction::Down, 1, Some(gap));

    // At t = 29 s, up schedules chunks whose departure lands in [65 s, 70 s) -> pushed to 70 s.
    let mut up_decisions = Vec::new();
    for _ in 0..4 {
        up_decisions.push(up.schedule_chunk(ms(29_000), 16_384, false));
    }
    let last_up = *up_decisions.last().expect("up decision");
    assert_eq!(
        last_up.depart_ns,
        ms(70_000),
        "rate-limited burst must land in [65s, 70s)"
    );

    // At t = 29 s, NO blackout has elapsed yet and nothing has been delivered yet.
    let at_29s = metrics.snapshot_at(ms(29_000));
    assert_eq!(at_29s.blackout_count, 0);
    assert_eq!(at_29s.blackout_total_ms, 0);
    assert!(!at_29s.blackout_in_progress);
    assert_eq!(at_29s.up.frames_delayed, 0);
    assert_eq!(at_29s.up.frames_forwarded, 0);

    // Down sees [30 s, 35 s) at t = 31 s and delivers at t = 35 s.
    let down_d = down.schedule_chunk(ms(31_000), 64, false);
    assert_eq!(down_d.depart_ns, ms(35_000));
    guard.record_delivered_at(Direction::Down, 64, down_d, down_d.depart_ns);

    let at_35s = metrics.snapshot_at(ms(35_000));
    assert_eq!(at_35s.blackout_count, 1);
    assert_eq!(at_35s.blackout_total_ms, 5_000);
    assert!(!at_35s.blackout_in_progress);

    // Deliver the rate-limited up chunks at their actual departure times.
    for d in up_decisions {
        guard.record_delivered_at(Direction::Up, 16_384, d, d.depart_ns);
    }

    // At t = 70 s, BOTH [30 s, 35 s) and [65 s, 70 s) have elapsed -> 2 windows, 10,000 ms.
    let at_70s = metrics.snapshot_at(ms(70_000));
    assert_eq!(at_70s.blackout_count, 2);
    assert_eq!(at_70s.blackout_total_ms, 10_000);
    assert!(!at_70s.blackout_in_progress);
}

#[test]
fn no_traffic_for_100s_still_integrates_exact_blackout_counts_and_durations() {
    let clock = Arc::new(SteppedClock::new(0));
    let blackout_gap = ProfileName::Blackout.profile().gap; // 30s open / 5s gap, cycle 35s
    let (metrics, _guard) = attach_gap(Arc::clone(&clock) as Arc<dyn Clock>, blackout_gap);

    // Zero connections, zero chunks.
    let at_99_999 = metrics.snapshot_at(ms(99_999));
    assert_eq!(at_99_999.elapsed_ms, 99_999);
    assert_eq!(at_99_999.blackout_count, 2);
    assert_eq!(at_99_999.blackout_total_ms, 10_000);
    assert!(!at_99_999.blackout_in_progress);
    assert_eq!(at_99_999.up, DirectionMeasurement::default());
    assert_eq!(at_99_999.down, DirectionMeasurement::default());

    // At exactly 100 s, [30s, 35s) and [65s, 70s) have elapsed, and [100s, 105s) is starting.
    let at_100s = metrics.snapshot_at(ms(100_000));
    assert_eq!(at_100s.elapsed_ms, 100_000);
    assert_eq!(at_100s.blackout_count, 2);
    assert_eq!(at_100s.blackout_total_ms, 10_000);
    assert!(at_100s.blackout_in_progress);

    // Satellite profile (15s open / 1s gap, cycle 16s): 6 full windows in [0, 100s).
    let (sat_metrics, _sat_guard) = attach_gap(Arc::new(SteppedClock::new(0)), ProfileName::Satellite.profile().gap);
    let sat_100s = sat_metrics.snapshot_at(ms(100_000));
    assert_eq!(sat_100s.blackout_count, 6);
    assert_eq!(sat_100s.blackout_total_ms, 6_000);
    assert!(!sat_100s.blackout_in_progress);
}

#[test]
fn read_in_middle_of_blackout_window_counts_elapsed_part_and_flags_in_progress() {
    let gap = GapSchedule::new(30_000, 5_000); // [30s, 35s)
    let (metrics, _guard) = attach_gap(Arc::new(SteppedClock::new(0)), Some(gap));

    // Before window starts: 0 count, 0 ms, not in progress.
    let before = metrics.snapshot_at(ms(29_999));
    assert_eq!(
        (
            before.blackout_count,
            before.blackout_total_ms,
            before.blackout_in_progress
        ),
        (0, 0, false)
    );

    // Exact start of window (0 ms elapsed in window): count 0, total 0, in progress true.
    let start = metrics.snapshot_at(ms(30_000));
    assert_eq!(
        (
            start.blackout_count,
            start.blackout_total_ms,
            start.blackout_in_progress
        ),
        (0, 0, true)
    );

    // Middle of window at 32,500 ms: count 1, elapsed 2,500 ms, in progress true.
    let mid = metrics.snapshot_at(ms(32_500));
    assert_eq!(
        (mid.blackout_count, mid.blackout_total_ms, mid.blackout_in_progress),
        (1, 2_500, true)
    );

    // Exact end of window at 35,000 ms: count 1, full 5,000 ms, in progress false.
    let end = metrics.snapshot_at(ms(35_000));
    assert_eq!(
        (end.blackout_count, end.blackout_total_ms, end.blackout_in_progress),
        (1, 5_000, false)
    );
}

#[test]
fn blackout_window_crossing_step_change_handles_continuation_separation_and_clean() {
    // Case A: Step 1 (30s/5s -> [30s, 35s)) switches at 32s to Step 2 (10s/8s, cycle 18s -> [28s, 36s)).
    // Continuous blackout [30s, 36s) = 1 window, 6,000 ms.
    let (m_cont, g_cont) = attach_gap(Arc::new(SteppedClock::new(0)), Some(GapSchedule::new(30_000, 5_000)));
    g_cont.set_gap_schedule_at(Some(GapSchedule::new(10_000, 8_000)), ms(32_000));
    let mid = m_cont.snapshot_at(ms(34_000));
    assert_eq!(
        (mid.blackout_count, mid.blackout_total_ms, mid.blackout_in_progress),
        (1, 4_000, true)
    );
    let done = m_cont.snapshot_at(ms(36_000));
    assert_eq!(
        (done.blackout_count, done.blackout_total_ms, done.blackout_in_progress),
        (1, 6_000, false)
    );

    // Case B: Step 1 (30s/5s -> [30s, 35s)) switches at 32s to Step 2 (10s/2s, cycle 12s -> [34s, 36s)).
    // Open interval [32s, 34s) separates [30s, 32s) and [34s, 36s) -> 2 windows, 4,000 ms.
    let (m_sep, g_sep) = attach_gap(Arc::new(SteppedClock::new(0)), Some(GapSchedule::new(30_000, 5_000)));
    g_sep.set_gap_schedule_at(Some(GapSchedule::new(10_000, 2_000)), ms(32_000));
    let open = m_sep.snapshot_at(ms(33_000));
    assert_eq!(
        (open.blackout_count, open.blackout_total_ms, open.blackout_in_progress),
        (1, 2_000, false)
    );
    let second_mid = m_sep.snapshot_at(ms(35_000));
    assert_eq!(
        (
            second_mid.blackout_count,
            second_mid.blackout_total_ms,
            second_mid.blackout_in_progress
        ),
        (2, 3_000, true)
    );
    let second_done = m_sep.snapshot_at(ms(36_000));
    assert_eq!(
        (
            second_done.blackout_count,
            second_done.blackout_total_ms,
            second_done.blackout_in_progress
        ),
        (2, 4_000, false)
    );

    // Case C: Step 1 (30s/5s) switches at 32s to Clean (None) -> ends blackout at 32s.
    let (m_clean, g_clean) = attach_gap(Arc::new(SteppedClock::new(0)), Some(GapSchedule::new(30_000, 5_000)));
    g_clean.set_gap_schedule_at(None, ms(32_000));
    let after = m_clean.snapshot_at(ms(40_000));
    assert_eq!(
        (
            after.blackout_count,
            after.blackout_total_ms,
            after.blackout_in_progress
        ),
        (1, 2_000, false)
    );
}

#[test]
fn reset_in_middle_of_window_restarts_elapsed_blackout_accounting() {
    let gap = GapSchedule::new(30_000, 5_000); // [30s, 35s), [65s, 70s)
    let (metrics, _guard) = attach_gap(Arc::new(SteppedClock::new(0)), Some(gap));

    let pre = metrics.snapshot_at(ms(32_000));
    assert_eq!(
        (pre.blackout_count, pre.blackout_total_ms, pre.blackout_in_progress),
        (1, 2_000, true)
    );

    metrics.reset_at(ms(32_000));
    let right_after = metrics.snapshot_at(ms(32_000));
    assert_eq!(right_after.elapsed_ms, 0);
    assert_eq!(
        (
            right_after.blackout_count,
            right_after.blackout_total_ms,
            right_after.blackout_in_progress
        ),
        (0, 0, true)
    );

    let mid_rem = metrics.snapshot_at(ms(33_500));
    assert_eq!(mid_rem.elapsed_ms, 1_500);
    assert_eq!(
        (
            mid_rem.blackout_count,
            mid_rem.blackout_total_ms,
            mid_rem.blackout_in_progress
        ),
        (1, 1_500, true)
    );

    let end_rem = metrics.snapshot_at(ms(35_000));
    assert_eq!(end_rem.elapsed_ms, 3_000);
    assert_eq!(
        (
            end_rem.blackout_count,
            end_rem.blackout_total_ms,
            end_rem.blackout_in_progress
        ),
        (1, 3_000, false)
    );

    let next_done = metrics.snapshot_at(ms(70_000));
    assert_eq!(next_done.elapsed_ms, 38_000);
    assert_eq!(
        (
            next_done.blackout_count,
            next_done.blackout_total_ms,
            next_done.blackout_in_progress
        ),
        (2, 8_000, false)
    );
}

/// Independent millisecond-resolution reference oracle for clock-based blackout counters.
///
/// Uses only the active segment schedule and `[epoch_ms, now_ms)`; never inspects traffic.
fn reference_blackout_oracle(segments: &[(u64, Option<GapSchedule>)], epoch_ms: u64, now_ms: u64) -> (u64, u64, bool) {
    let active_gap_at = |t_ms: u64| -> Option<GapSchedule> {
        let mut active = None;
        for &(start_ms, gap) in segments {
            if start_ms <= t_ms {
                active = gap;
            } else {
                break;
            }
        }
        active
    };
    let in_gap_at = |t_ms: u64| -> bool {
        let Some(g) = active_gap_at(t_ms) else {
            return false;
        };
        if g.interval_ms == 0 || g.duration_ms == 0 {
            return false;
        }
        let cycle = g.interval_ms + g.duration_ms;
        (t_ms % cycle) >= g.interval_ms
    };

    let in_progress = in_gap_at(now_ms);
    if now_ms <= epoch_ms {
        return (0, 0, in_progress);
    }

    let mut count = 0u64;
    let mut total_ms = 0u64;
    let mut prev_blackout = false;
    for t in epoch_ms..now_ms {
        let cur = in_gap_at(t);
        if cur {
            total_ms += 1;
            if !prev_blackout {
                count += 1;
            }
        }
        prev_blackout = cur;
    }
    (count, total_ms, in_progress)
}

fn run_property_trial(rng: &mut SeededRng, trial: u64) {
    // Build a random 1..=4 segment schedule over [0, 30_000 ms] (using 200 ms..2_000 ms
    // intervals so each trial spans many gap cycles while keeping the reference oracle fast).
    let num_segs = 1 + rng.next_bounded(4);
    let mut segments: Vec<(u64, Option<GapSchedule>)> = Vec::new();
    let mut cursor_ms = 0u64;
    for seg_idx in 0..num_segs {
        let gap = if rng.next_bounded(4) == 0 {
            None
        } else {
            let interval_ms = 200 + rng.next_bounded(1_800);
            let duration_ms = 100 + rng.next_bounded(900);
            Some(GapSchedule::new(interval_ms, duration_ms))
        };
        segments.push((cursor_ms, gap));
        if seg_idx + 1 < num_segs {
            cursor_ms += 500 + rng.next_bounded(4_500);
        }
    }
    let horizon_ms = cursor_ms + 2_000 + rng.next_bounded(6_000);

    let clock_traffic = Arc::new(SteppedClock::new(0));
    let (m_traffic, g_traffic) = attach_gap(Arc::clone(&clock_traffic) as Arc<dyn Clock>, segments[0].1);
    let (m_idle, g_idle) = attach_gap(Arc::new(SteppedClock::new(0)), segments[0].1);

    for &(start_ms, gap) in segments.iter().skip(1) {
        g_traffic.set_gap_schedule_at(gap, ms(start_ms));
        g_idle.set_gap_schedule_at(gap, ms(start_ms));
    }

    let mut shapers = build_random_shapers(rng, trial, &segments, &g_traffic);
    let mut epoch_ms = 0u64;
    if rng.next_bounded(2) == 0 {
        let reset_ms = rng.next_bounded(horizon_ms);
        assert_random_reads(rng, &segments, &m_traffic, &m_idle, epoch_ms, reset_ms, 5, trial);
        m_traffic.reset_at(ms(reset_ms));
        m_idle.reset_at(ms(reset_ms));
        epoch_ms = reset_ms;
    }

    if !shapers.is_empty() {
        let num_chunks = rng.next_bounded(40);
        for _ in 0..num_chunks {
            let idx = usize::try_from(rng.next_bounded(shapers.len() as u64)).unwrap_or(0);
            let arrival_ms = epoch_ms + rng.next_bounded(horizon_ms.saturating_sub(epoch_ms).max(1));
            let bytes = 64 + rng.next_bounded(16_384);
            let (dir, shaper) = &mut shapers[idx];
            let d = shaper.schedule_chunk(ms(arrival_ms), bytes, true);
            g_traffic.record_delivered_at(*dir, bytes, d, d.depart_ns);
        }
    }

    assert_random_reads(rng, &segments, &m_traffic, &m_idle, epoch_ms, horizon_ms, 10, trial);
}

fn build_random_shapers(
    rng: &mut SeededRng,
    trial: u64,
    segments: &[(u64, Option<GapSchedule>)],
    g_traffic: &LinkMetricsGuard,
) -> Vec<(Direction, DirectionShaper)> {
    let num_conns = rng.next_bounded(6);
    let num_segs = segments.len() as u64;
    let mut shapers = Vec::new();
    for conn in 0..num_conns {
        g_traffic.record_connection();
        let seg_gap = segments[usize::try_from(rng.next_bounded(num_segs)).unwrap_or(0)].1;
        let mut prof = fixed_profile(
            rng.next_bounded(200),
            u16::try_from(rng.next_bounded(200)).unwrap_or(0),
            seg_gap,
        );
        if rng.next_bounded(2) == 0 {
            prof.rate_up_kbit = Some(10 + rng.next_bounded(500));
        }
        if rng.next_bounded(2) == 0 {
            prof.rate_down_kbit = Some(10 + rng.next_bounded(500));
        }
        shapers.push((
            Direction::Up,
            DirectionShaper::new(prof, Direction::Up, trial * 31 + conn, seg_gap),
        ));
        shapers.push((
            Direction::Down,
            DirectionShaper::new(prof, Direction::Down, trial * 31 + conn, seg_gap),
        ));
    }
    shapers
}

#[allow(clippy::too_many_arguments)]
fn assert_random_reads(
    rng: &mut SeededRng,
    segments: &[(u64, Option<GapSchedule>)],
    m_traffic: &LinkMetrics,
    m_idle: &LinkMetrics,
    epoch_ms: u64,
    upper_ms: u64,
    samples: usize,
    trial: u64,
) {
    let span = upper_ms.saturating_sub(epoch_ms) + 1;
    for _ in 0..samples {
        let read_ms = epoch_ms + rng.next_bounded(span);
        let s_t = m_traffic.snapshot_at(ms(read_ms));
        let s_i = m_idle.snapshot_at(ms(read_ms));
        let expected = reference_blackout_oracle(segments, epoch_ms, read_ms);
        assert_eq!(
            (s_t.blackout_count, s_t.blackout_total_ms, s_t.blackout_in_progress),
            expected,
            "trial {trial} traffic read at {read_ms}ms (epoch {epoch_ms}ms)"
        );
        assert_eq!(
            (s_i.blackout_count, s_i.blackout_total_ms, s_i.blackout_in_progress),
            expected,
            "trial {trial} idle read at {read_ms}ms (epoch {epoch_ms}ms)"
        );
        assert_eq!(s_t.elapsed_ms, s_i.elapsed_ms);
    }
}

#[test]
fn property_random_traffic_connections_rates_and_reads_never_change_clock_blackouts() {
    let mut rng = SeededRng::new(0x5EED_CAFE_BABE_1234);
    for trial in 0..80u64 {
        run_property_trial(&mut rng, trial);
    }
}

#[test]
fn traffic_counters_are_recorded_at_delivery_time_never_at_scheduling_time() {
    let server = EchoServer::start();
    let clock = Arc::new(SteppedClock::new(0));
    let metrics = Arc::new(LinkMetrics::with_clock(Arc::clone(&clock) as Arc<dyn Clock>));

    // 200 ms fixed delay, 100% loss (400 ms RTO -> 600 ms total delay).
    let profile = fixed_profile(200, 1_000, None);
    let proxy = LinkProxy::start(ProxyConfig::for_target(server.addr, profile).with_metrics(Arc::clone(&metrics)))
        .expect("start proxy");

    let mut client = TcpStream::connect(proxy.local_addr()).expect("connect");
    client.set_nodelay(true).expect("nodelay");
    client.write_all(&[0xABu8; 64]).expect("send");

    // Wait until the proxy reader has scheduled the chunk at t = 0 (depart_ns = 600 ms).
    wait_until("chunk scheduled", || proxy.scheduled_chunks() == 1);

    // At t = 0 (and t = 599 ms), the chunk is queued in flight: ZERO traffic counters may have moved.
    clock.set_ms(599);
    std::thread::sleep(Duration::from_millis(5));
    let in_flight = metrics.snapshot();
    assert_eq!(in_flight.up, DirectionMeasurement::default());
    assert_eq!(in_flight.down, DirectionMeasurement::default());
    assert_eq!(in_flight.first_frame_after_reconnect_ms, None);
    let stats_in_flight = proxy.stats();
    assert_eq!(stats_in_flight.bytes_up, 0);
    assert_eq!(stats_in_flight.stalls_up, 0);

    // Advance to t = 600 ms -> up chunk delivers!
    clock.set_ms(600);
    wait_until("up chunk delivered", || metrics.snapshot().up.frames_forwarded == 1);
    let after_up = metrics.snapshot();
    assert_eq!(after_up.up.bytes_forwarded, 64);
    assert_eq!(after_up.up.frames_forwarded, 1);
    assert_eq!(after_up.up.frames_dropped_by_loss, 1);
    assert_eq!(after_up.up.frames_delayed, 1);
    assert_eq!(after_up.up.delay_max_ms, 600);
    assert_eq!(after_up.first_frame_after_reconnect_ms, Some(600));
    assert_eq!(proxy.stats().stalls_up, 1);

    // Wait for echo reply to be scheduled at t = 600 ms (depart_ns = 1_200 ms), then shut down
    // the proxy BEFORE t = 1_200 ms: the undelivered down chunk must NEVER be counted.
    wait_until("down chunk scheduled", || proxy.scheduled_chunks() == 2);
    assert_eq!(metrics.snapshot().down, DirectionMeasurement::default());
    proxy.shutdown();
    clock.set_ms(2_000);
    std::thread::sleep(Duration::from_millis(10));
    assert_eq!(metrics.snapshot().down, DirectionMeasurement::default());
    assert_eq!(proxy.stats().stalls_down, 0);
}

#[test]
fn elapsed_ms_reconnects_and_first_frame_stay_consistent_across_blackout_scenarios() {
    let clock = Arc::new(SteppedClock::new(0));
    let gap = GapSchedule::new(30_000, 5_000);
    let (metrics, guard) = attach_gap(Arc::clone(&clock) as Arc<dyn Clock>, Some(gap));

    // Initial connection leaves reconnects_seen == 0.
    guard.record_connection();
    assert_eq!(metrics.snapshot_at(ms(50)).reconnects_seen, 0);
    assert_eq!(metrics.snapshot_at(ms(50)).first_frame_after_reconnect_ms, None);
    guard.record_forwarded_at(Direction::Up, 64, ms(120));
    guard.record_forwarded_at(Direction::Down, 64, ms(240));
    assert_eq!(metrics.snapshot_at(ms(300)).first_frame_after_reconnect_ms, Some(120));

    // Reconnect and second connection during blackout [30s, 35s).
    guard.record_connection();
    guard.record_connection();
    assert_eq!(metrics.snapshot_at(ms(32_000)).reconnects_seen, 2);
    guard.record_forwarded_at(Direction::Down, 64, ms(35_000));
    assert_eq!(
        metrics.snapshot_at(ms(35_200)).first_frame_after_reconnect_ms,
        Some(35_000)
    );

    // Reset during blackout clears reconnects_seen and first_frame_after_reconnect_ms,
    // while retaining that connection #1 already occurred.
    metrics.reset_at(ms(67_000));
    let zeroed = metrics.snapshot_at(ms(67_000));
    assert_eq!(zeroed.elapsed_ms, 0);
    assert_eq!(zeroed.reconnects_seen, 0);
    assert_eq!(zeroed.first_frame_after_reconnect_ms, None);
    assert!(zeroed.blackout_in_progress);

    guard.record_forwarded_at(Direction::Up, 64, ms(67_200));
    assert_eq!(metrics.snapshot_at(ms(67_300)).first_frame_after_reconnect_ms, None);
    guard.record_connection();
    guard.record_forwarded_at(Direction::Down, 64, ms(67_750));
    let after = metrics.snapshot_at(ms(68_000));
    assert_eq!(after.elapsed_ms, 1_000);
    assert_eq!(after.reconnects_seen, 1);
    assert_eq!(after.first_frame_after_reconnect_ms, Some(750));
}

#[test]
fn delay_percentiles_and_direction_counters_reflect_delivered_chunks_only() {
    let clock = Arc::new(SteppedClock::new(0));
    let gap = GapSchedule::new(30_000, 5_000);
    let profile = fixed_profile(20, 0, Some(gap));
    let (metrics, guard) = attach_gap(Arc::clone(&clock) as Arc<dyn Clock>, Some(gap));

    let mut up = DirectionShaper::new(profile, Direction::Up, 1, Some(gap));
    let mut down = DirectionShaper::new(profile, Direction::Down, 1, Some(gap));

    let up_first = up.schedule_chunk(ms(1_000), 64, true);
    let down_first = down.schedule_chunk(ms(1_000), 96, true);
    let up_second = up.schedule_chunk(ms(31_000), 64, true); // 4_000 ms delay
    let up_third = up.schedule_chunk(ms(32_000), 64, true); // 3_000 ms delay
    let down_second = down.schedule_chunk(ms(31_000), 96, true); // 4_000 ms delay

    for (d, bytes) in [(up_first, 64), (up_second, 64), (up_third, 64)] {
        guard.record_delivered_at(Direction::Up, bytes, d, d.depart_ns);
    }
    for (d, bytes) in [(down_first, 96), (down_second, 96)] {
        guard.record_delivered_at(Direction::Down, bytes, d, d.depart_ns);
    }

    let expected_up = DelayHistogram::new();
    for v in [20, 4_000, 3_000] {
        expected_up.record(v);
    }
    let expected_down = DelayHistogram::new();
    for v in [20, 4_000] {
        expected_down.record(v);
    }

    let snap = metrics.snapshot_at(ms(35_000));
    assert_eq!(snap.up.bytes_forwarded, 192);
    assert_eq!(snap.up.frames_forwarded, 3);
    assert_eq!(snap.up.frames_delayed, 3);
    assert_eq!(
        (snap.up.delay_p50_ms, snap.up.delay_p95_ms, snap.up.delay_max_ms),
        expected_up.percentiles()
    );
    assert_eq!(snap.down.bytes_forwarded, 192);
    assert_eq!(snap.down.frames_forwarded, 2);
    assert_eq!(snap.down.frames_delayed, 2);
    assert_eq!(
        (snap.down.delay_p50_ms, snap.down.delay_p95_ms, snap.down.delay_max_ms),
        expected_down.percentiles()
    );
}

struct EchoServer {
    addr: std::net::SocketAddr,
    stop: Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl EchoServer {
    fn start() -> Self {
        Self::start_with_req_size(64)
    }

    fn start_with_req_size(req_size: usize) -> Self {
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
                            let mut req = vec![0u8; req_size];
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
    wait_until("ex1 up queued", || proxy1.scheduled_chunks() == 1);
    assert_eq!(
        metrics.snapshot().up.frames_delayed,
        0,
        "must not count at scheduling time"
    );
    clock.set_ms(100);
    wait_until("ex1 up delivered and down queued", || {
        metrics.snapshot().up.frames_forwarded == 1 && proxy1.scheduled_chunks() == 2
    });
    assert_eq!(
        metrics.snapshot().down.frames_delayed,
        0,
        "must not count at scheduling time"
    );
    clock.set_ms(200);
    let mut reply = [0u8; 96];
    c1.read_exact(&mut reply).expect("c1 recv 1");
    wait_until("ex1 down delivered", || metrics.snapshot().down.frames_forwarded == 1);

    // Exchange 2 & 3: Conn 1 and Conn 2 both send inside gap 0 [10_000, 15_000).
    clock.set_ms(11_000);
    c1.write_all(&[2u8; 64]).expect("c1 send 2");
    wait_until("ex2 up queued", || proxy1.scheduled_chunks() == 3);
    // Mid-window read at 11 s: 1_000 ms elapsed in [10s, 15s), in progress = true.
    let mid_gap0 = metrics.snapshot();
    assert_eq!(mid_gap0.blackout_count, 1);
    assert_eq!(mid_gap0.blackout_total_ms, 1_000);
    assert!(mid_gap0.blackout_in_progress);
    assert_eq!(mid_gap0.up.frames_delayed, 1);

    clock.set_ms(12_000);
    let mut c2 = TcpStream::connect(proxy1.local_addr()).expect("connect c2");
    c2.set_nodelay(true).expect("nodelay c2");
    wait_until("c2 accepted", || metrics.snapshot().reconnects_seen == 1);
    c2.write_all(&[3u8; 64]).expect("c2 send 1");
    wait_until("ex3 up queued", || proxy1.scheduled_chunks() == 4);

    // Release gap 0 at t = 15_000 ms; both connections forward up at 15_000 and down at 15_100.
    clock.set_ms(15_000);
    wait_until("ex2+3 up delivered and down queued", || {
        metrics.snapshot().up.frames_forwarded == 3 && proxy1.scheduled_chunks() == 6
    });
    clock.set_ms(15_100);
    c1.read_exact(&mut reply).expect("c1 recv 2");
    c2.read_exact(&mut reply).expect("c2 recv 1");
    wait_until("ex2+3 down delivered", || metrics.snapshot().down.frames_forwarded == 3);
}

fn run_step2_phase1(
    upstream_addr: std::net::SocketAddr,
    step2_profile: NetworkProfile,
    clock: &SteppedClock,
    metrics: &Arc<LinkMetrics>,
) -> (LinkProxy, TcpStream) {
    clock.set_ms(20_000);
    let proxy2 =
        LinkProxy::start(ProxyConfig::for_target(upstream_addr, step2_profile).with_metrics(Arc::clone(metrics)))
            .expect("start proxy2");

    // Exchange 4: Conn 3 sends 64 bytes inside step 2's gap [22_000, 24_000) at t = 22_500 ms.
    clock.set_ms(22_500);
    let mut c3 = TcpStream::connect(proxy2.local_addr()).expect("connect c3");
    c3.set_nodelay(true).expect("nodelay c3");
    wait_until("c3 accepted", || metrics.snapshot().reconnects_seen == 2);
    c3.write_all(&[4u8; 64]).expect("c3 send 1");
    wait_until("ex4 up queued", || proxy2.scheduled_chunks() == 1);

    clock.set_ms(24_000);
    wait_until("ex4 up delivered and down queued", || {
        metrics.snapshot().up.frames_forwarded == 4 && proxy2.scheduled_chunks() == 2
    });
    clock.set_ms(24_250);
    let mut reply = [0u8; 96];
    c3.read_exact(&mut reply).expect("c3 recv 1");
    wait_until("all 4 exchanges forwarded", || {
        let s = metrics.snapshot();
        s.up.frames_forwarded == 4 && s.down.frames_forwarded == 4
    });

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
        blackout_in_progress: false,
        reconnects_seen: 2,
        first_frame_after_reconnect_ms: Some(24_000),
    };
    assert_eq!(proxy2.measurements(), expected_phase1);
    (proxy2, c3)
}

fn run_step2_phase2_reset(proxy2: &LinkProxy, c3: &mut TcpStream, clock: &SteppedClock, metrics: &Arc<LinkMetrics>) {
    // Phase 2: Reset at t = 34_500 ms inside step 2's gap [34_000, 36_000).
    clock.set_ms(34_500);
    metrics.reset();
    assert_eq!(
        proxy2.measurements(),
        LinkMeasurements {
            blackout_in_progress: true,
            ..LinkMeasurements::default()
        }
    );

    c3.write_all(&[5u8; 64]).expect("c3 send 2");
    wait_until("post-reset up queued", || proxy2.scheduled_chunks() == 3);
    clock.set_ms(35_000);
    let mid_post_reset = proxy2.measurements();
    assert_eq!(mid_post_reset.elapsed_ms, 500);
    assert_eq!(mid_post_reset.blackout_count, 1);
    assert_eq!(mid_post_reset.blackout_total_ms, 500);
    assert!(mid_post_reset.blackout_in_progress);
    assert_eq!(mid_post_reset.up.frames_forwarded, 0);

    clock.set_ms(36_000);
    wait_until("post-reset up delivered and down queued", || {
        metrics.snapshot().up.frames_forwarded == 1 && proxy2.scheduled_chunks() == 4
    });
    clock.set_ms(36_250);
    let mut reply = [0u8; 96];
    c3.read_exact(&mut reply).expect("c3 recv 2");
    wait_until("post-reset forwarded", || {
        let s = metrics.snapshot();
        s.up.frames_forwarded == 1 && s.down.frames_forwarded == 1
    });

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
        blackout_in_progress: false,
        reconnects_seen: 0,
        first_frame_after_reconnect_ms: None,
    };
    assert_eq!(proxy2.measurements(), expected_phase2);
}

fn run_rate_limited_phase3_script(step2_profile: NetworkProfile, clock: &SteppedClock, metrics: &Arc<LinkMetrics>) {
    // Phase 3: Rate-limited traffic on up (10 kbit/s = 1,250 B/s, 16,384 B burst) using a
    // 12,800-byte request -> 96-byte ack server on the same shared LinkMetrics and clock.
    let batch_len: usize = 12_800;
    let batch_len_u64 = batch_len as u64;
    let burst_server = EchoServer::start_with_req_size(batch_len);
    let mut reply = [0u8; 96];

    clock.set_ms(39_000);
    let proxy3 =
        LinkProxy::start(ProxyConfig::for_target(burst_server.addr, step2_profile).with_metrics(Arc::clone(metrics)))
            .expect("start proxy3");
    let mut c4 = TcpStream::connect(proxy3.local_addr()).expect("connect c4");
    c4.set_nodelay(true).expect("nodelay c4");
    wait_until("c4 accepted", || metrics.snapshot().reconnects_seen == 1);

    c4.write_all(&vec![6u8; batch_len]).expect("c4 batch 1");
    wait_until("batch 1 up queued", || proxy3.scheduled_bytes() == batch_len_u64);
    clock.set_ms(39_250);
    wait_until("batch 1 up delivered", || {
        metrics.snapshot().up.bytes_forwarded == 64 + batch_len_u64
    });
    let up_frames_after_b1 = metrics.snapshot().up.frames_forwarded - 1;
    wait_until("batch 1 ack queued on down", || {
        proxy3.scheduled_chunks() == up_frames_after_b1 + 1
    });
    clock.set_ms(39_500);
    c4.read_exact(&mut reply).expect("c4 recv batch 1 ack");
    wait_until("batch 1 ack delivered", || {
        metrics.snapshot().down.bytes_forwarded == 192
    });

    // Batch 2 at t = 39_500 ms (12,800 B): lands inside gap [46_000, 48_000) -> 48,000 ms.
    let scheduled_before_b2 = proxy3.scheduled_bytes();
    c4.write_all(&vec![7u8; batch_len]).expect("c4 batch 2");
    wait_until("batch 2 up queued", || {
        proxy3.scheduled_bytes() == scheduled_before_b2 + batch_len_u64
    });

    let at_39_5s = proxy3.measurements();
    assert_eq!(at_39_5s.blackout_count, 1);
    assert_eq!(at_39_5s.blackout_total_ms, 1_500);
    assert!(!at_39_5s.blackout_in_progress);
    assert_eq!(at_39_5s.up.bytes_forwarded, 64 + batch_len_u64);

    clock.set_ms(47_000);
    let at_47s = proxy3.measurements();
    assert_eq!(at_47s.blackout_count, 2);
    assert_eq!(at_47s.blackout_total_ms, 2_500);
    assert!(at_47s.blackout_in_progress);

    let expected_up_bytes = 64 + 2 * batch_len_u64;
    clock.set_ms(48_000);
    wait_until("batch 2 up delivered", || {
        metrics.snapshot().up.bytes_forwarded == expected_up_bytes
    });
    let up_frames_after_b2 = metrics.snapshot().up.frames_forwarded - 1;
    wait_until("batch 2 ack queued on down", || {
        proxy3.scheduled_chunks() == up_frames_after_b2 + 2
    });
    clock.set_ms(48_250);
    c4.read_exact(&mut reply).expect("c4 recv batch 2 ack");
    wait_until("batch 2 ack delivered", || {
        metrics.snapshot().down.bytes_forwarded == 288
    });

    clock.set_ms(49_000);
    let at_49s = proxy3.measurements();
    assert_eq!(at_49s.elapsed_ms, 14_500);
    assert_eq!(at_49s.blackout_count, 2);
    assert_eq!(at_49s.blackout_total_ms, 3_500);
    assert!(!at_49s.blackout_in_progress);
    assert_eq!(at_49s.up.bytes_forwarded, expected_up_bytes);
    assert_eq!(at_49s.down.bytes_forwarded, 288);
    assert_eq!(at_49s.reconnects_seen, 1);
    assert_eq!(at_49s.first_frame_after_reconnect_ms, Some(4_750));
    assert!(
        at_49s.up.delay_max_ms >= 8_500,
        "rate-limited batch pushed past [46s, 48s) must have >= 8.5s delay, got {}",
        at_49s.up.delay_max_ms
    );
}

#[test]
fn end_to_end_scripted_stream_through_real_proxy_matches_independent_calculation() {
    let server = EchoServer::start();
    let clock = Arc::new(SteppedClock::new(0));
    let metrics = Arc::new(LinkMetrics::with_clock(Arc::clone(&clock) as Arc<dyn Clock>));

    run_step1_script(server.addr, &clock, &metrics);

    let mut step2_profile = fixed_profile(50, 1_000, Some(GapSchedule::new(10_000, 2_000)));
    step2_profile.rate_up_kbit = Some(10);
    let (proxy2, mut c3) = run_step2_phase1(server.addr, step2_profile, &clock, &metrics);
    run_step2_phase2_reset(&proxy2, &mut c3, &clock, &metrics);
    drop(c3);
    drop(proxy2);
    run_rate_limited_phase3_script(step2_profile, &clock, &metrics);
}
