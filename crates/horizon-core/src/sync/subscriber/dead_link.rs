use std::collections::BTreeMap;
use std::fmt;
use std::time::{Duration, Instant};

/// Multiplier applied to the hub RTT when choosing the dead-link probe delay.
pub const DEAD_LINK_PROBE_RTT_MULTIPLIER: u32 = 3;
/// Minimum delay before probing unacknowledged input and waiting for any reply.
pub const MIN_ACK_PROBE_AFTER: Duration = Duration::from_millis(1_500);
/// Maximum delay (and fallback with no hub RTT samples) for dead-link probing.
pub const MAX_ACK_PROBE_AFTER: Duration = Duration::from_secs(6);
/// Least time that the hub gets for an answer when a `Ping` is already on its way. An input without such a `Ping` gets
/// the same time: the delay before the probe and the wait for the reply.
const MIN_ANSWER_WAIT: Duration = MIN_ACK_PROBE_AFTER.saturating_mul(2);
/// Human-readable reason shown in status and logs when a dead-link probe times out.
pub const DEAD_LINK_REASON_MESSAGE: &str = "no answer from the hub";

/// Computes `ack_probe_after = clamp(3 * hub_rtt, 1.5 s, 6 s)`,
/// using [`MAX_ACK_PROBE_AFTER`] when there are no RTT samples.
#[must_use]
pub fn ack_probe_after(hub_rtt: Option<Duration>) -> Duration {
    match hub_rtt {
        Some(rtt) => rtt
            .saturating_mul(DEAD_LINK_PROBE_RTT_MULTIPLIER)
            .clamp(MIN_ACK_PROBE_AFTER, MAX_ACK_PROBE_AFTER),
        None => MAX_ACK_PROBE_AFTER,
    }
}

/// Typed reason a subscriber session ended early after an unanswered dead-link probe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeadLinkReason {
    pub probe_after: Duration,
    pub wait_elapsed: Duration,
}

impl fmt::Display for DeadLinkReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(DEAD_LINK_REASON_MESSAGE)
    }
}

/// Action returned by [`DeadLinkProbe::evaluate`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeadLinkAction {
    /// No probe or disconnect needed yet.
    None,
    /// Send a probe `Ping` immediately.
    SendProbePing,
    /// End the session immediately as a dead link.
    DeclareDead(DeadLinkReason),
}

/// A question to the hub, asked at `asked_at`. The link is dead when no answer arrives within `dead_after`.
#[derive(Clone, Copy, Debug)]
struct ActiveProbe {
    asked_at: Instant,
    dead_after: Duration,
}

impl ActiveProbe {
    fn evaluate(self, now: Instant) -> DeadLinkAction {
        let wait_elapsed = now.saturating_duration_since(self.asked_at);
        if wait_elapsed < self.dead_after {
            return DeadLinkAction::None;
        }
        DeadLinkAction::DeclareDead(DeadLinkReason {
            probe_after: self.dead_after,
            wait_elapsed,
        })
    }
}

/// Per-session dead-link probe state for unacknowledged outbound inputs.
///
/// All timestamps are injected monotonic [`Instant`] values so the rule is
/// deterministic and immune to wall-clock jumps.
#[derive(Debug, Default)]
pub struct DeadLinkProbe {
    unacked_sent_at: BTreeMap<u64, Instant>,
    active_probe: Option<ActiveProbe>,
    last_probe_sent_at: Option<Instant>,
}

impl DeadLinkProbe {
    pub fn record_input_sent(&mut self, input_seq: u64, now: Instant) {
        self.unacked_sent_at.entry(input_seq).or_insert(now);
    }

    pub fn record_input_acked(&mut self, input_seq: u64) {
        self.unacked_sent_at.remove(&input_seq);
        if self.unacked_sent_at.is_empty() {
            self.active_probe = None;
        }
    }

    pub fn record_input_acked_through(&mut self, acked_input_seq: u64) {
        self.unacked_sent_at.retain(|&seq, _| seq > acked_input_seq);
        if self.unacked_sent_at.is_empty() {
            self.active_probe = None;
        }
    }

    pub fn retain_unacked(&mut self, mut is_still_unacked: impl FnMut(u64) -> bool) {
        self.unacked_sent_at.retain(|&seq, _| is_still_unacked(seq));
        if self.unacked_sent_at.is_empty() {
            self.active_probe = None;
        }
    }

    /// Any inbound frame proves the return path is alive and clears an active probe.
    /// Does not clear `last_probe_sent_at`, so a hub cannot force more than one probe
    /// ping per `ack_probe_after`.
    pub fn record_inbound_frame(&mut self) {
        self.active_probe = None;
    }

    pub fn record_probe_ping_sent(&mut self, sent_at: Instant, probe_after: Duration) {
        self.active_probe = Some(ActiveProbe {
            asked_at: sent_at,
            dead_after: probe_after,
        });
        self.last_probe_sent_at = Some(sent_at);
    }

    #[must_use]
    pub fn oldest_unacked_at(&self) -> Option<Instant> {
        self.unacked_sent_at.values().min().copied()
    }

    /// Evaluates whether the session should send a probe `Ping` or end as a dead link.
    #[must_use]
    pub fn evaluate(
        &mut self,
        now: Instant,
        hub_rtt: Option<Duration>,
        ping_in_flight: Option<Instant>,
        last_inbound_at: Instant,
    ) -> DeadLinkAction {
        let Some(oldest) = self.oldest_unacked_at() else {
            self.active_probe = None;
            return DeadLinkAction::None;
        };
        if let Some(probe) = self.active_probe {
            return probe.evaluate(now);
        }
        let probe_after = ack_probe_after(hub_rtt);
        if now.saturating_duration_since(oldest) < probe_after {
            return DeadLinkAction::None;
        }
        if let Some(in_flight_sent_at) = ping_in_flight {
            // The `Ping` and the input are both questions to the hub, and the older one gets its answer first.
            let asked_at = in_flight_sent_at.min(oldest);
            let dead_at = (in_flight_sent_at.max(last_inbound_at) + probe_after).max(asked_at + MIN_ANSWER_WAIT);
            let probe = ActiveProbe {
                asked_at,
                dead_after: dead_at.saturating_duration_since(asked_at),
            };
            self.active_probe = Some(probe);
            return probe.evaluate(now);
        }
        if let Some(last) = self.last_probe_sent_at
            && now.saturating_duration_since(last) < probe_after
        {
            return DeadLinkAction::None;
        }
        DeadLinkAction::SendProbePing
    }

    /// Returns how long the poll loop may sleep before the next dead-link deadline,
    /// or `None` when no unacknowledged input is waiting.
    #[must_use]
    pub fn next_deadline(
        &self,
        now: Instant,
        hub_rtt: Option<Duration>,
        ping_in_flight: Option<Instant>,
    ) -> Option<Duration> {
        let oldest = self.oldest_unacked_at()?;
        if let Some(probe) = self.active_probe {
            return Some(
                probe
                    .dead_after
                    .saturating_sub(now.saturating_duration_since(probe.asked_at)),
            );
        }
        let probe_after = ack_probe_after(hub_rtt);
        let until_old = probe_after.saturating_sub(now.saturating_duration_since(oldest));
        if ping_in_flight.is_none()
            && let Some(last) = self.last_probe_sent_at
        {
            let until_cooldown = probe_after.saturating_sub(now.saturating_duration_since(last));
            return Some(until_old.max(until_cooldown));
        }
        Some(until_old)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ms(val: u64) -> Duration {
        Duration::from_millis(val)
    }

    #[test]
    fn ack_probe_after_clamps_to_bounds_and_uses_upper_bound_without_samples() {
        assert_eq!(ack_probe_after(None), MAX_ACK_PROBE_AFTER);
        assert_eq!(ack_probe_after(Some(Duration::ZERO)), MIN_ACK_PROBE_AFTER);
        assert_eq!(ack_probe_after(Some(ms(200))), MIN_ACK_PROBE_AFTER);
        assert_eq!(ack_probe_after(Some(ms(500))), MIN_ACK_PROBE_AFTER);
        assert_eq!(ack_probe_after(Some(ms(1_000))), ms(3_000));
        assert_eq!(ack_probe_after(Some(ms(2_000))), MAX_ACK_PROBE_AFTER);
        assert_eq!(ack_probe_after(Some(ms(5_000))), MAX_ACK_PROBE_AFTER);
        assert_eq!(ack_probe_after(Some(Duration::MAX)), MAX_ACK_PROBE_AFTER);
    }

    #[test]
    fn no_probe_when_idle_or_when_input_is_acked_in_time() {
        let t0 = Instant::now();
        let mut probe = DeadLinkProbe::default();
        let rtt = Some(ms(100)); // ack_probe_after = 1.5 s

        assert_eq!(probe.evaluate(t0, rtt, None, t0), DeadLinkAction::None);
        assert_eq!(probe.next_deadline(t0, rtt, None), None);

        probe.record_input_sent(1, t0);
        assert_eq!(probe.evaluate(t0 + ms(1_499), rtt, None, t0), DeadLinkAction::None);
        assert_eq!(probe.next_deadline(t0 + ms(1_400), rtt, None), Some(ms(100)));

        probe.record_input_acked(1);
        assert_eq!(probe.evaluate(t0 + ms(10_000), rtt, None, t0), DeadLinkAction::None);
        assert_eq!(probe.next_deadline(t0 + ms(10_000), rtt, None), None);
    }

    #[test]
    fn probes_after_ack_probe_after_and_declares_dead_without_reply() {
        let t0 = Instant::now();
        let mut probe = DeadLinkProbe::default();
        let rtt = Some(ms(800)); // 3 * 800 ms = 2.4 s
        let expected_after = ms(2_400);

        probe.record_input_sent(1, t0);
        probe.record_input_sent(2, t0 + ms(500));

        assert_eq!(probe.evaluate(t0 + ms(2_399), rtt, None, t0), DeadLinkAction::None);
        assert_eq!(
            probe.evaluate(t0 + expected_after, rtt, None, t0),
            DeadLinkAction::SendProbePing
        );

        let probe_sent = t0 + expected_after;
        probe.record_probe_ping_sent(probe_sent, expected_after);

        assert_eq!(
            probe.next_deadline(probe_sent + ms(1_000), rtt, Some(probe_sent)),
            Some(ms(1_400))
        );
        assert_eq!(
            probe.evaluate(probe_sent + ms(2_399), rtt, Some(probe_sent), t0),
            DeadLinkAction::None
        );
        assert_eq!(
            probe.evaluate(probe_sent + expected_after, rtt, Some(probe_sent), t0),
            DeadLinkAction::DeclareDead(DeadLinkReason {
                probe_after: expected_after,
                wait_elapsed: expected_after,
            })
        );
        assert_eq!(
            DeadLinkReason {
                probe_after: expected_after,
                wait_elapsed: expected_after,
            }
            .to_string(),
            DEAD_LINK_REASON_MESSAGE
        );
    }

    #[test]
    fn any_inbound_frame_clears_active_probe_and_rate_limits_next_probe() {
        let t0 = Instant::now();
        let mut probe = DeadLinkProbe::default();
        let rtt = Some(ms(100)); // ack_probe_after = 1.5 s

        probe.record_input_sent(1, t0);
        let probe_sent = t0 + ms(1_500);
        assert_eq!(probe.evaluate(probe_sent, rtt, None, t0), DeadLinkAction::SendProbePing);
        probe.record_probe_ping_sent(probe_sent, ms(1_500));

        // An inbound frame (for example a screen snapshot or Pong without InputAck) clears the probe.
        let frame_at = probe_sent + ms(200);
        probe.record_inbound_frame();
        assert_eq!(probe.evaluate(frame_at, rtt, None, frame_at), DeadLinkAction::None);

        // Even though input 1 is still unacked, no second probe may fire before ack_probe_after.
        assert_eq!(
            probe.evaluate(probe_sent + ms(1_499), rtt, None, frame_at),
            DeadLinkAction::None
        );
        assert_eq!(probe.next_deadline(probe_sent + ms(1_000), rtt, None), Some(ms(500)));
        assert_eq!(
            probe.evaluate(probe_sent + ms(1_500), rtt, None, frame_at),
            DeadLinkAction::SendProbePing
        );
    }

    #[test]
    fn in_flight_periodic_ping_avoids_duplicate_ping_and_still_detects_dead_link() {
        let t0 = Instant::now();
        let mut probe = DeadLinkProbe::default();
        let rtt = Some(ms(100)); // ack_probe_after = 1.5 s

        // Periodic ping sent at t0 + 1s; link goes dark right after; user types at t0 + 1.2s.
        let periodic_ping = t0 + ms(1_000);
        probe.record_input_sent(1, t0 + ms(1_200));

        // At t0 + 2.7s (1.5s after typing) no second ping goes out. The hub still gets 3s for the periodic one, as
        // for an input without a ping on its way: 1.5s before the probe and 1.5s after it.
        let mut evaluate = |now: u64| probe.evaluate(t0 + ms(now), rtt, Some(periodic_ping), t0);
        assert_eq!(evaluate(2_700), DeadLinkAction::None);
        assert_eq!(evaluate(3_999), DeadLinkAction::None);
        assert_eq!(
            evaluate(4_000),
            DeadLinkAction::DeclareDead(DeadLinkReason {
                probe_after: ms(3_000),
                wait_elapsed: ms(3_000),
            })
        );
        assert_eq!(
            probe.next_deadline(t0 + ms(2_700), rtt, Some(periodic_ping)),
            Some(ms(1_300))
        );
    }

    #[test]
    fn ping_in_flight_ends_a_dead_link_after_the_longest_of_its_waits() {
        // In ms: the ping, the input, the last message of the hub, the hub RTT, and the end of the connection.
        for (ping, input, last_message, rtt, end) in [
            (1_000, 1_200, 0, 100, 4_000),     // 3 s after the ping, the older one of the two
            (1_000, 0, 0, 100, 3_000),         // 3 s after the input, the older one of the two
            (1_000, 3_000, 0, 100, 4_500),     // 1.5 s after a new input, with an old ping
            (1_000, 1_200, 3_000, 100, 4_500), // 1.5 s after a message
            (1_000, 1_200, 0, 2_000, 7_200),   // 6 s after the input on a slow connection
        ] {
            let t0 = Instant::now();
            let mut probe = DeadLinkProbe::default();
            probe.record_input_sent(1, t0 + ms(input));
            let (ping, last_message) = (t0 + ms(ping), t0 + ms(last_message));
            let mut evaluate = |now: u64| probe.evaluate(t0 + ms(now), Some(ms(rtt)), Some(ping), last_message);
            assert_eq!(evaluate(end - 1), DeadLinkAction::None, "before the end at {end} ms");
            assert!(
                matches!(evaluate(end), DeadLinkAction::DeclareDead(_)),
                "no end at {end} ms"
            );
        }
    }

    /// Runs a connection with a heartbeat each 10 s and one input `input_at` after its start. All earlier answers took
    /// 100 ms, and now each answer takes `answer_after`. When the link dies with the input, no answer arrives after it.
    /// Returns the time from the input to the end of the connection, or `None` when the input got its answer.
    fn time_to_end(input_at: Duration, answer_after: Duration, link_dies: bool) -> Option<Duration> {
        let t0 = Instant::now();
        let typed_at = t0 + input_at;
        let rtt = Some(ms(100));
        let mut probe = DeadLinkProbe::default();
        let (mut last_ping, mut in_flight, mut last_inbound) = (t0, Some(t0), t0);
        for now in (0..3_000).map(|step| t0 + ms(step * 10)) {
            let answered = |sent: Instant| now >= sent + answer_after && !(link_dies && now >= typed_at);
            if in_flight.is_some_and(answered) {
                (in_flight, last_inbound) = (None, now);
                probe.record_inbound_frame();
            }
            if answered(typed_at) {
                return None;
            }
            if now == typed_at {
                probe.record_input_sent(1, now);
            }
            if now >= last_ping + ms(10_000) {
                (last_ping, in_flight) = (now, Some(now));
            }
            match probe.evaluate(now, rtt, in_flight, last_inbound) {
                DeadLinkAction::None => {}
                DeadLinkAction::SendProbePing => {
                    (last_ping, in_flight) = (now, Some(now));
                    probe.record_probe_ping_sent(now, ack_probe_after(rtt));
                }
                DeadLinkAction::DeclareDead(_) => return Some(now - typed_at),
            }
        }
        panic!("the input got no answer and the connection did not end");
    }

    #[test]
    fn answers_within_three_seconds_keep_the_connection_at_each_place_of_the_heartbeat() {
        for input_at in (0..=10_000).step_by(100).map(ms) {
            assert_eq!(
                time_to_end(input_at, ms(2_900), false),
                None,
                "input {input_at:?} after a heartbeat"
            );
        }
    }

    #[test]
    fn dead_link_ends_within_three_seconds_at_each_place_of_the_heartbeat() {
        for input_at in (0..=10_000).step_by(100).map(ms) {
            for answer_after in [ms(100), ms(2_900)] {
                let end = time_to_end(input_at, answer_after, true).expect("the link is dead");
                assert!(
                    (ms(1_500)..=ms(3_000)).contains(&end),
                    "end {end:?} after an input {input_at:?} after a heartbeat"
                );
            }
        }
    }

    #[test]
    fn no_rtt_samples_uses_six_second_upper_bound() {
        let t0 = Instant::now();
        let mut probe = DeadLinkProbe::default();

        probe.record_input_sent(1, t0);
        assert_eq!(probe.evaluate(t0 + ms(5_999), None, None, t0), DeadLinkAction::None);
        assert_eq!(
            probe.evaluate(t0 + ms(6_000), None, None, t0),
            DeadLinkAction::SendProbePing
        );
        probe.record_probe_ping_sent(t0 + ms(6_000), MAX_ACK_PROBE_AFTER);
        assert_eq!(
            probe.evaluate(t0 + ms(11_999), None, Some(t0 + ms(6_000)), t0),
            DeadLinkAction::None
        );
        assert_eq!(
            probe.evaluate(t0 + ms(12_000), None, Some(t0 + ms(6_000)), t0),
            DeadLinkAction::DeclareDead(DeadLinkReason {
                probe_after: MAX_ACK_PROBE_AFTER,
                wait_elapsed: MAX_ACK_PROBE_AFTER,
            })
        );
    }

    #[test]
    fn retain_unacked_clears_expired_inputs_and_active_probe() {
        let t0 = Instant::now();
        let mut probe = DeadLinkProbe::default();
        probe.record_input_sent(1, t0);
        probe.record_probe_ping_sent(t0 + ms(1_500), ms(1_500));

        probe.retain_unacked(|_| false);
        assert_eq!(probe.oldest_unacked_at(), None);
        assert_eq!(
            probe.evaluate(t0 + ms(5_000), Some(ms(100)), None, t0),
            DeadLinkAction::None
        );
    }

    #[test]
    fn acked_through_removes_cumulative_sequences_and_keeps_newer() {
        let t0 = Instant::now();
        let mut probe = DeadLinkProbe::default();
        probe.record_input_sent(1, t0);
        probe.record_input_sent(2, t0 + ms(200));
        probe.record_input_sent(3, t0 + ms(400));

        probe.record_input_acked_through(2);
        assert_eq!(probe.oldest_unacked_at(), Some(t0 + ms(400)));

        probe.record_input_acked_through(3);
        assert_eq!(probe.oldest_unacked_at(), None);
    }
}
