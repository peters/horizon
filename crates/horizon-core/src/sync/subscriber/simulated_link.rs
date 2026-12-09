//! In-process simulated network link state and per-session proxy setup for `SyncSubscriber`.
//!
//! State is kept in memory only and never persisted to disk, so a restart always
//! starts with a direct hub connection.

use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_netsim::{
    CustomLinkParams, DEFAULT_SEED, LinkMeasurements, LinkMetrics, LinkProxy, LinkSpec, ProfileName, ProxyConfig,
};
use url::Url;

use super::SyncSubscriber;
use crate::sync::PubResult;

impl SyncSubscriber {
    /// Enable, change, or clear the in-process simulated link without blocking the UI thread.
    pub fn set_simulated_link(&self, link: Option<SimulatedLinkRequest>) {
        let mut st = self.0.lock();
        if st.simulated_link.set(link, Instant::now()) {
            st.retry_requested = true;
            self.0.wake(st);
        }
    }

    /// Stop the in-process simulated link and return its final measurement snapshot, if active.
    #[must_use]
    pub fn stop_simulated_link(&self) -> Option<LinkMeasurements> {
        let mut st = self.0.lock();
        let (changed, measurements) = st.simulated_link.stop_with_measurements(Instant::now());
        if changed {
            st.retry_requested = true;
            self.0.wake(st);
        }
        measurements
    }

    /// Return the active in-process simulated link status without scanning measurement histograms.
    #[must_use]
    pub fn simulated_link(&self) -> Option<SimulatedLinkStatus> {
        self.0.lock().simulated_link.status(Instant::now())
    }

    /// Return the active in-process simulated link status together with its atomic measurement snapshot.
    #[must_use]
    pub fn simulated_link_report(&self) -> Option<(SimulatedLinkStatus, LinkMeasurements)> {
        self.0.lock().simulated_link.report(Instant::now())
    }

    /// Zero the active simulated link measurement counters and return the reset snapshot.
    #[must_use]
    pub fn reset_simulated_link_measurements(&self) -> Option<(SimulatedLinkStatus, LinkMeasurements)> {
        self.0.lock().simulated_link.reset_measurements(Instant::now())
    }
}

/// Maximum number of steps allowed in a simulated link schedule.
pub const MAX_SCHEDULE_STEPS: usize = 16;

/// One step in a simulated link schedule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScheduleStep {
    /// Network impairment specification for this step.
    pub spec: LinkSpec,
    /// Duration of this step (at least 1 second).
    pub duration: Duration,
}

/// Request to route the away subscriber connection through an in-process simulated link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SimulatedLinkRequest {
    /// Ordered steps to execute (1 step for a single profile/custom run, 1..=16 for a schedule).
    pub steps: Vec<ScheduleStep>,
    /// Whether this request was created as an explicit multi-step or single-step schedule.
    pub scheduled: bool,
    /// Deterministic PRNG seed for jitter and loss-stall decisions.
    pub seed: u64,
}

impl SimulatedLinkRequest {
    /// Default active duration when a caller does not override it (1 hour).
    pub const DEFAULT_DURATION: Duration = Duration::from_hours(1);
    /// Minimum allowed active duration (1 minute).
    pub const MIN_DURATION: Duration = Duration::from_mins(1);
    /// Maximum allowed active duration (8 hours).
    pub const MAX_DURATION: Duration = Duration::from_hours(8);

    /// Creates a request for a canonical profile using [`Self::DEFAULT_DURATION`] and [`DEFAULT_SEED`].
    #[must_use]
    pub fn new(profile: ProfileName) -> Self {
        Self::from_spec(LinkSpec::Profile(profile))
    }

    /// Creates a request for validated custom parameters using [`Self::DEFAULT_DURATION`] and [`DEFAULT_SEED`].
    #[must_use]
    pub fn custom(params: CustomLinkParams) -> Self {
        Self::from_spec(LinkSpec::Custom(params))
    }

    /// Creates a single-step request for `spec` using [`Self::DEFAULT_DURATION`] and [`DEFAULT_SEED`].
    #[must_use]
    pub fn from_spec(spec: LinkSpec) -> Self {
        Self {
            steps: vec![ScheduleStep {
                spec,
                duration: Self::DEFAULT_DURATION,
            }],
            scheduled: false,
            seed: DEFAULT_SEED,
        }
    }

    /// Creates a scheduled request from an ordered list of steps (clamped to [`MAX_SCHEDULE_STEPS`]).
    #[must_use]
    pub fn schedule(steps: Vec<ScheduleStep>) -> Self {
        let mut bounded = steps;
        bounded.truncate(MAX_SCHEDULE_STEPS);
        Self {
            steps: bounded,
            scheduled: true,
            seed: DEFAULT_SEED,
        }
    }

    /// Sets the requested active duration for a single-step request (clamped when applied).
    #[must_use]
    pub fn with_duration(mut self, duration: Duration) -> Self {
        if let Some(first) = self.steps.first_mut()
            && !self.scheduled
        {
            first.duration = duration;
        }
        self
    }

    /// Sets the deterministic PRNG seed used by the session proxy.
    #[must_use]
    pub const fn with_seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }

    /// Clamps `duration` to [`Self::MIN_DURATION`]..=[`Self::MAX_DURATION`].
    #[must_use]
    pub fn clamp_duration(duration: Duration) -> Duration {
        duration.clamp(Self::MIN_DURATION, Self::MAX_DURATION)
    }

    /// Total requested duration across all steps.
    #[must_use]
    pub fn total_duration(&self) -> Duration {
        self.steps
            .iter()
            .fold(Duration::ZERO, |acc, step| acc.saturating_add(step.duration))
    }
}

/// Current step progress when a scheduled simulated link is running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScheduleStepStatus {
    /// One-based index of the active step (`1..=total_steps`).
    pub step: usize,
    /// Total number of steps in the schedule (`1..=16`).
    pub total_steps: usize,
    /// Remaining duration in the current step.
    pub step_remaining: Duration,
}

/// Active simulated link status reported by [`super::SyncSubscriber::simulated_link`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimulatedLinkStatus {
    /// Currently active link specification (canonical profile or custom parameters).
    pub spec: LinkSpec,
    /// Remaining total time before the simulated link clears itself and reconnects directly.
    pub remaining: Duration,
    /// Current schedule step progress, when running a schedule.
    pub schedule: Option<ScheduleStepStatus>,
}

impl SimulatedLinkStatus {
    /// Returns the canonical profile name if the active step uses a named profile.
    #[must_use]
    pub const fn profile(self) -> Option<ProfileName> {
        self.spec.profile_name()
    }

    /// Short display label: the canonical profile name, or `"custom"`.
    #[must_use]
    pub const fn label(self) -> &'static str {
        self.spec.label()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ActiveSimulatedLink {
    pub(crate) spec: LinkSpec,
    pub(crate) seed: u64,
    pub(crate) metrics: Arc<LinkMetrics>,
}

struct RunningSimulation {
    steps: Vec<ScheduleStep>,
    scheduled: bool,
    step_index: usize,
    started_at: Instant,
    step_expires_at: Instant,
    total_expires_at: Instant,
    seed: u64,
    metrics: Arc<LinkMetrics>,
}

impl RunningSimulation {
    fn elapsed_ns_at(&self, now: Instant) -> u64 {
        u64::try_from(now.saturating_duration_since(self.started_at).as_nanos()).unwrap_or(u64::MAX)
    }

    fn current_spec(&self) -> LinkSpec {
        self.steps
            .get(self.step_index)
            .map_or(LinkSpec::Profile(ProfileName::Clean), |step| step.spec)
    }

    fn status_at(&self, now: Instant) -> Option<SimulatedLinkStatus> {
        if self.total_expires_at <= now {
            return None;
        }
        let mut idx = self.step_index;
        let mut step_exp = self.step_expires_at;
        while step_exp <= now {
            idx += 1;
            let step = self.steps.get(idx)?;
            step_exp = step_exp.checked_add(step.duration).unwrap_or(self.total_expires_at);
        }
        let spec = self.steps.get(idx)?.spec;
        let remaining = self.total_expires_at.saturating_duration_since(now);
        let schedule = self.scheduled.then(|| ScheduleStepStatus {
            step: idx + 1,
            total_steps: self.steps.len(),
            step_remaining: step_exp.min(self.total_expires_at).saturating_duration_since(now),
        });
        Some(SimulatedLinkStatus {
            spec,
            remaining,
            schedule,
        })
    }
}

#[derive(Default)]
pub(super) struct SimulatedLinkState {
    active: Option<RunningSimulation>,
    generation: u64,
}

impl SimulatedLinkState {
    pub(super) fn set(&mut self, request: Option<SimulatedLinkRequest>, now: Instant) -> bool {
        if let Some(req) = request {
            let Some(running) = build_running_simulation(req, now, true) else {
                return false;
            };
            let first_label = running.current_spec().label();
            let total_secs = running.total_expires_at.saturating_duration_since(now).as_secs();
            let steps = running.steps.len();
            self.active = Some(running);
            self.generation = self.generation.wrapping_add(1);
            tracing::warn!(
                target: "horizon::sync::subscriber",
                spec = first_label,
                duration_secs = total_secs,
                steps,
                "simulated sync link enabled"
            );
            true
        } else {
            let Some(prev) = self.active.take() else {
                return false;
            };
            self.generation = self.generation.wrapping_add(1);
            tracing::info!(
                target: "horizon::sync::subscriber",
                spec = prev.current_spec().label(),
                "simulated sync link disabled"
            );
            true
        }
    }

    pub(super) fn stop_with_measurements(&mut self, now: Instant) -> (bool, Option<LinkMeasurements>) {
        let Some(prev) = self.active.take() else {
            return (false, None);
        };
        let mut measurements = prev
            .metrics
            .snapshot_at(prev.elapsed_ns_at(now.min(prev.total_expires_at)));
        // The simulation is now inactive; never report an open blackout after stop even if
        // the subscriber worker thread is still unwinding its proxy.
        measurements.blackout_in_progress = false;
        self.generation = self.generation.wrapping_add(1);
        tracing::info!(
            target: "horizon::sync::subscriber",
            spec = prev.current_spec().label(),
            remaining_secs = prev.total_expires_at.saturating_duration_since(now).as_secs(),
            "simulated sync link disabled"
        );
        (true, Some(measurements))
    }

    pub(super) fn reset_measurements(&mut self, now: Instant) -> Option<(SimulatedLinkStatus, LinkMeasurements)> {
        let _ = self.advance_if_due(now);
        let active = self.active.as_ref()?;
        let now_ns = active.elapsed_ns_at(now);
        active.metrics.reset_at(now_ns);
        let status = active.status_at(now)?;
        Some((status, active.metrics.snapshot_at(now_ns)))
    }

    #[cfg(test)]
    pub(super) fn set_unclamped(&mut self, req: SimulatedLinkRequest, now: Instant) {
        if let Some(running) = build_running_simulation(req, now, false) {
            self.active = Some(running);
            self.generation = self.generation.wrapping_add(1);
        }
    }

    pub(super) fn status(&self, now: Instant) -> Option<SimulatedLinkStatus> {
        self.active.as_ref()?.status_at(now)
    }

    pub(super) fn report(&mut self, now: Instant) -> Option<(SimulatedLinkStatus, LinkMeasurements)> {
        let _ = self.advance_if_due(now);
        let active = self.active.as_ref()?;
        let status = active.status_at(now)?;
        let now_ns = active.elapsed_ns_at(now);
        Some((status, active.metrics.snapshot_at(now_ns)))
    }

    pub(super) fn advance_if_due(&mut self, now: Instant) -> bool {
        let Some(active) = self.active.as_mut() else {
            return false;
        };
        if active.total_expires_at <= now {
            let label = active.current_spec().label();
            self.active = None;
            self.generation = self.generation.wrapping_add(1);
            tracing::info!(
                target: "horizon::sync::subscriber",
                spec = label,
                "simulated sync link expired"
            );
            return true;
        }
        let mut advanced = false;
        while active.step_expires_at <= now {
            active.step_index += 1;
            let Some(next_step) = active.steps.get(active.step_index) else {
                let label = active.current_spec().label();
                self.active = None;
                self.generation = self.generation.wrapping_add(1);
                tracing::info!(
                    target: "horizon::sync::subscriber",
                    spec = label,
                    "simulated sync link expired"
                );
                return true;
            };
            active.step_expires_at = active
                .step_expires_at
                .checked_add(next_step.duration)
                .unwrap_or(active.total_expires_at)
                .min(active.total_expires_at);
            advanced = true;
        }
        if advanced {
            self.generation = self.generation.wrapping_add(1);
            tracing::info!(
                target: "horizon::sync::subscriber",
                step = active.step_index + 1,
                total_steps = active.steps.len(),
                spec = active.current_spec().label(),
                "simulated sync link advanced schedule step"
            );
        }
        advanced
    }

    pub(super) fn snapshot(&self) -> (Option<ActiveSimulatedLink>, u64) {
        let active = self.active.as_ref().map(|running| ActiveSimulatedLink {
            spec: running.current_spec(),
            seed: running.seed,
            metrics: Arc::clone(&running.metrics),
        });
        (active, self.generation)
    }

    pub(super) const fn generation(&self) -> u64 {
        self.generation
    }

    pub(super) fn active_next_deadline(&self) -> Option<Instant> {
        self.active
            .as_ref()
            .map(|link| link.step_expires_at.min(link.total_expires_at))
    }

    pub(super) fn expire_if_due(&mut self, now: Instant) -> bool {
        self.advance_if_due(now)
    }

    pub(super) fn active_expires_at(&self) -> Option<Instant> {
        self.active_next_deadline()
    }
}

fn build_running_simulation(req: SimulatedLinkRequest, now: Instant, clamp: bool) -> Option<RunningSimulation> {
    if req.steps.is_empty() {
        return None;
    }
    let mut steps = req.steps;
    steps.truncate(MAX_SCHEDULE_STEPS);
    if clamp {
        if req.scheduled {
            for step in &mut steps {
                if step.duration.is_zero() {
                    step.duration = Duration::from_secs(1);
                }
            }
            let total = steps
                .iter()
                .fold(Duration::ZERO, |acc, s| acc.saturating_add(s.duration));
            let clamped = SimulatedLinkRequest::clamp_duration(total);
            if total < clamped
                && let Some(last) = steps.last_mut()
            {
                last.duration = last.duration.saturating_add(clamped.saturating_sub(total));
            } else if total > clamped {
                let mut remaining = clamped;
                for step in &mut steps {
                    if step.duration > remaining {
                        step.duration = remaining;
                    }
                    remaining = remaining.saturating_sub(step.duration);
                }
                steps.retain(|s| !s.duration.is_zero());
            }
        } else if let Some(first) = steps.first_mut() {
            first.duration = SimulatedLinkRequest::clamp_duration(first.duration);
        }
    }
    let total = steps
        .iter()
        .fold(Duration::ZERO, |acc, s| acc.saturating_add(s.duration));
    let first_dur = steps.first()?.duration;
    let total_expires_at = now.checked_add(total).unwrap_or(now);
    let step_expires_at = now
        .checked_add(first_dur)
        .unwrap_or(total_expires_at)
        .min(total_expires_at);
    let metrics = Arc::new(LinkMetrics::new());
    Some(RunningSimulation {
        steps,
        scheduled: req.scheduled,
        step_index: 0,
        started_at: now,
        step_expires_at,
        total_expires_at,
        seed: req.seed,
        metrics,
    })
}

pub(crate) fn open_sub_tcp_stream(
    parsed: &Url,
    timeout: Duration,
    simulated_link: Option<ActiveSimulatedLink>,
) -> PubResult<(TcpStream, Option<LinkProxy>)> {
    let addrs = parsed.socket_addrs(|| Some(80))?;
    let direct = connect_first_reachable(&addrs, timeout)?;
    let Some(link) = simulated_link else {
        return Ok((direct, None));
    };
    // Pick the proxy target the same way as the direct path: the first address that accepts.
    let target = direct.peer_addr()?;
    drop(direct);
    let proxy_cfg = ProxyConfig::for_target(target, link.spec.as_network_profile())
        .with_seed(link.seed)
        .with_metrics(link.metrics)
        .with_single_connection();
    let proxy = LinkProxy::start(proxy_cfg).map_err(|err| std::io::Error::other(err.to_string()))?;
    let stream = TcpStream::connect_timeout(&proxy.local_addr(), timeout)?;
    Ok((stream, Some(proxy)))
}

fn connect_first_reachable(addrs: &[SocketAddr], timeout: Duration) -> std::io::Result<TcpStream> {
    let init = Err(std::io::Error::new(ErrorKind::AddrNotAvailable, "no hub address"));
    addrs
        .iter()
        .fold(init, |acc, a| acc.or_else(|_| TcpStream::connect_timeout(a, timeout)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simulated_path_targets_the_first_reachable_address_like_the_direct_path() {
        let closed = std::net::TcpListener::bind("127.0.0.1:0").expect("bind closed");
        let closed_addr = closed.local_addr().expect("closed addr");
        drop(closed);
        let live = std::net::TcpListener::bind("127.0.0.1:0").expect("bind live");
        let live_addr = live.local_addr().expect("live addr");
        let addrs = [closed_addr, live_addr];
        let stream = connect_first_reachable(&addrs, Duration::from_secs(2)).expect("connect");
        assert_eq!(stream.peer_addr().expect("peer"), live_addr);
        assert!(connect_first_reachable(&[closed_addr], Duration::from_secs(2)).is_err());
        assert!(connect_first_reachable(&[], Duration::from_secs(2)).is_err());
    }

    #[test]
    fn duration_clamp_enforces_bounds_and_default() {
        let default_req = SimulatedLinkRequest::new(ProfileName::MidHaul);
        assert_eq!(default_req.total_duration(), SimulatedLinkRequest::DEFAULT_DURATION);
        assert_eq!(SimulatedLinkRequest::DEFAULT_DURATION, Duration::from_secs(3_600));
        assert_eq!(SimulatedLinkRequest::MIN_DURATION, Duration::from_secs(60));
        assert_eq!(SimulatedLinkRequest::MAX_DURATION, Duration::from_secs(28_800));

        assert_eq!(
            SimulatedLinkRequest::clamp_duration(Duration::ZERO),
            SimulatedLinkRequest::MIN_DURATION
        );
        assert_eq!(
            SimulatedLinkRequest::clamp_duration(Duration::from_secs(59)),
            SimulatedLinkRequest::MIN_DURATION
        );
        assert_eq!(
            SimulatedLinkRequest::clamp_duration(Duration::from_secs(600)),
            Duration::from_secs(600)
        );
        assert_eq!(
            SimulatedLinkRequest::clamp_duration(Duration::from_secs(100_000)),
            SimulatedLinkRequest::MAX_DURATION
        );
    }

    #[test]
    fn state_tracks_remaining_time_and_expires_on_injected_clock() {
        let mut state = SimulatedLinkState::default();
        let t0 = Instant::now();
        assert_eq!(state.status(t0), None);
        assert_eq!(state.generation(), 0);

        // Below-minimum request is clamped to MIN_DURATION (60 s).
        let short_req = SimulatedLinkRequest::new(ProfileName::LongHaul).with_duration(Duration::from_secs(5));
        assert!(state.set(Some(short_req), t0));
        assert_eq!(state.generation(), 1);
        assert_eq!(
            state.status(t0),
            Some(SimulatedLinkStatus {
                spec: LinkSpec::Profile(ProfileName::LongHaul),
                remaining: SimulatedLinkRequest::MIN_DURATION,
                schedule: None,
            })
        );

        let t_mid = t0 + Duration::from_secs(25);
        assert!(!state.advance_if_due(t_mid));
        assert_eq!(
            state.status(t_mid),
            Some(SimulatedLinkStatus {
                spec: LinkSpec::Profile(ProfileName::LongHaul),
                remaining: Duration::from_secs(35),
                schedule: None,
            })
        );

        let t_exp = t0 + SimulatedLinkRequest::MIN_DURATION;
        assert_eq!(state.status(t_exp), None);
        assert!(state.advance_if_due(t_exp));
        assert_eq!(state.generation(), 2);
        assert!(state.snapshot().0.is_none());
        assert!(!state.advance_if_due(t_exp + Duration::from_secs(1)));
    }

    #[test]
    fn schedule_runner_advances_steps_on_stepped_clock_and_preserves_metrics() {
        let mut state = SimulatedLinkState::default();
        let t0 = Instant::now();
        let custom = CustomLinkParams::validated(220, 40, 2.5, Some(500), Some(200), None, None).expect("custom");
        let req = SimulatedLinkRequest::schedule(vec![
            ScheduleStep {
                spec: LinkSpec::Profile(ProfileName::Clean),
                duration: Duration::from_secs(20),
            },
            ScheduleStep {
                spec: LinkSpec::Profile(ProfileName::WeakCell),
                duration: Duration::from_secs(20),
            },
            ScheduleStep {
                spec: LinkSpec::Custom(custom),
                duration: Duration::from_secs(20),
            },
        ]);
        assert!(state.set(Some(req), t0));
        assert_eq!(state.generation(), 1);
        assert_eq!(state.active_next_deadline(), Some(t0 + Duration::from_secs(20)));

        let metrics_step1 = state.snapshot().0.expect("active step 1").metrics;
        assert_eq!(
            state.status(t0),
            Some(SimulatedLinkStatus {
                spec: LinkSpec::Profile(ProfileName::Clean),
                remaining: Duration::from_secs(60),
                schedule: Some(ScheduleStepStatus {
                    step: 1,
                    total_steps: 3,
                    step_remaining: Duration::from_secs(20),
                }),
            })
        );

        // Just before step 1 ends: no transition yet.
        assert!(!state.advance_if_due(t0 + Duration::from_secs(19)));
        assert_eq!(state.generation(), 1);

        // At 20 s: advances to step 2 (weak-cell), bumps generation, keeps same metrics collector.
        assert!(state.advance_if_due(t0 + Duration::from_secs(20)));
        assert_eq!(state.generation(), 2);
        assert_eq!(state.active_next_deadline(), Some(t0 + Duration::from_secs(40)));
        let snap2 = state.snapshot().0.expect("active step 2");
        assert_eq!(snap2.spec, LinkSpec::Profile(ProfileName::WeakCell));
        assert!(Arc::ptr_eq(&metrics_step1, &snap2.metrics));
        assert_eq!(
            state.status(t0 + Duration::from_secs(25)),
            Some(SimulatedLinkStatus {
                spec: LinkSpec::Profile(ProfileName::WeakCell),
                remaining: Duration::from_secs(35),
                schedule: Some(ScheduleStepStatus {
                    step: 2,
                    total_steps: 3,
                    step_remaining: Duration::from_secs(15),
                }),
            })
        );

        // Jump directly to 45 s (mid step 3 custom).
        assert!(state.advance_if_due(t0 + Duration::from_secs(45)));
        assert_eq!(state.generation(), 3);
        assert_eq!(
            state.status(t0 + Duration::from_secs(45)),
            Some(SimulatedLinkStatus {
                spec: LinkSpec::Custom(custom),
                remaining: Duration::from_secs(15),
                schedule: Some(ScheduleStepStatus {
                    step: 3,
                    total_steps: 3,
                    step_remaining: Duration::from_secs(15),
                }),
            })
        );

        // Record synthetic traffic through an attached owner guard, reset, then expire.
        let guard = metrics_step1
            .attach_at(
                horizon_netsim::LinkStateSnapshot {
                    gap: None,
                    manual_blackout: false,
                    awaiting_first_frame: false,
                },
                0,
            )
            .expect("attach");
        guard.record_connection();
        guard.record_forwarded(horizon_netsim::Direction::Down, 256);
        let (_, before_reset) = state.report(t0 + Duration::from_secs(46)).expect("report");
        assert_eq!(before_reset.down.bytes_forwarded, 256);

        let (_, after_reset) = state.reset_measurements(t0 + Duration::from_secs(47)).expect("reset");
        assert_eq!(after_reset.down.bytes_forwarded, 0);
        drop(guard);

        // At 60 s: schedule finishes and turns off.
        assert!(state.advance_if_due(t0 + Duration::from_secs(60)));
        assert_eq!(state.generation(), 4);
        assert_eq!(state.status(t0 + Duration::from_secs(60)), None);
        assert!(state.snapshot().0.is_none());
    }

    #[test]
    fn clearing_inactive_link_is_a_noop_and_clearing_active_link_bumps_generation() {
        let mut state = SimulatedLinkState::default();
        let t0 = Instant::now();
        assert!(!state.set(None, t0));
        assert_eq!(state.generation(), 0);

        assert!(state.set(Some(SimulatedLinkRequest::new(ProfileName::MidHaul)), t0));
        assert_eq!(state.generation(), 1);

        let (stopped, measurements) = state.stop_with_measurements(t0 + Duration::from_secs(10));
        assert!(stopped);
        assert!(measurements.is_some());
        assert_eq!(state.generation(), 2);
        assert_eq!(state.status(t0 + Duration::from_secs(10)), None);

        let (stopped_again, none_measurements) = state.stop_with_measurements(t0 + Duration::from_secs(11));
        assert!(!stopped_again);
        assert!(none_measurements.is_none());
        assert_eq!(state.generation(), 2);
    }

    #[test]
    fn schedule_step_change_mid_blackout_neither_double_counts_nor_loses_windows() {
        let mut state = SimulatedLinkState::default();
        let t0 = Instant::now();
        // Step 1: Blackout (30s open / 5s gap -> [30s, 35s)) for 32s.
        // Step 2: 10s open / 8s gap (cycle 18s -> [28s, 36s), [46s, 54s)) for 28s.
        let step2_custom =
            CustomLinkParams::validated(100, 0, 0.0, None, None, Some(10), Some(8)).expect("step 2 custom");
        let req = SimulatedLinkRequest::schedule(vec![
            ScheduleStep {
                spec: LinkSpec::Profile(ProfileName::Blackout),
                duration: Duration::from_secs(32),
            },
            ScheduleStep {
                spec: LinkSpec::Custom(step2_custom),
                duration: Duration::from_secs(28),
            },
        ]);
        assert!(state.set(Some(req), t0));
        let link1 = state.snapshot().0.expect("step 1");
        let guard1 = link1
            .metrics
            .attach_at(
                horizon_netsim::LinkStateSnapshot {
                    gap: link1.spec.as_network_profile().gap,
                    manual_blackout: false,
                    awaiting_first_frame: false,
                },
                0,
            )
            .expect("attach step 1 proxy");

        // Zero traffic: at t = 31.5 s, [30s, 31.5s) has elapsed and is in progress.
        let (_, snap1) = state.report(t0 + Duration::from_millis(31_500)).expect("report 1");
        assert_eq!(snap1.blackout_count, 1);
        assert_eq!(snap1.blackout_total_ms, 1_500);
        assert!(snap1.blackout_in_progress);

        // Step change at t = 32 s (mid-blackout) preserves the same LinkMetrics; the
        // subscriber detaches step 1's proxy and attaches step 2's proxy at 32 s.
        assert!(state.advance_if_due(t0 + Duration::from_secs(32)));
        let link2 = state.snapshot().0.expect("step 2");
        assert!(Arc::ptr_eq(&link1.metrics, &link2.metrics));
        guard1.detach_at(32_000_000_000);
        let _guard2 = link2
            .metrics
            .attach_at(
                horizon_netsim::LinkStateSnapshot {
                    gap: link2.spec.as_network_profile().gap,
                    manual_blackout: false,
                    awaiting_first_frame: false,
                },
                32_000_000_000,
            )
            .expect("attach step 2 proxy");

        // Step 2 continues the blackout from [32s, 36s): continuous [30s, 36s) = 1 window, 6,000 ms.
        let (_, snap2) = state.report(t0 + Duration::from_secs(36)).expect("report 2");
        assert_eq!(snap2.blackout_count, 1);
        assert_eq!(snap2.blackout_total_ms, 6_000);
        assert!(!snap2.blackout_in_progress);

        // Next disjoint step-2 window [46s, 54s) is counted at t = 54 s -> 2 windows, 14,000 ms.
        let (_, snap3) = state.report(t0 + Duration::from_secs(54)).expect("report 3");
        assert_eq!(snap3.blackout_count, 2);
        assert_eq!(snap3.blackout_total_ms, 14_000);
        assert!(!snap3.blackout_in_progress);
    }

    #[test]
    fn replacing_schedule_mid_step_and_stopping_mid_blackout_clear_prior_levels() {
        let mut state = SimulatedLinkState::default();
        let t0 = Instant::now();
        let first = SimulatedLinkRequest::schedule(vec![
            ScheduleStep {
                spec: LinkSpec::Profile(ProfileName::Blackout),
                duration: Duration::from_secs(40),
            },
            ScheduleStep {
                spec: LinkSpec::Profile(ProfileName::Clean),
                duration: Duration::from_secs(40),
            },
        ]);
        assert!(state.set(Some(first), t0));
        let first_link = state.snapshot().0.expect("first link");
        let _first_guard = first_link
            .metrics
            .attach_at(
                horizon_netsim::LinkStateSnapshot {
                    gap: first_link.spec.as_network_profile().gap,
                    manual_blackout: true,
                    awaiting_first_frame: false,
                },
                0,
            )
            .expect("attach first");

        // Replace schedule mid-step (at t = 15 s): new schedule starts at step 1 on a fresh collector.
        let replacement = SimulatedLinkRequest::schedule(vec![
            ScheduleStep {
                spec: LinkSpec::Profile(ProfileName::Clean),
                duration: Duration::from_secs(30),
            },
            ScheduleStep {
                spec: LinkSpec::Profile(ProfileName::Satellite),
                duration: Duration::from_secs(30),
            },
        ]);
        assert!(state.set(Some(replacement), t0 + Duration::from_secs(15)));
        let next_link = state.snapshot().0.expect("replacement link");
        assert!(!Arc::ptr_eq(&first_link.metrics, &next_link.metrics));
        let (rep_status, rep_meas) = state.report(t0 + Duration::from_secs(16)).expect("replacement report");
        assert_eq!(rep_status.spec, LinkSpec::Profile(ProfileName::Clean));
        assert_eq!(rep_status.schedule.map(|s| (s.step, s.total_steps)), Some((1, 2)));
        assert!(!rep_meas.blackout_in_progress);

        // Attach a blackout owner on the replacement and stop mid-blackout: stopped snapshot
        // reports blackout_in_progress == false and subsequent status/report return None.
        let _next_guard = next_link
            .metrics
            .attach_at(
                horizon_netsim::LinkStateSnapshot {
                    gap: None,
                    manual_blackout: true,
                    awaiting_first_frame: false,
                },
                1_000_000_000,
            )
            .expect("attach replacement");
        let (stopped, final_meas) = state.stop_with_measurements(t0 + Duration::from_secs(20));
        assert!(stopped);
        let final_meas = final_meas.expect("final measurements");
        assert!(!final_meas.blackout_in_progress);
        assert_eq!(state.status(t0 + Duration::from_secs(20)), None);
        assert_eq!(state.report(t0 + Duration::from_secs(20)), None);
    }
}
