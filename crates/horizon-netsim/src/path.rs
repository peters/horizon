//! The path of one direction: what happens to each packet that enters it.

use crate::model::{GapWindow, SeededRng, gap_meeting};
use crate::profile::{Direction, GapSchedule, NetworkProfile};

const NS_PER_MS: u64 = 1_000_000;
/// Ethernet, IP and TCP headers of one packet, which also take time on a link with a rate.
const HEADER_BYTES: u64 = 66;

/// Conditions of the link, the same for all connections.
#[derive(Clone, Copy)]
pub(crate) struct Conditions {
    pub(crate) profile: NetworkProfile,
    pub(crate) gap: Option<GapSchedule>,
    /// No packet passes until this ends.
    pub(crate) frozen: bool,
    /// The random loss of the profile applies.
    pub(crate) losses: bool,
}

/// Why a packet does not arrive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Loss {
    Random,
    /// The link was down, in this window when the profile planned it.
    Outage(Option<GapWindow>),
}

pub(crate) struct Path {
    conditions: Conditions,
    direction: Direction,
    rng: SeededRng,
    /// The rate limit has passed all earlier packets at this time.
    line_free_ns: u64,
    /// A packet never overtakes an earlier one.
    last_arrival_ns: u64,
    last_answer_ns: u64,
}

impl Path {
    pub(crate) fn new(conditions: Conditions, direction: Direction, seed: u64) -> Self {
        let salt = match direction {
            Direction::Up => 0x517c_c1b7_2722_0a95,
            Direction::Down => 0x2545_f491_4f6c_dd1d,
        };
        Self {
            conditions,
            direction,
            rng: SeededRng::new(seed ^ salt),
            line_free_ns: 0,
            last_arrival_ns: 0,
            last_answer_ns: 0,
        }
    }

    pub(crate) const fn conditions(&self) -> &Conditions {
        &self.conditions
    }

    /// Changes the link for the packets that leave from now on.
    pub(crate) fn change(&mut self, conditions: Conditions) {
        // Another link and a dead link do not have the packets that wait before the old one.
        if conditions.frozen || conditions.profile != self.conditions.profile {
            self.line_free_ns = 0;
        }
        // A freeze takes the packets on their way, so later ones have nothing to overtake.
        if conditions.frozen {
            self.last_arrival_ns = 0;
            self.last_answer_ns = 0;
        }
        self.conditions = conditions;
    }

    /// Sends a packet with `payload` bytes and returns when it arrives.
    pub(crate) fn carry(&mut self, now_ns: u64, payload: u64) -> Result<u64, Loss> {
        if self.conditions.frozen {
            return Err(Loss::Outage(None));
        }
        let profile = self.conditions.profile;
        if let Some(rate_kbit) = profile.rate_kbit(self.direction) {
            let line_ns = (payload + HEADER_BYTES).saturating_mul(8 * NS_PER_MS) / rate_kbit.max(1);
            self.line_free_ns = self.line_free_ns.max(now_ns).saturating_add(line_ns);
        } else {
            self.line_free_ns = now_ns;
        }
        let is_lost = profile.loss_permille > 0 && self.rng.next_bounded(1_000) < u64::from(profile.loss_permille);
        let spread_ms = match profile.jitter_ms {
            0 => 0,
            jitter_ms => self.rng.next_bounded(jitter_ms.saturating_mul(2).saturating_add(1)),
        };
        let delay_ms = (profile.delay_ms.saturating_add(spread_ms)).saturating_sub(profile.jitter_ms);
        let arrival_ns = self
            .line_free_ns
            .saturating_add(delay_ms.saturating_mul(NS_PER_MS))
            .max(self.last_arrival_ns);
        if let Some(window) = self.gap_between(now_ns, arrival_ns) {
            return Err(Loss::Outage(Some(window)));
        }
        if is_lost && self.conditions.losses {
            return Err(Loss::Random);
        }
        self.last_arrival_ns = arrival_ns;
        Ok(arrival_ns)
    }

    /// Sends an acknowledgement back and returns when it arrives, or `None` when an outage takes it.
    pub(crate) fn answer(&mut self, now_ns: u64) -> Option<u64> {
        let delay_ns = self.conditions.profile.delay_ms.saturating_mul(NS_PER_MS);
        let arrival_ns = now_ns.saturating_add(delay_ns).max(self.last_answer_ns);
        if self.conditions.frozen || self.gap_between(now_ns, arrival_ns).is_some() {
            return None;
        }
        self.last_answer_ns = arrival_ns;
        Some(arrival_ns)
    }

    fn gap_between(&self, sent_ns: u64, arrival_ns: u64) -> Option<GapWindow> {
        gap_meeting(self.conditions.gap?, sent_ns, arrival_ns)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::ProfileName;

    const MS: u64 = NS_PER_MS;

    fn path(profile: NetworkProfile) -> Path {
        let conditions = Conditions {
            profile,
            gap: profile.gap,
            frozen: false,
            losses: true,
        };
        Path::new(conditions, Direction::Down, 7)
    }

    #[test]
    fn packets_leave_one_after_the_other_at_the_rate_and_never_overtake() {
        let mut path = path(NetworkProfile {
            delay_ms: 100,
            rate_down_kbit: Some(200),
            ..ProfileName::Clean.profile()
        });
        // 1514 bytes take 60.56 ms at 200 kbit/s.
        assert_eq!(path.carry(0, 1_448), Ok(160_560_000));
        assert_eq!(path.carry(0, 1_448), Ok(221_120_000));
        assert_eq!(path.carry(1_000 * MS, 1_448), Ok(1_160_560_000));

        let mut path = self::path(NetworkProfile {
            loss_permille: 0,
            ..ProfileName::Train.profile()
        });
        let arrivals: Vec<u64> = (0..200).filter_map(|at| path.carry(at * MS, 10).ok()).collect();
        assert_eq!(arrivals.len(), 200);
        assert!(arrivals.is_sorted());
        assert!(arrivals.iter().zip(0..).all(|(arrival, at)| *arrival >= (at + 80) * MS));
    }

    #[test]
    fn the_share_of_lost_packets_is_the_loss_of_the_profile() {
        let profile = NetworkProfile {
            gap: None,
            ..ProfileName::LossyMobile.profile()
        };
        let lost = |losses| {
            let mut path = path(profile);
            path.conditions.losses = losses;
            (0..10_000)
                .filter(|at| path.carry(at * 100 * MS, 10) == Err(Loss::Random))
                .count()
        };
        assert!((340..=460).contains(&lost(true)), "lost {}", lost(true));
        assert_eq!(lost(false), 0);
    }

    #[test]
    fn an_outage_takes_each_packet_that_is_on_its_way() {
        let mut path = path(NetworkProfile {
            delay_ms: 100,
            gap: Some(GapSchedule::new(1_000, 500)),
            ..ProfileName::Clean.profile()
        });
        let window = GapWindow {
            start_ns: 1_000 * MS,
            end_ns: 1_500 * MS,
        };
        assert_eq!(path.carry(899 * MS, 10), Ok(999 * MS));
        assert_eq!(path.carry(900 * MS, 10), Err(Loss::Outage(Some(window))));
        assert_eq!(path.carry(1_499 * MS, 10), Err(Loss::Outage(Some(window))));
        assert_eq!(path.carry(1_500 * MS, 10), Ok(1_600 * MS));
        assert_eq!(path.answer(950 * MS), None);
        assert_eq!(path.answer(1_500 * MS), Some(1_600 * MS));
    }

    #[test]
    fn a_packet_after_a_freeze_does_not_wait_for_packets_that_the_freeze_took() {
        let profile = NetworkProfile {
            delay_ms: 100,
            rate_down_kbit: Some(200),
            ..ProfileName::Clean.profile()
        };
        let mut path = path(profile);
        let link = *path.conditions();
        for _ in 0..20 {
            path.carry(0, 1_448).expect("no loss");
        }
        assert_eq!(path.answer(1_000 * MS), Some(1_100 * MS));
        path.change(Conditions { frozen: true, ..link });
        path.change(link);
        // 1514 bytes take 60.56 ms at 200 kbit/s.
        assert_eq!(path.carry(10 * MS, 1_448), Ok(170_560_000));
        assert_eq!(path.answer(10 * MS), Some(110 * MS));
    }
}
