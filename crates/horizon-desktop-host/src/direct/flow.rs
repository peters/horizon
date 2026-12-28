//! Keep the decoder within a few pictures of the source. Never skip a dependent
//! access unit. Slow acknowledgements reduce the requested rate before capture.
use std::collections::VecDeque;
use std::io;
use std::time::{Duration, Instant};

const MAX_FLIGHT: usize = 4;
const STALL: Duration = Duration::from_secs(4);
const SLOW: Duration = Duration::from_millis(180);
const FAST: Duration = Duration::from_millis(90);

#[derive(Default)]
pub(super) struct Flow {
    requested: u32,
    active: u32,
    sent: u64,
    outstanding: VecDeque<(u64, Instant)>,
    last_adjusted: Option<Instant>,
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
        if self
            .last_adjusted
            .is_some_and(|at| now.saturating_duration_since(at) < Duration::from_millis(500))
        {
            return Ok(None);
        }
        let latency = now.saturating_duration_since(sent);
        let next = if latency >= SLOW {
            (self.active * 2 / 3).max(self.requested.min(5))
        } else if latency < FAST {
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
