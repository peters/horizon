//! A TCP sender with one stream, on virtual time.
//!
//! The proxy carries bytes over TCP, so it cannot lose a packet. This model decides when the
//! bytes would arrive over a link that does: it cuts the stream into segments, keeps the
//! congestion window, and sends a lost segment again after the proof of the loss or after the
//! retransmission timeout. The receiver gets the stream in order, so one lost segment holds
//! back all data behind it.

mod window;

use std::collections::{BTreeSet, VecDeque};
use std::net::Shutdown;

use crate::model::{ChunkDecision, GapWindow, SEGMENT_BYTES};
use crate::path::{Conditions, Loss, Path};
use crate::profile::Direction;
use window::Window;

const NS_PER_MS: u64 = 1_000_000;
/// Later transmissions whose acknowledgement proves a loss.
const LOSS_PROOF: usize = 3;
const MAX_TIMEOUT_MS: u64 = 120_000;
/// First timeout of a connection setup, before the sender knows the round trip time.
const SETUP_TIMEOUT_MS: u64 = 1_000;
/// Timeouts of a connection setup before their time doubles.
const EQUAL_SETUP_TIMEOUTS: u32 = 5;

/// What a segment brings to the receiver.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Payload {
    /// The connection setup is complete at the receiver.
    Open,
    Data(Vec<u8>),
    /// The sender ended its stream: how the receiver's socket closes after the data.
    End(Shutdown),
}

impl Payload {
    fn len(&self) -> usize {
        match self {
            Self::Data(bytes) => bytes.len(),
            Self::Open | Self::End(_) => 0,
        }
    }
}

/// A payload that arrived in order.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Parcel {
    pub(crate) payload: Payload,
    pub(crate) decision: ChunkDecision,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    /// Waits for room in the window, for the first or for another transmission.
    Waiting,
    InFlight,
    Acknowledged,
}

struct Segment {
    /// Empty after the delivery, and in the first packet of a connection setup.
    payload: Option<Payload>,
    bytes: u64,
    pushed_ns: u64,
    sent_ns: u64,
    transmissions: u32,
    state: State,
    arrived: bool,
    /// The random loss took a transmission.
    stalled: bool,
    /// A planned gap took a transmission.
    gap: Option<GapWindow>,
}

/// A segment on its way to the receiver, or its acknowledgement on the way back.
struct Packet {
    index: u64,
    /// Number of the transmission.
    order: u64,
    arrival_ns: u64,
}

struct Acknowledgement {
    packet: Packet,
    /// The receiver has every segment below this one.
    all_below: u64,
}

enum Event {
    Arrival,
    Acknowledgement,
    Timeout,
}

pub(crate) struct Sender {
    path: Path,
    window: Window,
    now_ns: u64,

    /// Segments from the first one without an acknowledgement.
    segments: VecDeque<Segment>,
    first_index: u64,
    /// The first segment that was never on the path.
    first_unsent: u64,
    next_delivery: u64,
    waiting: BTreeSet<u64>,
    in_flight: u64,

    next_order: u64,
    packets: VecDeque<Packet>,
    acknowledgements: VecDeque<Acknowledgement>,
    /// Order and index of the transmissions without an acknowledgement.
    unconfirmed: VecDeque<(u64, u64)>,
    /// Orders of the latest acknowledged transmissions, highest first.
    confirmed: [u64; LOSS_PROOF],

    timer_start_ns: u64,
    timeouts: u32,
    round_trip_ns: u64,
    /// Until this segment is acknowledged, further losses belong to the same event.
    recovery_end: u64,
    is_setup: bool,
    was_cut_in_setup: bool,

    last_gap: Option<GapWindow>,
    delivered: VecDeque<Parcel>,
}

impl Sender {
    /// Returns a sender on an open connection.
    pub(crate) fn new(conditions: Conditions, direction: Direction, seed: u64, now_ns: u64) -> Self {
        Self {
            path: Path::new(conditions, direction, seed),
            window: Window::new(),
            now_ns,
            segments: VecDeque::new(),
            first_index: 0,
            first_unsent: 0,
            next_delivery: 0,
            waiting: BTreeSet::new(),
            in_flight: 0,
            next_order: 1,
            packets: VecDeque::new(),
            acknowledgements: VecDeque::new(),
            unconfirmed: VecDeque::new(),
            confirmed: [0; LOSS_PROOF],
            timer_start_ns: now_ns,
            timeouts: 0,
            round_trip_ns: 0,
            recovery_end: 0,
            is_setup: false,
            was_cut_in_setup: false,
            last_gap: None,
            delivered: VecDeque::new(),
        }
    }

    /// Returns a sender that opens its connection first: one round trip before the first data.
    pub(crate) fn connect(conditions: Conditions, direction: Direction, seed: u64, now_ns: u64) -> Self {
        let mut sender = Self::new(conditions, direction, seed, now_ns);
        sender.window = Window::for_setup();
        sender.is_setup = true;
        sender.append(None);
        sender.append(Some(Payload::Open));
        sender.send(false);
        sender
    }

    pub(crate) const fn conditions(&self) -> &Conditions {
        self.path.conditions()
    }

    pub(crate) fn change(&mut self, now_ns: u64, conditions: Conditions) {
        self.advance(now_ns);
        self.path.change(conditions);
        if conditions.frozen {
            self.was_cut_in_setup |= self.is_setup;
            self.packets.clear();
            self.acknowledgements.clear();
        }
    }

    /// Takes data or the end of the stream from the application.
    pub(crate) fn push(&mut self, now_ns: u64, payload: Payload) {
        self.advance(now_ns);
        let idle_ns = self.now_ns.saturating_sub(self.timer_start_ns);
        if self.segments.is_empty() && idle_ns > self.timeout_ns() {
            self.window.restarted();
        }
        match payload {
            Payload::Data(bytes) => self.append_data(&bytes),
            other => self.append(Some(other)),
        }
        self.send(false);
    }

    /// Returns whether the end of the stream is the last item and is not delivered.
    pub(crate) fn holds_end(&self) -> bool {
        matches!(
            self.segments.back(),
            Some(Segment {
                payload: Some(Payload::End(_)),
                ..
            })
        )
    }

    /// Returns whether an outage took a packet of the connection setup.
    pub(crate) const fn was_cut_in_setup(&self) -> bool {
        self.was_cut_in_setup
    }

    /// Takes the next payload that the receiver has at `now_ns`.
    pub(crate) fn receive(&mut self, now_ns: u64) -> Option<Parcel> {
        self.advance(now_ns);
        self.delivered.pop_front()
    }

    /// Returns when the state changes next without a new call.
    pub(crate) fn next_event_ns(&self) -> Option<u64> {
        self.next_event().map(|(at_ns, _)| at_ns)
    }

    fn next_event(&self) -> Option<(u64, Event)> {
        let arrival = self.packets.front().map(|packet| packet.arrival_ns);
        let answer = self.acknowledgements.front().map(|ack| ack.packet.arrival_ns);
        match (arrival, answer) {
            (Some(at_ns), None) => Some((at_ns, Event::Arrival)),
            (Some(at_ns), Some(answer_ns)) if at_ns <= answer_ns => Some((at_ns, Event::Arrival)),
            (_, Some(at_ns)) => Some((at_ns, Event::Acknowledgement)),
            (None, None) if self.in_flight > 0 => {
                let at_ns = self.timer_start_ns.saturating_add(self.timeout_ns());
                Some((at_ns.max(self.now_ns), Event::Timeout))
            }
            (None, None) => None,
        }
    }

    /// Runs all events up to `now_ns`.
    fn advance(&mut self, now_ns: u64) {
        while let Some((at_ns, event)) = self.next_event()
            && at_ns <= now_ns
        {
            self.now_ns = at_ns;
            match event {
                Event::Arrival => self.arrive(),
                Event::Acknowledgement => self.confirm(),
                Event::Timeout => self.time_out(),
            }
        }
        self.now_ns = self.now_ns.max(now_ns);
    }

    fn timeout_ns(&self) -> u64 {
        let (first_ms, doublings) = if self.is_setup {
            (
                SETUP_TIMEOUT_MS,
                (self.timeouts + 1).saturating_sub(EQUAL_SETUP_TIMEOUTS),
            )
        } else {
            let profile = self.path.conditions().profile;
            let queue_ms = (self.round_trip_ns / NS_PER_MS).saturating_sub(profile.delay_ms.saturating_mul(2));
            (
                profile.retransmission_timeout_ms().saturating_add(queue_ms),
                self.timeouts,
            )
        };
        let timeout_ms = first_ms.saturating_mul(1 << doublings.min(20));
        timeout_ms.min(MAX_TIMEOUT_MS) * NS_PER_MS
    }

    fn next_index(&self) -> u64 {
        self.first_index + self.segments.len() as u64
    }

    fn segment_mut(&mut self, index: u64) -> Option<&mut Segment> {
        let offset = usize::try_from(index.checked_sub(self.first_index)?).ok()?;
        self.segments.get_mut(offset)
    }

    /// Cuts data into segments. Data that waits joins the segment before it, as in a kernel.
    fn append_data(&mut self, mut bytes: &[u8]) {
        let limit = usize::try_from(SEGMENT_BYTES).unwrap_or(usize::MAX);
        if let Some(Segment {
            payload: Some(Payload::Data(waiting)),
            bytes: segment_bytes,
            transmissions: 0,
            ..
        }) = self.segments.back_mut()
        {
            let (joins, rest) = bytes.split_at(bytes.len().min(limit.saturating_sub(waiting.len())));
            waiting.extend_from_slice(joins);
            *segment_bytes += joins.len() as u64;
            bytes = rest;
        }
        for piece in bytes.chunks(limit) {
            self.append(Some(Payload::Data(piece.to_vec())));
        }
    }

    fn append(&mut self, payload: Option<Payload>) {
        self.waiting.insert(self.next_index());
        self.segments.push_back(Segment {
            bytes: payload.as_ref().map_or(0, |payload| payload.len() as u64),
            payload,
            pushed_ns: self.now_ns,
            sent_ns: self.now_ns,
            transmissions: 0,
            state: State::Waiting,
            arrived: false,
            stalled: false,
            gap: None,
        });
    }

    /// Sends waiting segments, oldest first, while the window has room.
    fn send(&mut self, mut force_one: bool) {
        while self.in_flight < self.window.segments() || force_one {
            force_one = false;
            let Some(index) = self.waiting.pop_first() else { return };
            self.transmit(index);
        }
    }

    fn transmit(&mut self, index: u64) {
        let now_ns = self.now_ns;
        let order = self.next_order;
        let Some(segment) = self.segment_mut(index) else { return };
        segment.state = State::InFlight;
        segment.sent_ns = now_ns;
        segment.transmissions = segment.transmissions.saturating_add(1);
        let bytes = segment.bytes;
        if self.in_flight == 0 {
            self.timer_start_ns = now_ns;
        }
        self.first_unsent = self.first_unsent.max(index + 1);
        self.next_order += 1;
        self.in_flight += 1;
        self.unconfirmed.push_back((order, index));
        match self.path.carry(now_ns, bytes) {
            Ok(arrival_ns) => self.packets.push_back(Packet {
                index,
                order,
                arrival_ns,
            }),
            Err(Loss::Random) => {
                if let Some(segment) = self.segment_mut(index) {
                    segment.stalled = true;
                }
            }
            Err(Loss::Outage(gap)) => {
                self.was_cut_in_setup |= self.is_setup;
                if let Some(segment) = self.segment_mut(index) {
                    segment.gap = gap.or(segment.gap);
                }
            }
        }
    }

    fn arrive(&mut self) {
        let Some(packet) = self.packets.pop_front() else { return };
        if let Some(segment) = self.segment_mut(packet.index) {
            segment.arrived = true;
        }
        self.deliver();
        if let Some(arrival_ns) = self.path.answer(self.now_ns) {
            self.acknowledgements.push_back(Acknowledgement {
                packet: Packet { arrival_ns, ..packet },
                all_below: self.next_delivery,
            });
        }
    }

    /// Gives the receiver all segments that have no hole before them.
    fn deliver(&mut self) {
        while let Some(segment) = self.segment_mut(self.next_delivery)
            && segment.arrived
        {
            let (gap, stalled, pushed_ns) = (segment.gap, segment.stalled, segment.pushed_ns);
            let payload = segment.payload.take();
            self.next_delivery += 1;
            let Some(payload) = payload else { continue };
            let entered_new_gap = gap.is_some() && gap != self.last_gap;
            self.last_gap = gap.or(self.last_gap);
            self.delivered.push_back(Parcel {
                payload,
                decision: ChunkDecision {
                    depart_ns: self.now_ns,
                    applied_delay_ms: self.now_ns.saturating_sub(pushed_ns) / NS_PER_MS,
                    stalled,
                    entered_new_gap,
                    gap_window: gap,
                },
            });
        }
    }

    fn confirm(&mut self) {
        let Some(Acknowledgement { packet, all_below }) = self.acknowledgements.pop_front() else {
            return;
        };
        self.timer_start_ns = self.now_ns;
        self.timeouts = 0;
        self.confirmed.rotate_right(1);
        self.confirmed[0] = packet.order;

        let mut count = u64::from(self.acknowledge(packet.index));
        for index in self.first_index..all_below {
            count += u64::from(self.acknowledge(index));
        }
        while self
            .segments
            .front()
            .is_some_and(|segment| segment.state == State::Acknowledged)
        {
            self.segments.pop_front();
            self.first_index += 1;
        }
        if self.is_setup {
            self.is_setup = false;
            self.window = Window::new();
        } else if !self.waiting.is_empty() {
            // The window grows only when it is the limit.
            self.window.acknowledged(count);
        }
        let is_new_loss = self.find_losses();
        self.send(is_new_loss);
    }

    /// Returns whether the segment had no acknowledgement before.
    fn acknowledge(&mut self, index: u64) -> bool {
        let now_ns = self.now_ns;
        let Some(segment) = self.segment_mut(index) else {
            return false;
        };
        let state = std::mem::replace(&mut segment.state, State::Acknowledged);
        // The answer to one of several transmissions says nothing about the round trip.
        let round_trip_ns = (segment.transmissions == 1).then(|| now_ns.saturating_sub(segment.sent_ns));
        match state {
            State::Acknowledged => return false,
            State::InFlight => self.in_flight -= 1,
            State::Waiting => {
                self.waiting.remove(&index);
            }
        }
        self.round_trip_ns = round_trip_ns.unwrap_or(self.round_trip_ns);
        true
    }

    /// Lets proven losses wait for another transmission. Returns whether a new loss event starts.
    fn find_losses(&mut self) -> bool {
        let proof = self.confirmed[LOSS_PROOF - 1];
        let mut found = false;
        while let Some(&(order, index)) = self.unconfirmed.front() {
            let is_open = self
                .segment_mut(index)
                .is_some_and(|segment| segment.state == State::InFlight);
            if is_open && order >= proof {
                break;
            }
            self.unconfirmed.pop_front();
            found |= self.wait_again(index);
        }
        let is_new = found && self.first_index >= self.recovery_end;
        if is_new {
            self.window.lost();
            self.recovery_end = self.first_unsent;
        }
        is_new
    }

    fn wait_again(&mut self, index: u64) -> bool {
        let Some(segment) = self
            .segment_mut(index)
            .filter(|segment| segment.state == State::InFlight)
        else {
            return false;
        };
        segment.state = State::Waiting;
        self.in_flight -= 1;
        self.waiting.insert(index)
    }

    fn time_out(&mut self) {
        if self.timeouts == 0 {
            self.window.lost();
        }
        self.window.timed_out();
        self.timeouts = self.timeouts.saturating_add(1);
        self.recovery_end = self.first_unsent;
        while let Some((_, index)) = self.unconfirmed.pop_front() {
            self.wait_again(index);
        }
        self.send(false);
    }
}

#[cfg(test)]
mod tests;
