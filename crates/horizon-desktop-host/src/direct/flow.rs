//! Keep the decoder within a few pictures of the source. Never skip a dependent
//! access unit. Slow acknowledgements reduce the requested rate before capture.
use std::collections::VecDeque;
use std::io;
use std::time::{Duration, Instant};

const MAX_FLIGHT: usize = 4;
const STALL: Duration = Duration::from_secs(4);
const SLOW: Duration = Duration::from_millis(180);
const FAST: Duration = Duration::from_millis(90);
/// Delay above the best reply of the route that shows a queue, and that shows none.
const QUEUED: Duration = Duration::from_millis(140);
const CLEAR: Duration = Duration::from_millis(60);
/// A route that is slow from its first picture must not become the normal delay.
const LONGEST_ROUTE: Duration = Duration::from_millis(250);
/// Forget a shorter route after one to two of these periods.
const ROUTE_PERIOD: Duration = Duration::from_secs(5);

/// The shortest reply of the current and the previous period.
#[derive(Default)]
struct Route {
    since: Option<Instant>,
    current: Option<Duration>,
    previous: Option<Duration>,
}

impl Route {
    fn best(&mut self, latency: Duration, now: Instant) -> Duration {
        let since = *self.since.get_or_insert(now);
        if now.saturating_duration_since(since) >= ROUTE_PERIOD {
            self.previous = self.current.take();
            self.since = Some(now);
        }
        let current = self.current.map_or(latency, |best| best.min(latency));
        self.current = Some(current);
        self.previous.unwrap_or(LONGEST_ROUTE).min(current).min(LONGEST_ROUTE)
    }
}

#[derive(Default)]
pub(super) struct Flow {
    requested: u32,
    active: u32,
    sent: u64,
    outstanding: VecDeque<(u64, Instant)>,
    last_adjusted: Option<Instant>,
    route: Route,
    playable: bool,
    paused_after: u64,
}

impl Flow {
    pub fn request(&mut self, rate: u32, now: Instant) {
        self.requested = rate;
        self.active = rate;
        self.last_adjusted = Some(now);
        if rate == 0 {
            self.playable = false;
            self.paused_after = self.sent;
        }
    }

    pub fn may_send(&self) -> bool {
        self.outstanding.len() < MAX_FLIGHT
    }

    pub fn may_control(&self) -> bool {
        self.playable && self.requested != 0
    }

    pub fn stalled(&self, now: Instant) -> bool {
        self.outstanding
            .front()
            .is_some_and(|(_, sent)| now.saturating_duration_since(*sent) >= STALL)
    }

    pub fn sent(&mut self, now: Instant) -> u64 {
        self.sent += 1;
        self.outstanding.push_back((self.sent, now));
        self.sent
    }

    pub fn acknowledge(&mut self, sequence: u64, now: Instant, paused: bool) -> io::Result<Option<u32>> {
        let Some((id, sent)) = self.outstanding.pop_front() else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        if id != sequence {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if paused || self.requested == 0 || sequence <= self.paused_after {
            return Ok(None);
        }
        self.playable = true;
        let latency = now.saturating_duration_since(sent);
        let best = self.route.best(latency, now);
        if self
            .last_adjusted
            .is_some_and(|at| now.saturating_duration_since(at) < Duration::from_millis(500))
        {
            return Ok(None);
        }
        // A long route is not a slow one. Compare with its own best reply, or a
        // distant viewer can never return to the requested rate.
        let next = if latency >= SLOW.max(best + QUEUED) {
            (self.active * 2 / 3).max(self.requested.min(5))
        } else if latency < FAST.max(best + CLEAR) {
            (self.active + 3).min(self.requested)
        } else {
            self.active
        };
        if next == self.active {
            return Ok(None);
        }
        self.active = next;
        self.last_adjusted = Some(now);
        Ok(Some(next))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn late_ack_from_before_a_pause_cannot_authorize_a_click_on_resume() {
        let t = Instant::now();
        let mut flow = Flow::default();
        flow.request(30, t);
        let old = flow.sent(t);
        flow.request(0, t);
        flow.request(30, t);
        assert_eq!(flow.acknowledge(old, t, false).unwrap(), None);
        assert!(!flow.may_control());
        let next = flow.sent(t);
        flow.acknowledge(next, t, false).unwrap();
        assert!(flow.may_control());
    }

    /// Constant motion over one route. Each picture has the size that the encoder
    /// gives it at 4 Mbit/s and 30 pictures per second, at every active rate.
    fn rate_after(route: impl Fn(u64) -> Duration, kbits: impl Fn(u64) -> u64, seconds: u64) -> u32 {
        const PICTURE_KBITS: u64 = 4000 / 30;
        let start = Instant::now();
        let mut flow = Flow::default();
        flow.request(30, start);
        let (mut active, mut link, mut next) = (30, Duration::ZERO, Duration::ZERO);
        let mut replies = VecDeque::new();
        for ms in 0..seconds * 1000 {
            let now = Duration::from_millis(ms);
            while let Some(&(id, at)) = replies.front()
                && at <= now
            {
                replies.pop_front();
                active = flow.acknowledge(id, start + now, false).unwrap().unwrap_or(active);
            }
            if now >= next && flow.may_send() {
                let id = flow.sent(start + now);
                link = link.max(now) + Duration::from_millis(PICTURE_KBITS * 1000 / kbits(ms / 1000));
                replies.push_back((id, link + route(ms / 1000)));
                next = now + Duration::from_secs(1) / active;
            }
        }
        active
    }

    #[test]
    fn rate_returns_to_the_request_after_a_short_dip_of_the_route() {
        for route in [20, 60, 120, 250].map(Duration::from_millis) {
            for kbits in [6000, 15000, 40000] {
                let dip = |second| if (5..7).contains(&second) { 500 } else { kbits };
                assert!(rate_after(|_| route, dip, 7) < 15, "no dip: {route:?} {kbits}");
                assert_eq!(rate_after(|_| route, dip, 20), 30, "{route:?} {kbits}");
            }
        }
    }

    #[test]
    fn rate_returns_to_the_request_after_the_route_becomes_longer() {
        let route = |second| Duration::from_millis(if second < 5 { 20 } else { 200 });
        assert!(rate_after(route, |_| 15000, 9) < 15);
        assert_eq!(rate_after(route, |_| 15000, 25), 30);
    }

    #[test]
    fn rate_stays_low_on_a_route_that_cannot_carry_the_request() {
        for route in [20, 60, 120, 250].map(Duration::from_millis) {
            for seconds in 5..60 {
                let rate = rate_after(|_| route, |_| 1000, seconds);
                assert!((5..=15).contains(&rate), "{route:?} {seconds} s: {rate}");
            }
        }
    }

    #[test]
    fn slow_viewer_has_a_bounded_window_and_rate_recovers_below_the_request() {
        let t = Instant::now();
        let mut flow = Flow::default();
        flow.request(30, t);
        assert!(!flow.may_control());
        for i in 1..=4 {
            assert!(flow.may_send());
            assert_eq!(flow.sent(t), i);
        }
        assert!(!flow.may_send());
        assert!(flow.stalled(t + STALL));
        assert_eq!(
            flow.acknowledge(1, t + Duration::from_secs(1), false).unwrap(),
            Some(20)
        );
        assert!(flow.may_control());
        for seq in 2..=4 {
            assert_eq!(flow.acknowledge(seq, t + Duration::from_secs(1), false).unwrap(), None);
        }
        let later = t + Duration::from_secs(3);
        let id = flow.sent(later);
        assert_eq!(
            flow.acknowledge(id, later + Duration::from_millis(30), false).unwrap(),
            Some(23)
        );
        flow.request(0, later);
        assert!(!flow.may_control());
        assert!(flow.acknowledge(id, later, false).is_err());
    }
}
