//! In-process simulated network link state and per-session proxy setup for `SyncSubscriber`.
//!
//! State is kept in memory only and never persisted to disk, so a restart always
//! starts with a direct hub connection.

use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use horizon_netsim::{DEFAULT_SEED, LinkProxy, ProfileName, ProxyConfig};
use url::Url;

use crate::sync::PubResult;

/// Request to route the away subscriber connection through an in-process simulated link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimulatedLinkRequest {
    /// Network impairment profile to apply.
    pub profile: ProfileName,
    /// Requested active duration (clamped to [`Self::MIN_DURATION`]..=[`Self::MAX_DURATION`]).
    pub duration: Duration,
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

    /// Creates a request using [`Self::DEFAULT_DURATION`] and [`DEFAULT_SEED`].
    #[must_use]
    pub const fn new(profile: ProfileName) -> Self {
        Self {
            profile,
            duration: Self::DEFAULT_DURATION,
            seed: DEFAULT_SEED,
        }
    }

    /// Sets the requested active duration (clamped when applied).
    #[must_use]
    pub const fn with_duration(mut self, duration: Duration) -> Self {
        self.duration = duration;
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
}

/// Active simulated link status reported by [`super::SyncSubscriber::simulated_link`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimulatedLinkStatus {
    /// Currently active network impairment profile.
    pub profile: ProfileName,
    /// Remaining time before the simulated link clears itself and reconnects directly.
    pub remaining: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ActiveSimulatedLink {
    pub(crate) profile: ProfileName,
    pub(crate) seed: u64,
    pub(crate) expires_at: Instant,
}

#[derive(Default)]
pub(super) struct SimulatedLinkState {
    active: Option<ActiveSimulatedLink>,
    generation: u64,
}

impl SimulatedLinkState {
    pub(super) fn set(&mut self, request: Option<SimulatedLinkRequest>, now: Instant) -> bool {
        if let Some(req) = request {
            let duration = SimulatedLinkRequest::clamp_duration(req.duration);
            let expires_at = now.checked_add(duration).unwrap_or(now);
            self.active = Some(ActiveSimulatedLink {
                profile: req.profile,
                seed: req.seed,
                expires_at,
            });
            self.generation = self.generation.wrapping_add(1);
            tracing::warn!(
                target: "horizon::sync::subscriber",
                profile = req.profile.as_str(),
                duration_secs = duration.as_secs(),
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
                profile = prev.profile.as_str(),
                "simulated sync link disabled"
            );
            true
        }
    }

    #[cfg(test)]
    pub(super) fn set_unclamped(&mut self, req: SimulatedLinkRequest, now: Instant) {
        let expires_at = now.checked_add(req.duration).unwrap_or(now);
        self.active = Some(ActiveSimulatedLink {
            profile: req.profile,
            seed: req.seed,
            expires_at,
        });
        self.generation = self.generation.wrapping_add(1);
    }

    pub(super) fn status(&self, now: Instant) -> Option<SimulatedLinkStatus> {
        let active = self.active?;
        if active.expires_at <= now {
            return None;
        }
        Some(SimulatedLinkStatus {
            profile: active.profile,
            remaining: active.expires_at.saturating_duration_since(now),
        })
    }

    pub(super) fn expire_if_due(&mut self, now: Instant) -> bool {
        let Some(active) = self.active else {
            return false;
        };
        if active.expires_at > now {
            return false;
        }
        self.active = None;
        self.generation = self.generation.wrapping_add(1);
        tracing::info!(
            target: "horizon::sync::subscriber",
            profile = active.profile.as_str(),
            "simulated sync link expired"
        );
        true
    }

    pub(super) const fn snapshot(&self) -> (Option<ActiveSimulatedLink>, u64) {
        (self.active, self.generation)
    }

    pub(super) const fn generation(&self) -> u64 {
        self.generation
    }

    pub(super) fn active_expires_at(&self) -> Option<Instant> {
        self.active.map(|link| link.expires_at)
    }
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
    let proxy_cfg = ProxyConfig::for_target(target, link.profile.profile())
        .with_seed(link.seed)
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
        assert_eq!(default_req.duration, SimulatedLinkRequest::DEFAULT_DURATION);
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
                profile: ProfileName::LongHaul,
                remaining: SimulatedLinkRequest::MIN_DURATION,
            })
        );

        let t_mid = t0 + Duration::from_secs(25);
        assert!(!state.expire_if_due(t_mid));
        assert_eq!(
            state.status(t_mid),
            Some(SimulatedLinkStatus {
                profile: ProfileName::LongHaul,
                remaining: Duration::from_secs(35),
            })
        );

        let t_exp = t0 + SimulatedLinkRequest::MIN_DURATION;
        assert_eq!(state.status(t_exp), None);
        assert!(state.expire_if_due(t_exp));
        assert_eq!(state.generation(), 2);
        assert_eq!(state.snapshot().0, None);
        assert!(!state.expire_if_due(t_exp + Duration::from_secs(1)));
    }

    #[test]
    fn clearing_inactive_link_is_a_noop_and_clearing_active_link_bumps_generation() {
        let mut state = SimulatedLinkState::default();
        let t0 = Instant::now();
        assert!(!state.set(None, t0));
        assert_eq!(state.generation(), 0);

        assert!(state.set(Some(SimulatedLinkRequest::new(ProfileName::MidHaul)), t0));
        assert_eq!(state.generation(), 1);

        assert!(state.set(None, t0 + Duration::from_secs(10)));
        assert_eq!(state.generation(), 2);
        assert_eq!(state.status(t0 + Duration::from_secs(10)), None);

        assert!(!state.set(None, t0 + Duration::from_secs(11)));
        assert_eq!(state.generation(), 2);
    }
}
