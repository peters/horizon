//! Round-trip observations from the subscriber's existing hub heartbeat
//! and away-device input latency metrics.

mod input;

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_sync_protocol::Pong;

pub(crate) use self::input::InputLatencyTracker;
pub use self::input::{
    BROWSER_FPS_WINDOW, BrowserPanelFps, INPUT_LATENCY_WINDOW, InputLatencySnapshot, LATENCY_LOG_INTERVAL,
    LatencyPercentiles, MAX_INPUT_LATENCY_SAMPLES, is_tracked_browser_action, log_latency_snapshot,
};

pub const HUB_LATENCY_WINDOW: Duration = Duration::from_mins(15);
const MAX_SAMPLES: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HubLatencyEvent {
    Connected,
    Reply(Duration),
    Missed,
    Disconnected,
}

#[derive(Clone, Copy, Debug)]
pub struct HubLatencySample {
    pub at: Instant,
    pub event: HubLatencyEvent,
}

#[derive(Clone, Debug, Default)]
pub struct HubLatencyHistory {
    samples: VecDeque<HubLatencySample>,
    interval: Duration,
}

impl HubLatencyHistory {
    #[must_use]
    pub fn ping_interval(&self) -> Duration {
        self.interval
    }

    /// Includes one observation before the window, when available, so an
    /// outage already in progress at the left edge can be drawn correctly.
    #[must_use]
    pub fn samples(&self) -> &VecDeque<HubLatencySample> {
        &self.samples
    }

    #[must_use]
    pub fn current(&self, now: Instant) -> Option<HubLatencyEvent> {
        let last = self.samples.back()?;
        if matches!(last.event, HubLatencyEvent::Reply(_))
            && now.saturating_duration_since(last.at) >= self.interval.saturating_mul(2)
        {
            return None;
        }
        Some(last.event)
    }

    /// 95th-percentile round-trip time across recorded `Reply` samples, or `None` when empty.
    #[must_use]
    pub fn rtt_p95(&self) -> Option<Duration> {
        let mut replies: Vec<Duration> = self
            .samples
            .iter()
            .filter_map(|s| match s.event {
                HubLatencyEvent::Reply(rtt) => Some(rtt),
                _ => None,
            })
            .collect();
        if replies.is_empty() {
            return None;
        }
        replies.sort_unstable();
        let idx = (replies.len() * 95)
            .div_ceil(100)
            .saturating_sub(1)
            .min(replies.len() - 1);
        Some(replies[idx])
    }
}

struct PendingPing {
    seq: u64,
    echo: u64,
    sent: Instant,
}

#[derive(Default)]
pub(super) struct HubPings {
    history: Arc<HubLatencyHistory>,
    pending: Option<PendingPing>,
}

impl HubPings {
    pub(super) fn history(&self) -> Arc<HubLatencyHistory> {
        Arc::clone(&self.history)
    }

    pub(super) fn rtt_p95(&self) -> Option<Duration> {
        self.history.rtt_p95()
    }

    pub(super) fn in_flight_sent_at(&self) -> Option<Instant> {
        self.pending.as_ref().map(|p| p.sent)
    }

    pub(super) fn connected(&mut self, now: Instant, interval: Duration, new_store: bool) {
        self.pending = None;
        if new_store {
            self.history = Arc::default();
        }
        Arc::make_mut(&mut self.history).interval = interval;
        self.record(now, HubLatencyEvent::Connected);
    }

    pub(super) fn sent(&mut self, seq: u64, sent_at_ms: u64, now: Instant) {
        self.finish_unanswered(now);
        self.pending = Some(PendingPing {
            seq,
            echo: sent_at_ms,
            sent: now,
        });
    }

    pub(super) fn received(&mut self, pong: &Pong, now: Instant) {
        let Some(pending) = &self.pending else { return };
        if (pong.seq, pong.sent_at_ms) != (pending.seq, pending.echo) {
            return;
        }
        let rtt = now.saturating_duration_since(pending.sent);
        self.pending = None;
        let event = if rtt < self.history.interval {
            HubLatencyEvent::Reply(rtt)
        } else {
            HubLatencyEvent::Missed
        };
        self.record(now, event);
    }

    pub(super) fn disconnected(&mut self, now: Instant) {
        self.finish_unanswered(now);
        self.record(now, HubLatencyEvent::Disconnected);
    }

    fn finish_unanswered(&mut self, now: Instant) {
        if self.pending.take().is_some() {
            self.record(now, HubLatencyEvent::Missed);
        }
    }

    fn record(&mut self, at: Instant, event: HubLatencyEvent) {
        let samples = &mut Arc::make_mut(&mut self.history).samples;
        samples.push_back(HubLatencySample { at, event });
        while samples.len() > MAX_SAMPLES
            || samples
                .get(1)
                .is_some_and(|s| at.saturating_duration_since(s.at) > HUB_LATENCY_WINDOW)
        {
            samples.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INTERVAL: Duration = Duration::from_secs(10);

    fn pong(seq: u64, sent_at_ms: u64) -> Pong {
        Pong { seq, sent_at_ms }
    }

    #[test]
    fn sync_latency_uses_only_the_matching_echo_and_local_clock() {
        let start = Instant::now();
        let reply_at = start + Duration::from_millis(32);
        let mut pings = HubPings::default();
        pings.connected(start, INTERVAL, false);
        pings.sent(1, u64::MAX, start);
        pings.received(&pong(2, u64::MAX), reply_at);
        pings.received(&pong(1, 0), reply_at);
        assert_eq!(pings.history.current(reply_at), Some(HubLatencyEvent::Connected));
        pings.received(&pong(1, u64::MAX), reply_at);
        pings.received(&pong(1, u64::MAX), reply_at + INTERVAL);
        assert_eq!(pings.history.samples.len(), 2);
        assert_eq!(
            pings.history.current(reply_at),
            Some(HubLatencyEvent::Reply(reply_at - start))
        );
        assert_eq!(pings.history.current(reply_at + INTERVAL * 2), None);
    }

    #[test]
    fn sync_latency_counts_each_miss_once_and_breaks_history_at_reconnect() {
        let start = Instant::now();
        let mut pings = HubPings::default();
        pings.connected(start, INTERVAL, false);
        pings.sent(1, 80, start);
        pings.sent(2, 90, start + INTERVAL);
        pings.received(&pong(1, 80), start + INTERVAL);
        pings.received(&pong(2, 90), start + INTERVAL * 2);
        pings.sent(3, 100, start + INTERVAL * 2);
        pings.disconnected(start + INTERVAL * 2);
        let offline = pings.history();
        let reconnect = start + INTERVAL * 3;
        pings.connected(reconnect, INTERVAL, false);
        pings.sent(1, 110, reconnect);
        pings.received(&pong(1, 80), reconnect);
        assert_eq!(pings.history.current(reconnect), Some(HubLatencyEvent::Connected));
        assert_eq!(offline.current(reconnect), Some(HubLatencyEvent::Disconnected));
        assert_eq!(
            pings
                .history
                .samples
                .iter()
                .filter(|s| s.event == HubLatencyEvent::Missed)
                .count(),
            3
        );
        pings.connected(reconnect, INTERVAL, true);
        assert_eq!(pings.history.samples.len(), 1);
    }

    #[test]
    fn sync_latency_history_bounds_churn_and_keeps_the_start_of_a_long_outage() {
        let start = Instant::now();
        let mut pings = HubPings::default();
        for _ in 0..MAX_SAMPLES {
            pings.connected(start, INTERVAL, false);
            pings.disconnected(start);
        }
        assert_eq!(pings.history.samples.len(), MAX_SAMPLES);
        pings.connected(start + HUB_LATENCY_WINDOW + INTERVAL, INTERVAL, false);
        let events: Vec<_> = pings.history.samples.iter().map(|s| s.event).collect();
        assert_eq!(events, [HubLatencyEvent::Disconnected, HubLatencyEvent::Connected]);
    }

    #[test]
    fn sync_latency_rtt_p95_uses_reply_samples_only() {
        let start = Instant::now();
        let mut pings = HubPings::default();
        pings.connected(start, INTERVAL, false);
        assert_eq!(pings.rtt_p95(), None);
        assert_eq!(pings.in_flight_sent_at(), None);

        for i in 1..=20u64 {
            let sent = start + Duration::from_secs(i);
            pings.sent(i, i, sent);
            assert_eq!(pings.in_flight_sent_at(), Some(sent));
            pings.received(&pong(i, i), sent + Duration::from_millis(i * 10));
            assert_eq!(pings.in_flight_sent_at(), None);
        }
        // 20 samples: 10ms..=200ms; 95th percentile index is ceil(20 * 95 / 100) - 1 = 18 -> 190ms.
        assert_eq!(pings.rtt_p95(), Some(Duration::from_millis(190)));
    }
}
