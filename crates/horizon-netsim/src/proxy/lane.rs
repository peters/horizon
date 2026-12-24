//! Queue of one direction of one connection, separate from sockets and threads.
//!
//! All times are virtual nanoseconds, so a test can drive a lane without a real clock.

use std::collections::VecDeque;
use std::net::Shutdown;

use crate::model::{ChunkDecision, DirectionShaper};
use crate::profile::{Direction, GapSchedule, NetworkProfile};

/// Largest piece that a reader takes from a socket at once.
pub(super) const MAX_PIECE_BYTES: usize = 16_384;
/// Smallest free room that a reader uses: one segment. Less would cut a stream into ever smaller pieces.
const MIN_PIECE_BYTES: usize = 1_448;
/// Time that one piece takes at the rate of the link, so a sender gets room in small steps.
const PIECE_MS: u64 = 20;
/// Pieces that a lane may hold.
const MAX_QUEUED_PIECES: usize = 256;
/// Bytes that wait before a link with a rate, in addition to the bytes on their way.
const QUEUE_BYTES: usize = 64 * 1024;
/// Bytes that a lane without a rate may hold: a usual upper bound of a TCP window.
const UNLIMITED_RATE_BYTES: usize = 4 * 1024 * 1024;

/// One item on its way to the receiver.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Parcel {
    Data {
        bytes: Vec<u8>,
        decision: ChunkDecision,
    },
    /// The sender ended its stream: how the receiver's socket closes after the data.
    End(Shutdown),
}

/// Result of one look at a lane.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Step<T> {
    Ready(T),
    /// Look again at this time, or only after a change of state when `None`.
    Wait(Option<u64>),
}

pub(super) struct Lane {
    direction: Direction,
    shaper: DirectionShaper,
    piece_bytes: usize,
    byte_limit: usize,
    queue: VecDeque<Parcel>,
    held_bytes: usize,
    closed: bool,
}

impl Lane {
    pub(super) fn new(profile: NetworkProfile, direction: Direction, seed: u64, gap: Option<GapSchedule>) -> Self {
        Self {
            direction,
            shaper: DirectionShaper::new(profile, direction, seed, gap),
            piece_bytes: piece_bytes(profile, direction),
            byte_limit: byte_limit(profile, direction),
            queue: VecDeque::new(),
            held_bytes: 0,
            closed: false,
        }
    }

    /// Changes the link for the data that enters from now on.
    pub(super) fn set_profile(&mut self, profile: NetworkProfile, gap: Option<GapSchedule>) {
        self.shaper.set_profile(profile, self.direction, gap);
        self.piece_bytes = piece_bytes(profile, self.direction);
        self.byte_limit = byte_limit(profile, self.direction);
    }

    /// Returns how many bytes the reader may take from the sender now.
    pub(super) fn room(&self) -> Step<usize> {
        let free = self.byte_limit.saturating_sub(self.held_bytes);
        if free < MIN_PIECE_BYTES || self.queue.len() >= MAX_QUEUED_PIECES {
            Step::Wait(None)
        } else {
            Step::Ready(free.min(self.piece_bytes))
        }
    }

    pub(super) fn push_data(&mut self, now_ns: u64, bytes: Vec<u8>, stalls_enabled: bool) {
        let decision = self.shaper.schedule_chunk(now_ns, bytes.len() as u64, stalls_enabled);
        self.held_bytes += bytes.len();
        self.queue.push_back(Parcel::Data { bytes, decision });
    }

    /// Queues the end of the stream, which follows the last byte at once.
    pub(super) fn push_end(&mut self, how: Shutdown) {
        self.queue.push_back(Parcel::End(how));
    }

    /// Returns whether the sender has ended its stream and the end still waits here.
    pub(super) fn holds_end(&self) -> bool {
        matches!(self.queue.back(), Some(Parcel::End(_)))
    }

    /// Takes the next item that passes to the receiver now.
    pub(super) fn next_due(&mut self, now_ns: u64) -> Step<Parcel> {
        match self.queue.front() {
            None => return Step::Wait(None),
            Some(Parcel::Data { decision, .. }) if decision.depart_ns > now_ns => {
                return Step::Wait(Some(decision.depart_ns));
            }
            Some(_) => {}
        }
        let Some(parcel) = self.queue.pop_front() else {
            return Step::Wait(None);
        };
        if let Parcel::Data { bytes, .. } = &parcel {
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
    use crate::profile::ProfileName;

    const MS: u64 = 1_000_000;

    fn lane(profile: NetworkProfile) -> Lane {
        Lane::new(profile, Direction::Up, 1, None)
    }

    fn slow(rate_kbit: u64) -> NetworkProfile {
        NetworkProfile {
            delay_ms: 100,
            rate_up_kbit: Some(rate_kbit),
            ..ProfileName::Clean.profile()
        }
    }

    /// Fills the lane at time zero and returns the bytes that it took.
    fn fill(lane: &mut Lane) -> usize {
        let mut taken = 0;
        while let Step::Ready(room) = lane.room() {
            lane.push_data(0, vec![0; room], true);
            taken += room;
        }
        taken
    }

    #[test]
    fn a_slow_lane_takes_one_round_trip_and_the_queue() {
        let mut lane = lane(slow(120));
        let limit = 3_000 + QUEUE_BYTES;
        let taken = fill(&mut lane);
        assert!(taken <= limit && taken > limit - MIN_PIECE_BYTES, "took {taken}");
    }

    #[test]
    fn a_full_lane_gets_room_piece_by_piece() {
        let mut lane = lane(slow(120));
        fill(&mut lane);
        let mut now_ns = 0;
        let mut last_ns = None;
        for _ in 0..40 {
            while let Step::Wait(at) = lane.next_due(now_ns) {
                now_ns = at.expect("a departure time");
            }
            if let Some(last) = last_ns.replace(now_ns) {
                // One segment of 1448 bytes takes 97 ms at 120 kbit/s.
                assert!(now_ns - last <= 97 * MS, "pause of {} ms", (now_ns - last) / MS);
            }
        }
        assert!(matches!(lane.room(), Step::Ready(_)));
    }

    #[test]
    fn short_writes_stop_at_the_piece_limit() {
        let mut lane = lane(slow(120));
        for _ in 0..MAX_QUEUED_PIECES {
            assert!(matches!(lane.room(), Step::Ready(_)));
            lane.push_data(0, vec![0; 10], true);
        }
        assert_eq!(lane.room(), Step::Wait(None));
    }

    #[test]
    fn the_end_of_the_stream_leaves_after_the_data() {
        let mut lane = lane(slow(120));
        lane.push_data(0, vec![1, 2, 3], true);
        lane.push_end(Shutdown::Write);
        assert!(lane.holds_end());
        assert_eq!(lane.next_due(0), Step::Wait(Some(100 * MS)));
        assert!(matches!(
            lane.next_due(100 * MS),
            Step::Ready(Parcel::Data { bytes, .. }) if bytes == [1, 2, 3]
        ));
        assert_eq!(lane.next_due(100 * MS), Step::Ready(Parcel::End(Shutdown::Write)));
        assert_eq!(lane.next_due(100 * MS), Step::Wait(None));
    }

    #[test]
    fn a_new_profile_keeps_the_order_and_changes_the_limit() {
        let mut lane = lane(slow(120));
        fill(&mut lane);
        lane.set_profile(ProfileName::Clean.profile(), None);
        assert_eq!(lane.room(), Step::Ready(MAX_PIECE_BYTES));
        lane.push_data(0, vec![9], true);
        let mut last_ns = 0;
        for parcel in lane.queue {
            let Parcel::Data { decision, .. } = parcel else {
                panic!("only data")
            };
            assert!(decision.depart_ns >= last_ns);
            last_ns = decision.depart_ns;
        }
    }
}
