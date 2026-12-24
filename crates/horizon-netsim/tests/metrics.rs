//! Per-counter invariant tests, clock-based blackout property tests, and an end-to-end
//! deterministic real-proxy test (including a rate-limited direction) for `LinkMetrics`.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use horizon_netsim::{
    ChunkDecision, Clock, DelayHistogram, Direction, DirectionMeasurement, GapSchedule, GapWindow, LinkMeasurements,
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

fn fixed_profile(delay_ms: u64, gap: Option<GapSchedule>) -> NetworkProfile {
    NetworkProfile {
        name: ProfileName::Clean,
        delay_ms,
        jitter_ms: 0,
        loss_permille: 0,
        rate_down_kbit: None,
        rate_up_kbit: None,
        gap,
    }
}

/// Data that waited from `sent_ms` to `arrival_ms`.
const fn arrival(sent_ms: u64, arrival_ms: u64) -> ChunkDecision {
    ChunkDecision {
        depart_ns: ms(arrival_ms),
        applied_delay_ms: arrival_ms - sent_ms,
        stalled: false,
        entered_new_gap: false,
        gap_window: None,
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
fn a_decision_about_a_future_gap_never_drops_an_earlier_window_or_counts_the_future() {
    // Reported case: gap 0 is [30 s, 35 s), gap 1 is [65 s, 70 s).
    // Data of the up direction from t = 29 s arrives after gap 1, before the down direction sees gap 0.
    let gap = GapSchedule::new(30_000, 5_000);
    let clock = Arc::new(SteppedClock::new(0));
    let (metrics, guard) = attach_gap(Arc::clone(&clock) as Arc<dyn Clock>, Some(gap));
    let up = ChunkDecision {
        entered_new_gap: true,
        gap_window: Some(GapWindow {
            start_ns: ms(65_000),
            end_ns: ms(70_000),
        }),
        ..arrival(29_000, 70_000)
    };

    // At t = 29 s, NO blackout has elapsed yet and nothing has been delivered yet.
    let at_29s = metrics.snapshot_at(ms(29_000));
    assert_eq!(at_29s.blackout_count, 0);
    assert_eq!(at_29s.blackout_total_ms, 0);
    assert!(!at_29s.blackout_in_progress);
    assert_eq!(at_29s.up.frames_delayed, 0);
    assert_eq!(at_29s.up.frames_forwarded, 0);

    // Down sees [30 s, 35 s) at t = 31 s and delivers at t = 35 s.
    guard.record_delivered_at(Direction::Down, 64, arrival(31_000, 35_000), ms(35_000));

    let at_35s = metrics.snapshot_at(ms(35_000));
    assert_eq!(at_35s.blackout_count, 1);
    assert_eq!(at_35s.blackout_total_ms, 5_000);
    assert!(!at_35s.blackout_in_progress);

    guard.record_delivered_at(Direction::Up, 16_384, up, up.depart_ns);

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

    let connections = rng.next_bounded(6);
    for _ in 0..connections {
        g_traffic.record_connection();
    }
    let mut epoch_ms = 0u64;
    if rng.next_bounded(2) == 0 {
        let reset_ms = rng.next_bounded(horizon_ms);
        assert_random_reads(rng, &segments, &m_traffic, &m_idle, epoch_ms, reset_ms, 5, trial);
        m_traffic.reset_at(ms(reset_ms));
        m_idle.reset_at(ms(reset_ms));
        epoch_ms = reset_ms;
    }

    if connections > 0 {
        for _ in 0..rng.next_bounded(40) {
            let direction = [Direction::Up, Direction::Down][usize::from(rng.next_bounded(2) == 0)];
            let sent_ms = epoch_ms + rng.next_bounded(horizon_ms.saturating_sub(epoch_ms).max(1));
            let decision = arrival(sent_ms, sent_ms + rng.next_bounded(5_000));
            let bytes = 64 + rng.next_bounded(16_384);
            g_traffic.record_delivered_at(direction, bytes, decision, decision.depart_ns);
        }
    }

    assert_random_reads(rng, &segments, &m_traffic, &m_idle, epoch_ms, horizon_ms, 10, trial);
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

    // 200 ms fixed delay: the connection setup takes 400 ms, then the data arrives 200 ms later.
    let profile = fixed_profile(200, None);
    let proxy = LinkProxy::start(ProxyConfig::for_target(server.addr, profile).with_metrics(Arc::clone(&metrics)))
        .expect("start proxy");

    let mut client = TcpStream::connect(proxy.local_addr()).expect("connect");
    client.set_nodelay(true).expect("nodelay");
    client.write_all(&[0xABu8; 64]).expect("send");

    // Wait until the proxy reader has the chunk at t = 0, which arrives at 600 ms.
    wait_until("chunk scheduled", || proxy.scheduled_chunks() == 1);

    // At t = 0 (and t = 599 ms), the chunk is queued in flight: ZERO traffic counters may have moved.
    clock.set_ms(599);
    std::thread::sleep(Duration::from_millis(5));
    let in_flight = metrics.snapshot();
    assert_eq!(in_flight.up, DirectionMeasurement::default());
    assert_eq!(in_flight.down, DirectionMeasurement::default());
    assert_eq!(in_flight.first_frame_after_reconnect_ms, None);
    assert_eq!(proxy.stats().bytes_up, 0);

    // Advance to t = 600 ms -> up chunk delivers!
    clock.set_ms(600);
    wait_until("up chunk delivered", || metrics.snapshot().up.frames_forwarded == 1);
    let after_up = metrics.snapshot();
    assert_eq!(after_up.up.bytes_forwarded, 64);
    assert_eq!(after_up.up.frames_forwarded, 1);
    assert_eq!(after_up.up.frames_delayed, 1);
    assert_eq!(after_up.up.delay_max_ms, 600);
    assert_eq!(after_up.first_frame_after_reconnect_ms, Some(600));

    // The echo reply starts at t = 600 ms and arrives at 800 ms. Shut down the proxy before: the undelivered down chunk must NEVER be counted.
    wait_until("down chunk scheduled", || proxy.scheduled_chunks() == 2);
    assert_eq!(metrics.snapshot().down, DirectionMeasurement::default());
    proxy.shutdown();
    clock.set_ms(2_000);
    std::thread::sleep(Duration::from_millis(10));
    assert_eq!(metrics.snapshot().down, DirectionMeasurement::default());
    assert_eq!(proxy.stats().bytes_down, 0);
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
    let (metrics, guard) = attach_gap(Arc::clone(&clock) as Arc<dyn Clock>, Some(gap));

    for (sent_ms, arrival_ms) in [(1_000, 1_020), (31_000, 35_000), (32_000, 35_000)] {
        guard.record_delivered_at(Direction::Up, 64, arrival(sent_ms, arrival_ms), ms(arrival_ms));
    }
    for (sent_ms, arrival_ms) in [(1_000, 1_020), (31_000, 35_000)] {
        guard.record_delivered_at(Direction::Down, 96, arrival(sent_ms, arrival_ms), ms(arrival_ms));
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

/// A client that sends requests of 64 bytes to an [`EchoServer`] through a proxy.
struct Client<'a> {
    socket: TcpStream,
    proxy: &'a LinkProxy,
}

impl<'a> Client<'a> {
    fn connect(proxy: &'a LinkProxy) -> Self {
        let socket = TcpStream::connect(proxy.local_addr()).expect("connect");
        socket.set_nodelay(true).expect("nodelay");
        Self { socket, proxy }
    }

    fn send(&mut self) {
        let queued = self.proxy.scheduled_chunks();
        self.socket.write_all(&[1; 64]).expect("send");
        wait_until("the proxy has the request", || {
            self.proxy.scheduled_chunks() == queued + 1
        });
    }

    /// Steps the clock to the arrival of the request and then to the arrival of its answer.
    fn exchange(&mut self, clock: &SteppedClock, request_ms: u64, answer_ms: u64) {
        let queued = self.proxy.scheduled_chunks();
        let before = self.proxy.measurements();
        clock.set_ms(request_ms - 1);
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(self.proxy.measurements().up, before.up, "early at {request_ms} ms");
        clock.set_ms(request_ms);
        wait_until("the proxy has the answer", || {
            self.proxy.scheduled_chunks() == queued + 1
        });
        clock.set_ms(answer_ms);
        self.socket.read_exact(&mut [0; 96]).expect("answer");
        wait_until("the answer counts", || {
            self.proxy.measurements().down.frames_forwarded == before.down.frames_forwarded + 1
        });
    }
}

fn counters(frames: u64, bytes: u64, delays_ms: &[u64]) -> DirectionMeasurement {
    let delays = DelayHistogram::new();
    for delay_ms in delays_ms {
        delays.record(*delay_ms);
    }
    let (delay_p50_ms, delay_p95_ms, delay_max_ms) = delays.percentiles();
    DirectionMeasurement {
        bytes_forwarded: frames * bytes,
        frames_forwarded: frames,
        frames_dropped_by_loss: 0,
        frames_delayed: frames,
        delay_p50_ms,
        delay_p95_ms,
        delay_max_ms,
    }
}

#[test]
fn a_script_through_two_proxies_gives_the_calculated_measurements() {
    let server = EchoServer::start();
    let clock = Arc::new(SteppedClock::new(0));
    let metrics = Arc::new(LinkMetrics::with_clock(Arc::clone(&clock) as Arc<dyn Clock>));
    let start = |profile| {
        LinkProxy::start(ProxyConfig::for_target(server.addr, profile).with_metrics(Arc::clone(&metrics)))
            .expect("start proxy")
    };

    // The first link is down from 10 to 15 s and from 25 to 30 s. It sends again after 400 ms.
    let proxy = start(fixed_profile(100, Some(GapSchedule::new(10_000, 5_000))));
    let mut first = Client::connect(&proxy);
    first.send();
    first.exchange(&clock, 300, 400);

    // The request tries at 11.0, 11.4, 12.2, 13.8 and 17.0 s.
    clock.set_ms(11_000);
    first.send();
    let in_gap = metrics.snapshot();
    assert_eq!((in_gap.blackout_count, in_gap.blackout_total_ms), (1, 1_000));
    assert!(in_gap.blackout_in_progress);
    // The setup of another connection tries at 12, 13, 14 and 15 s.
    clock.set_ms(12_000);
    let mut second = Client::connect(&proxy);
    second.send();
    second.exchange(&clock, 15_300, 15_400);
    first.exchange(&clock, 17_100, 17_200);
    clock.set_ms(20_000);
    assert_eq!(
        proxy.measurements(),
        LinkMeasurements {
            elapsed_ms: 20_000,
            up: counters(3, 64, &[300, 3_300, 6_100]),
            down: counters(3, 96, &[100, 100, 100]),
            blackout_count: 1,
            blackout_total_ms: 5_000,
            blackout_in_progress: false,
            reconnects_seen: 1,
            first_frame_after_reconnect_ms: Some(15_300),
        }
    );
    drop((first, second));
    drop(proxy);

    // The second link sends again after 300 ms.
    let proxy = start(fixed_profile(50, Some(GapSchedule::new(10_000, 5_000))));
    let mut third = Client::connect(&proxy);
    third.send();
    third.exchange(&clock, 20_150, 20_200);
    assert_eq!(proxy.measurements().reconnects_seen, 2);

    // A reset in the gap starts a new measurement. The request tries at 26.0, 26.3, 26.9, 28.1
    // and 30.5 s.
    clock.set_ms(26_000);
    metrics.reset();
    assert_eq!(
        proxy.measurements(),
        LinkMeasurements {
            blackout_in_progress: true,
            ..LinkMeasurements::default()
        }
    );
    third.send();
    third.exchange(&clock, 30_550, 30_600);
    assert_eq!(
        proxy.measurements(),
        LinkMeasurements {
            elapsed_ms: 4_600,
            up: counters(1, 64, &[4_550]),
            down: counters(1, 96, &[50]),
            blackout_count: 1,
            blackout_total_ms: 4_000,
            ..LinkMeasurements::default()
        }
    );
}
