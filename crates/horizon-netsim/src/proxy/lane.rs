//! Queue of one direction of one connection, separate from sockets and threads.
//!
//! All times are virtual nanoseconds, so a test can drive a lane without a real clock.

use std::net::Shutdown;

use crate::path::Conditions;
use crate::profile::{Direction, NetworkProfile};
use crate::tcp::{Parcel, Payload, Sender};

/// Largest piece that a reader takes from a socket at once.
pub(super) const MAX_PIECE_BYTES: usize = 16_384;
/// Smallest free room that a reader uses: one segment. Less would cut a stream into ever smaller pieces.
const MIN_PIECE_BYTES: usize = 1_448;
/// Time that one piece takes at the rate of the link, so a sender gets room in small steps.
const PIECE_MS: u64 = 20;
/// Bytes that wait before a link with a rate, in addition to the bytes on their way.
const QUEUE_BYTES: usize = 64 * 1024;
/// Bytes that a lane without a rate may hold: a usual upper bound of a TCP window.
const UNLIMITED_RATE_BYTES: usize = 4 * 1024 * 1024;

/// Result of one look at a lane.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Step<T> {
    Ready(T),
    /// Look again at this time, or only after a change of state when `None`.
    Wait(Option<u64>),
}

pub(super) struct Lane {
    direction: Direction,
    sender: Sender,
    piece_bytes: usize,
    byte_limit: usize,
    held_bytes: usize,
    given_up: bool,
    closed: bool,
}

impl Lane {
    /// Returns the lane of a new connection. The client opens it, so its lane has the setup.
    pub(super) fn new(conditions: Conditions, direction: Direction, seed: u64, now_ns: u64) -> Self {
        let sender = match direction {
            Direction::Up => Sender::connect(conditions, direction, seed, now_ns),
            Direction::Down => Sender::new(conditions, direction, seed, now_ns),
        };
        Self {
            direction,
            sender,
            piece_bytes: piece_bytes(conditions.profile, direction),
            byte_limit: byte_limit(conditions.profile, direction),
            held_bytes: 0,
            given_up: false,
            closed: false,
        }
    }

    pub(super) fn change(&mut self, now_ns: u64, conditions: Conditions) {
        self.sender.change(now_ns, conditions);
        self.piece_bytes = piece_bytes(conditions.profile, self.direction);
        self.byte_limit = byte_limit(conditions.profile, self.direction);
    }

    pub(super) const fn is_frozen(&self) -> bool {
        self.sender.conditions().frozen
    }

    /// Returns how many bytes the reader may take from the sender now.
    pub(super) fn room(&self) -> Step<usize> {
        let free = self.byte_limit.saturating_sub(self.held_bytes);
        if free < MIN_PIECE_BYTES {
            Step::Wait(None)
        } else {
            Step::Ready(free.min(self.piece_bytes))
        }
    }

    pub(super) fn push_data(&mut self, now_ns: u64, bytes: Vec<u8>) {
        self.held_bytes += bytes.len();
        self.sender.push(now_ns, Payload::Data(bytes));
    }

    /// Sends the end of the stream after the last byte.
    ///
    /// A client that ends only its own direction still wants its data at the target, and the
    /// setup tries again after an outage. The client is gone when it ends in a freeze, or when
    /// it resets a connection that is not open: then no packet of it follows.
    pub(super) fn push_end(&mut self, now_ns: u64, how: Shutdown) {
        self.sender.push(now_ns, Payload::End(how));
        self.given_up |= self.sender.is_in_setup() && (self.is_frozen() || how == Shutdown::Both);
    }

    /// Returns whether the client left before its connection was open.
    pub(super) const fn is_given_up(&self) -> bool {
        self.given_up
    }

    /// Takes the next item that the receiver has now.
    pub(super) fn next_due(&mut self, now_ns: u64) -> Step<Parcel> {
        if self.is_frozen() {
            return Step::Wait(None);
        }
        let Some(parcel) = self.sender.receive(now_ns) else {
            return Step::Wait(self.sender.next_event_ns());
        };
        if let Payload::Data(bytes) = &parcel.payload {
            self.held_bytes -= bytes.len();
        }
        Step::Ready(parcel)
    }

    /// Ends the lane: its reader and its writer stop.
    pub(super) const fn close(&mut self) {
        self.closed = true;
    }

    pub(super) const fn is_closed(&self) -> bool {
        self.closed
    }
}

/// Bytes that the link carries in `time_ms`, or `None` without a rate.
fn bytes_in(profile: NetworkProfile, direction: Direction, time_ms: u64) -> Option<usize> {
    let kbit = profile.rate_kbit(direction)?;
    Some(usize::try_from(kbit.saturating_mul(time_ms) / 8).unwrap_or(usize::MAX))
}

fn piece_bytes(profile: NetworkProfile, direction: Direction) -> usize {
    bytes_in(profile, direction, PIECE_MS)
        .map_or(MAX_PIECE_BYTES, |bytes| bytes.clamp(MIN_PIECE_BYTES, MAX_PIECE_BYTES))
}

/// A link with a rate holds one round trip of data and a fixed queue before it.
fn byte_limit(profile: NetworkProfile, direction: Direction) -> usize {
    bytes_in(profile, direction, profile.delay_ms.saturating_mul(2)).map_or(UNLIMITED_RATE_BYTES, |in_flight| {
        in_flight.saturating_add(QUEUE_BYTES).min(UNLIMITED_RATE_BYTES)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::{GapSchedule, ProfileName};

    const MS: u64 = 1_000_000;

    fn on(profile: NetworkProfile) -> Conditions {
        Conditions {
            profile,
            gap: None,
            frozen: false,
            losses: true,
        }
    }

    fn slow(rate_kbit: u64) -> NetworkProfile {
        NetworkProfile {
            delay_ms: 100,
            rate_down_kbit: Some(rate_kbit),
            ..ProfileName::Clean.profile()
        }
    }

    fn lane(profile: NetworkProfile) -> Lane {
        Lane::new(on(profile), Direction::Down, 1, 0)
    }

    /// Fills the lane at time zero and returns the bytes that it took.
    fn fill(lane: &mut Lane) -> usize {
        let mut taken = 0;
        while let Step::Ready(room) = lane.room() {
            lane.push_data(0, vec![0; room]);
            taken += room;
        }
        taken
    }

    /// Moves the time to the next item and returns both.
    fn next(lane: &mut Lane, now_ns: &mut u64) -> Payload {
        loop {
            match lane.next_due(*now_ns) {
                Step::Ready(parcel) => return parcel.payload,
                Step::Wait(at_ns) => *now_ns = at_ns.expect("an item is on its way"),
            }
        }
    }

    #[test]
    fn a_slow_lane_takes_one_round_trip_and_the_queue() {
        let mut lane = lane(slow(120));
        let limit = 3_000 + QUEUE_BYTES;
        let taken = fill(&mut lane);
        assert!(taken <= limit && taken > limit - MIN_PIECE_BYTES, "took {taken}");
    }

    #[test]
    fn a_full_lane_gets_room_segment_by_segment() {
        let mut lane = lane(slow(120));
        fill(&mut lane);
        let mut now_ns = 0;
        next(&mut lane, &mut now_ns);
        for _ in 0..40 {
            let last_ns = now_ns;
            next(&mut lane, &mut now_ns);
            // One packet of 1514 bytes takes 101 ms at 120 kbit/s.
            assert!(now_ns - last_ns <= 101 * MS, "pause of {} ms", (now_ns - last_ns) / MS);
        }
        assert!(matches!(lane.room(), Step::Ready(_)));
    }

    #[test]
    fn a_frozen_lane_gives_nothing_and_keeps_its_data() {
        let mut lane = lane(slow(120));
        let taken = fill(&mut lane);
        let link = on(slow(120));
        lane.change(MS, Conditions { frozen: true, ..link });
        assert_eq!(lane.next_due(60_000 * MS), Step::Wait(None));
        lane.change(60_000 * MS, link);
        let mut now_ns = 60_000 * MS;
        let mut received = 0;
        while received < taken {
            let Payload::Data(bytes) = next(&mut lane, &mut now_ns) else {
                panic!("only data")
            };
            received += bytes.len();
        }
        assert_eq!(received, taken);
    }

    #[test]
    fn a_new_profile_changes_the_limit() {
        let mut lane = lane(slow(120));
        fill(&mut lane);
        lane.change(0, on(ProfileName::Clean.profile()));
        assert_eq!(lane.room(), Step::Ready(MAX_PIECE_BYTES));
    }

    /// Takes all items up to the end of the stream and returns their times in milliseconds.
    fn all_until_end(lane: &mut Lane, mut now_ns: u64) -> Vec<(u64, Payload)> {
        let mut seen = Vec::new();
        while !matches!(seen.last(), Some((_, Payload::End(_)))) {
            let payload = next(lane, &mut now_ns);
            seen.push((now_ns / MS, payload));
        }
        seen
    }

    fn request_at(at_ms: u64) -> Vec<(u64, Payload)> {
        vec![
            (at_ms, Payload::Open),
            (at_ms, Payload::Data(b"request".to_vec())),
            (at_ms, Payload::End(Shutdown::Write)),
        ]
    }

    #[test]
    fn a_client_that_leaves_in_a_freeze_never_opened_its_connection() {
        let link = on(slow(120));
        let mut lane = Lane::new(Conditions { frozen: true, ..link }, Direction::Up, 1, 0);
        assert!(!lane.is_given_up());
        lane.push_end(MS, Shutdown::Write);
        assert!(lane.is_given_up());

        let mut lane = Lane::new(link, Direction::Up, 1, 0);
        lane.push_data(0, b"request".to_vec());
        lane.push_end(MS, Shutdown::Write);
        assert!(!lane.is_given_up());
        assert_eq!(all_until_end(&mut lane, MS), request_at(300));
    }

    #[test]
    fn a_half_close_in_a_planned_gap_reaches_the_target_after_the_gap() {
        let link = Conditions {
            gap: Some(GapSchedule::new(10_000, 500)),
            ..on(slow(120))
        };
        // The gap from 10000 to 10500 ms takes the first setup packet. The next one leaves at 10950 ms.
        let mut lane = Lane::new(link, Direction::Up, 1, 9_950 * MS);
        lane.push_data(10_100 * MS, b"request".to_vec());
        lane.push_end(10_100 * MS, Shutdown::Write);
        assert!(!lane.is_given_up());
        assert_eq!(all_until_end(&mut lane, 10_100 * MS), request_at(11_250));
    }

    #[test]
    fn a_half_close_outside_a_freeze_reaches_the_target_after_the_freeze() {
        let link = on(slow(120));
        // The setup starts again at 1000 ms.
        for end_ms in [10, 600] {
            let mut lane = Lane::new(link, Direction::Up, 1, 0);
            if end_ms == 10 {
                lane.push_data(10 * MS, b"request".to_vec());
                lane.push_end(10 * MS, Shutdown::Write);
            }
            lane.change(50 * MS, Conditions { frozen: true, ..link });
            lane.change(500 * MS, link);
            if end_ms == 600 {
                lane.push_data(600 * MS, b"request".to_vec());
                lane.push_end(600 * MS, Shutdown::Write);
            }
            assert!(!lane.is_given_up(), "end at {end_ms} ms");
            assert_eq!(all_until_end(&mut lane, 600 * MS), request_at(1_300));
        }
    }

    #[test]
    fn a_reset_before_the_connection_is_open_never_reaches_the_target() {
        let link = Conditions {
            gap: Some(GapSchedule::new(10_000, 500)),
            ..on(slow(120))
        };
        for reset_ms in [9_960, 10_100, 10_700] {
            let mut lane = Lane::new(link, Direction::Up, 1, 9_950 * MS);
            lane.push_end(reset_ms * MS, Shutdown::Both);
            assert!(lane.is_given_up(), "reset at {reset_ms} ms");
        }

        // The setup packet has its answer at 200 ms, so the client has an open connection.
        let mut lane = Lane::new(on(slow(120)), Direction::Up, 1, 0);
        lane.push_end(200 * MS, Shutdown::Both);
        assert!(!lane.is_given_up());
    }
}
