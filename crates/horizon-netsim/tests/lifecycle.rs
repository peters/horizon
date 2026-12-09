//! Lifecycle ownership tests for `LinkMetrics`, `LinkMetricsGuard`, and `LinkProxy`.
//!
//! Covers proxy restart/replacement on a shared collector, concurrent-owner rejection,
//! stop-then-status reads, schedule replacement mid-step, reset during an open manual
//! blackout, and a seeded property test over random lifecycle sequences.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use horizon_netsim::{
    Clock, Direction, GapSchedule, LinkMetrics, LinkMetricsGuard, LinkProxy, LinkStateSnapshot, NetSimError,
    NetworkProfile, ProfileName, ProxyConfig, SeededRng,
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

struct EchoServer {
    addr: std::net::SocketAddr,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl EchoServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind upstream");
        let addr = listener.local_addr().expect("upstream addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            let mut workers = Vec::new();
            while !stop_flag.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_nodelay(true);
                        workers.push(std::thread::spawn(move || {
                            let mut buf = [0u8; 64];
                            while stream.read_exact(&mut buf).is_ok() {
                                if stream.write_all(&buf).is_err() || stream.flush().is_err() {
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

#[test]
fn manual_blackout_closes_on_proxy_shutdown_and_does_not_leak_to_replacement_proxy() {
    let server = EchoServer::start();
    let clock = Arc::new(SteppedClock::new(0));
    let metrics = Arc::new(LinkMetrics::with_clock(Arc::clone(&clock) as Arc<dyn Clock>));

    let proxy_a = LinkProxy::start(
        ProxyConfig::for_target(server.addr, fixed_profile(0, None)).with_metrics(Arc::clone(&metrics)),
    )
    .expect("start proxy A");
    assert!(metrics.is_attached());

    // Open manual blackout on proxy A at t = 1 s, then shut down A at t = 4 s while still open.
    clock.set_ms(1_000);
    proxy_a.set_blackout(true);
    clock.set_ms(3_000);
    let during_a = metrics.snapshot();
    assert_eq!(during_a.blackout_count, 1);
    assert_eq!(during_a.blackout_total_ms, 2_000);
    assert!(during_a.blackout_in_progress);

    clock.set_ms(4_000);
    proxy_a.shutdown();
    assert!(!metrics.is_attached());

    // Immediately after shutdown, manual blackout is closed at t = 4 s and does not grow while detached.
    let at_4s = metrics.snapshot();
    assert_eq!(at_4s.blackout_count, 1);
    assert_eq!(at_4s.blackout_total_ms, 3_000);
    assert!(!at_4s.blackout_in_progress);

    clock.set_ms(10_000);
    let while_detached = metrics.snapshot();
    assert_eq!(while_detached.blackout_count, 1);
    assert_eq!(while_detached.blackout_total_ms, 3_000);
    assert!(!while_detached.blackout_in_progress);

    // Replace with proxy B on the same collector; B forwards traffic and blackout stays closed.
    let proxy_b = LinkProxy::start(
        ProxyConfig::for_target(server.addr, fixed_profile(0, None)).with_metrics(Arc::clone(&metrics)),
    )
    .expect("start proxy B");
    assert!(metrics.is_attached());

    let mut client = TcpStream::connect(proxy_b.local_addr()).expect("connect B");
    client.set_nodelay(true).expect("nodelay");
    client.write_all(&[0x42u8; 64]).expect("write");
    let mut reply = [0u8; 64];
    client.read_exact(&mut reply).expect("read");
    assert_eq!(reply, [0x42u8; 64]);
    wait_until("B delivered", || metrics.snapshot().down.bytes_forwarded == 64);

    clock.set_ms(15_000);
    let during_b = proxy_b.measurements();
    assert_eq!(during_b.blackout_count, 1);
    assert_eq!(during_b.blackout_total_ms, 3_000);
    assert!(!during_b.blackout_in_progress);
    assert_eq!(during_b.up.bytes_forwarded, 64);
    assert_eq!(during_b.down.bytes_forwarded, 64);

    drop(client);
    drop(proxy_b);
    assert!(!metrics.is_attached());
}

#[test]
fn two_live_proxies_on_one_collector_is_forbidden_with_typed_error() {
    let server = EchoServer::start();
    let clock = Arc::new(SteppedClock::new(0));
    let metrics = Arc::new(LinkMetrics::with_clock(Arc::clone(&clock) as Arc<dyn Clock>));

    let proxy_a = LinkProxy::start(
        ProxyConfig::for_target(server.addr, fixed_profile(0, None)).with_metrics(Arc::clone(&metrics)),
    )
    .expect("start proxy A");

    let err = LinkProxy::start(
        ProxyConfig::for_target(server.addr, fixed_profile(0, None)).with_metrics(Arc::clone(&metrics)),
    )
    .err()
    .expect("second live proxy on same collector must fail");
    assert!(
        matches!(err, NetSimError::MetricsAlreadyAttached),
        "expected MetricsAlreadyAttached, got {err:?}"
    );
    assert!(metrics.is_attached());

    // Dropping proxy A detaches automatically so proxy B can attach cleanly.
    drop(proxy_a);
    assert!(!metrics.is_attached());

    let proxy_b = LinkProxy::start(
        ProxyConfig::for_target(server.addr, fixed_profile(0, None)).with_metrics(Arc::clone(&metrics)),
    )
    .expect("start proxy B after drop of A");
    assert!(metrics.is_attached());
    drop(proxy_b);
    assert!(!metrics.is_attached());
}

#[test]
fn stop_then_status_read_closes_all_intervals_and_zeros_levels() {
    let clock = Arc::new(SteppedClock::new(0));
    let metrics = Arc::new(LinkMetrics::with_clock(Arc::clone(&clock) as Arc<dyn Clock>));
    let gap = GapSchedule::new(10_000, 5_000); // [10s, 15s), [25s, 30s)

    let guard_a = metrics
        .attach_at(
            LinkStateSnapshot {
                gap: Some(gap),
                manual_blackout: false,
                awaiting_first_frame: false,
            },
            ms(0),
        )
        .expect("attach A");
    // Arm awaiting_first_frame via an accepted connection that never receives a frame.
    guard_a.record_connection();
    assert!(metrics.snapshot_at(ms(12_000)).blackout_in_progress);
    assert_eq!(metrics.snapshot_at(ms(12_000)).blackout_total_ms, 2_000);

    // Stop (detach) mid-gap at t = 12 s.
    guard_a.detach_at(ms(12_000));
    assert!(!metrics.is_attached());

    // Status reads after stop see blackout_in_progress == false and frozen totals.
    for read_ms in [12_000, 14_000, 27_000, 40_000] {
        let s = metrics.snapshot_at(ms(read_ms));
        assert!(!s.blackout_in_progress, "detached read at {read_ms}ms");
        assert_eq!(s.blackout_count, 1, "detached read at {read_ms}ms");
        assert_eq!(s.blackout_total_ms, 2_000, "detached read at {read_ms}ms");
    }

    // Stale guard calls after detach must be no-ops.
    guard_a.set_manual_blackout_at(true, ms(15_000));
    guard_a.set_gap_schedule_at(Some(gap), ms(15_000));
    guard_a.record_forwarded_at(Direction::Up, 128, ms(16_000));
    let after_stale = metrics.snapshot_at(ms(20_000));
    assert!(!after_stale.blackout_in_progress);
    assert_eq!(after_stale.up.bytes_forwarded, 0);
    assert_eq!(after_stale.first_frame_after_reconnect_ms, None);

    // Attach owner B with awaiting_first_frame == false; delivering a frame without a new
    // connection must not pick up A's cleared awaiting_first_frame level.
    let guard_b = metrics
        .attach_at(
            LinkStateSnapshot {
                gap: None,
                manual_blackout: false,
                awaiting_first_frame: false,
            },
            ms(20_000),
        )
        .expect("attach B");
    guard_b.record_forwarded_at(Direction::Up, 64, ms(21_000));
    let snap_b = metrics.snapshot_at(ms(21_000));
    assert_eq!(snap_b.up.bytes_forwarded, 64);
    assert_eq!(snap_b.first_frame_after_reconnect_ms, None);
    assert!(!snap_b.blackout_in_progress);
}

#[test]
fn schedule_replaced_while_step_in_progress_updates_blackout_across_owner_replacement() {
    let clock = Arc::new(SteppedClock::new(0));
    let metrics = Arc::new(LinkMetrics::with_clock(Arc::clone(&clock) as Arc<dyn Clock>));

    // Step 1: 30s open / 5s gap -> [30s, 35s).
    let step1 = metrics
        .attach_at(
            LinkStateSnapshot {
                gap: Some(GapSchedule::new(30_000, 5_000)),
                manual_blackout: false,
                awaiting_first_frame: false,
            },
            ms(0),
        )
        .expect("attach step 1");
    let mid_step1 = metrics.snapshot_at(ms(32_000));
    assert_eq!(
        (
            mid_step1.blackout_count,
            mid_step1.blackout_total_ms,
            mid_step1.blackout_in_progress
        ),
        (1, 2_000, true)
    );

    // Replace step 1 mid-blackout at t = 32 s with step 2 (Clean, no gaps).
    step1.detach_at(ms(32_000));
    let step2 = metrics
        .attach_at(
            LinkStateSnapshot {
                gap: None,
                manual_blackout: false,
                awaiting_first_frame: false,
            },
            ms(32_000),
        )
        .expect("attach step 2");

    let right_after = metrics.snapshot_at(ms(32_000));
    assert_eq!(
        (
            right_after.blackout_count,
            right_after.blackout_total_ms,
            right_after.blackout_in_progress
        ),
        (1, 2_000, false)
    );
    let later = metrics.snapshot_at(ms(40_000));
    assert_eq!(
        (
            later.blackout_count,
            later.blackout_total_ms,
            later.blackout_in_progress
        ),
        (1, 2_000, false)
    );

    // Replace step 2 in-place with a new gap schedule (10s/2s -> [46s, 48s)).
    step2.set_gap_schedule_at(Some(GapSchedule::new(10_000, 2_000)), ms(40_000));
    let in_new_gap = metrics.snapshot_at(ms(47_000));
    assert_eq!(
        (
            in_new_gap.blackout_count,
            in_new_gap.blackout_total_ms,
            in_new_gap.blackout_in_progress
        ),
        (2, 3_000, true)
    );
}

#[test]
fn reset_while_manual_blackout_is_open_restarts_interval_at_reset_time_and_stays_in_progress() {
    let server = EchoServer::start();
    let clock = Arc::new(SteppedClock::new(0));
    let metrics = Arc::new(LinkMetrics::with_clock(Arc::clone(&clock) as Arc<dyn Clock>));

    let proxy = LinkProxy::start(
        ProxyConfig::for_target(server.addr, fixed_profile(0, None)).with_metrics(Arc::clone(&metrics)),
    )
    .expect("start proxy");

    clock.set_ms(2_000);
    proxy.set_blackout(true);
    clock.set_ms(5_000);
    let before_reset = proxy.measurements();
    assert_eq!(before_reset.blackout_count, 1);
    assert_eq!(before_reset.blackout_total_ms, 3_000);
    assert!(before_reset.blackout_in_progress);

    // Reset at t = 5 s while manual blackout is open: restarts at 5 s and stays in progress.
    metrics.reset();
    let at_reset = proxy.measurements();
    assert_eq!(at_reset.elapsed_ms, 0);
    assert_eq!(at_reset.blackout_count, 0);
    assert_eq!(at_reset.blackout_total_ms, 0);
    assert!(at_reset.blackout_in_progress);

    clock.set_ms(7_500);
    let mid_post_reset = proxy.measurements();
    assert_eq!(mid_post_reset.elapsed_ms, 2_500);
    assert_eq!(mid_post_reset.blackout_count, 1);
    assert_eq!(mid_post_reset.blackout_total_ms, 2_500);
    assert!(mid_post_reset.blackout_in_progress);

    clock.set_ms(8_000);
    proxy.set_blackout(false);
    clock.set_ms(12_000);
    let after_end = proxy.measurements();
    assert_eq!(after_end.elapsed_ms, 7_000);
    assert_eq!(after_end.blackout_count, 1);
    assert_eq!(after_end.blackout_total_ms, 3_000);
    assert!(!after_end.blackout_in_progress);

    // Shut down and reset while detached: stays not in progress with zero totals.
    proxy.shutdown();
    clock.set_ms(15_000);
    metrics.reset();
    clock.set_ms(18_000);
    let detached_after_reset = metrics.snapshot();
    assert_eq!(detached_after_reset.elapsed_ms, 3_000);
    assert_eq!(detached_after_reset.blackout_count, 0);
    assert_eq!(detached_after_reset.blackout_total_ms, 0);
    assert!(!detached_after_reset.blackout_in_progress);
}

fn is_in_gap_ms(gap: Option<GapSchedule>, t_ms: u64) -> bool {
    let Some(g) = gap else {
        return false;
    };
    if g.interval_ms == 0 || g.duration_ms == 0 {
        return false;
    }
    let cycle = g.interval_ms + g.duration_ms;
    (t_ms % cycle) >= g.interval_ms
}

fn random_gap(rng: &mut SeededRng) -> Option<GapSchedule> {
    if rng.next_bounded(3) == 0 {
        None
    } else {
        let interval_ms = 100 + rng.next_bounded(600);
        let duration_ms = 50 + rng.next_bounded(350);
        Some(GapSchedule::new(interval_ms, duration_ms))
    }
}

struct LifecycleOracle {
    epoch_ms: u64,
    last_ms: u64,
    owner_live: bool,
    gap: Option<GapSchedule>,
    manual_blackout: bool,
    blackout_by_ms: Vec<bool>,
}

impl LifecycleOracle {
    fn new() -> Self {
        Self {
            epoch_ms: 0,
            last_ms: 0,
            owner_live: false,
            gap: None,
            manual_blackout: false,
            blackout_by_ms: Vec::new(),
        }
    }

    fn advance_to(&mut self, now_ms: u64) {
        assert!(now_ms >= self.last_ms, "oracle time must be monotonic");
        for t in self.last_ms..now_ms {
            let in_blackout = self.owner_live && (self.manual_blackout || is_in_gap_ms(self.gap, t));
            self.blackout_by_ms.push(in_blackout);
        }
        self.last_ms = now_ms;
    }

    fn expected_at(&self, now_ms: u64) -> (u64, u64, bool) {
        assert_eq!(now_ms, self.last_ms);
        let in_progress = self.owner_live && (self.manual_blackout || is_in_gap_ms(self.gap, now_ms));
        if now_ms <= self.epoch_ms {
            return (0, 0, in_progress);
        }
        let mut count = 0u64;
        let mut total_ms = 0u64;
        let mut prev = false;
        let start = usize::try_from(self.epoch_ms).expect("epoch fits usize");
        let end = usize::try_from(now_ms).expect("now fits usize");
        for &cur in &self.blackout_by_ms[start..end] {
            if cur {
                total_ms += 1;
                if !prev {
                    count += 1;
                }
            }
            prev = cur;
        }
        (count, total_ms, in_progress)
    }
}

fn check_oracle(metrics: &LinkMetrics, oracle: &LifecycleOracle, now_ms: u64, trial: u64, step: usize) {
    let snap = metrics.snapshot_at(ms(now_ms));
    let expected = oracle.expected_at(now_ms);
    assert_eq!(
        (snap.blackout_count, snap.blackout_total_ms, snap.blackout_in_progress),
        expected,
        "trial {trial} step {step} at {now_ms}ms (epoch {}ms, live={}, manual={}, gap={:?})",
        oracle.epoch_ms,
        oracle.owner_live,
        oracle.manual_blackout,
        oracle.gap
    );
    assert_eq!(snap.elapsed_ms, now_ms.saturating_sub(oracle.epoch_ms));
    assert_eq!(metrics.is_attached(), oracle.owner_live);
}

fn apply_random_lifecycle_op(
    rng: &mut SeededRng,
    metrics: &Arc<LinkMetrics>,
    guard: &mut Option<LinkMetricsGuard>,
    oracle: &mut LifecycleOracle,
    now_ms: u64,
) {
    match rng.next_bounded(9) {
        // Start (attach) when detached, or verify second attach fails when already attached.
        0 | 1 => {
            let gap = random_gap(rng);
            let manual_blackout = rng.next_bounded(3) == 0;
            let snap = LinkStateSnapshot {
                gap,
                manual_blackout,
                awaiting_first_frame: false,
            };
            if guard.is_none() {
                *guard = Some(metrics.attach_at(snap, ms(now_ms)).expect("attach when detached"));
                oracle.owner_live = true;
                oracle.gap = gap;
                oracle.manual_blackout = manual_blackout;
            } else {
                let err = metrics
                    .attach_at(snap, ms(now_ms))
                    .expect_err("double attach must fail");
                assert!(matches!(err, NetSimError::MetricsAlreadyAttached));
            }
        }
        // Stop (detach) when attached.
        2 => {
            if let Some(g) = guard.take() {
                g.detach_at(ms(now_ms));
                oracle.owner_live = false;
                oracle.gap = None;
                oracle.manual_blackout = false;
            }
        }
        // Replace: detach old owner and immediately attach a new owner at the same timestamp.
        3 => {
            if let Some(g) = guard.take() {
                g.detach_at(ms(now_ms));
            }
            let gap = random_gap(rng);
            let manual_blackout = rng.next_bounded(3) == 0;
            *guard = Some(
                metrics
                    .attach_at(
                        LinkStateSnapshot {
                            gap,
                            manual_blackout,
                            awaiting_first_frame: false,
                        },
                        ms(now_ms),
                    )
                    .expect("replace attach"),
            );
            oracle.owner_live = true;
            oracle.gap = gap;
            oracle.manual_blackout = manual_blackout;
        }
        // Manual blackout toggle when attached.
        4 | 5 => {
            if let Some(g) = guard.as_ref() {
                let active = rng.next_bounded(2) == 0;
                g.set_manual_blackout_at(active, ms(now_ms));
                oracle.manual_blackout = active;
            }
        }
        // Schedule set when attached.
        6 => {
            if let Some(g) = guard.as_ref() {
                let gap = random_gap(rng);
                g.set_gap_schedule_at(gap, ms(now_ms));
                oracle.gap = gap;
            }
        }
        // Reset at current timestamp (works whether attached or detached, manual blackout open or closed).
        7 => {
            metrics.reset_at(ms(now_ms));
            oracle.epoch_ms = now_ms;
        }
        // Traffic event when attached: must never perturb blackout totals or in_progress.
        _ => {
            if let Some(g) = guard.as_ref() {
                if rng.next_bounded(3) == 0 {
                    g.record_connection();
                }
                let dir = if rng.next_bounded(2) == 0 {
                    Direction::Up
                } else {
                    Direction::Down
                };
                g.record_forwarded_at(dir, 64 + rng.next_bounded(4096), ms(now_ms));
            }
        }
    }
}

fn run_lifecycle_property_trial(rng: &mut SeededRng, trial: u64) {
    let clock = Arc::new(SteppedClock::new(0));
    let metrics = Arc::new(LinkMetrics::with_clock(Arc::clone(&clock) as Arc<dyn Clock>));
    let mut guard: Option<LinkMetricsGuard> = None;
    let mut oracle = LifecycleOracle::new();
    let mut now_ms = 0u64;

    check_oracle(&metrics, &oracle, now_ms, trial, 0);

    for step in 1..=60 {
        now_ms += rng.next_bounded(400);
        clock.set_ms(now_ms);
        oracle.advance_to(now_ms);

        check_oracle(&metrics, &oracle, now_ms, trial, step);
        apply_random_lifecycle_op(rng, &metrics, &mut guard, &mut oracle, now_ms);
        check_oracle(&metrics, &oracle, now_ms, trial, step);
    }

    // Final drop-based detach check.
    now_ms += 250;
    clock.set_ms(now_ms);
    oracle.advance_to(now_ms);
    drop(guard);
    oracle.owner_live = false;
    oracle.gap = None;
    oracle.manual_blackout = false;
    check_oracle(&metrics, &oracle, now_ms, trial, 999);
}

#[test]
fn property_random_lifecycle_sequences_match_closed_form_owner_oracle() {
    let mut rng = SeededRng::new(0x11FE_C1C1_E000_0003);
    for trial in 0..100u64 {
        run_lifecycle_property_trial(&mut rng, trial);
    }
}
