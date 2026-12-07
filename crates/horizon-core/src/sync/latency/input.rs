//! Away-device input latency measurements (typing echo, delivery, and browser response).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{BrowserAction, BrowserActionKind, BrowserWatchTarget, InputOutcome};

/// Rolling time window for input latency samples.
pub const INPUT_LATENCY_WINDOW: Duration = Duration::from_secs(60);
/// Maximum number of samples kept per metric inside the rolling window.
pub const MAX_INPUT_LATENCY_SAMPLES: usize = 200;
/// Maximum number of unmatched pending inputs tracked per panel.
pub const MAX_PENDING_INPUTS_PER_PANEL: usize = 32;
/// Rolling time window used to compute received browser frame rate.
pub const BROWSER_FPS_WINDOW: Duration = Duration::from_secs(5);
/// Minimum interval between `horizon::sync::latency` info log summaries.
pub const LATENCY_LOG_INTERVAL: Duration = Duration::from_secs(30);

const MAX_PENDING_DELIVERY: usize = 64;
const MAX_BROWSER_FPS_TIMESTAMPS: usize = 300;
const POINTER_PHASE_PRESS: u32 = 1;

type PanelKey = (String, String);

/// Summary statistics over a rolling latency window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LatencyPercentiles {
    pub p50: Duration,
    pub p95: Duration,
    pub max: Duration,
    pub count: usize,
}

impl LatencyPercentiles {
    #[must_use]
    pub fn p50_ms(self) -> u64 {
        duration_ms(self.p50)
    }

    #[must_use]
    pub fn p95_ms(self) -> u64 {
        duration_ms(self.p95)
    }

    #[must_use]
    pub fn max_ms(self) -> u64 {
        duration_ms(self.max)
    }
}

/// Received frame rate for one watched mirrored browser panel.
#[derive(Clone, Debug, PartialEq)]
pub struct BrowserPanelFps {
    pub node_id: String,
    pub panel_id: String,
    pub fps: f32,
}

/// Immutable snapshot of away-device input latency metrics for UI and logging.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InputLatencySnapshot {
    pub typing_echo: Option<LatencyPercentiles>,
    pub typing_delivery: Option<LatencyPercentiles>,
    pub browser_response: Option<LatencyPercentiles>,
    pub browser_fps: Vec<BrowserPanelFps>,
}

impl InputLatencySnapshot {
    /// Highest active frame rate across currently watched browser panels.
    #[must_use]
    pub fn browser_fps_max(&self) -> Option<f32> {
        self.browser_fps
            .iter()
            .map(|entry| entry.fps)
            .filter(|fps| *fps > 0.0)
            .reduce(f32::max)
    }

    /// True when at least one UI-visible metric has data.
    #[must_use]
    pub fn has_any(&self) -> bool {
        self.typing_echo.is_some() || self.browser_response.is_some() || self.browser_fps_max().is_some()
    }
}

/// Returns whether a [`BrowserAction`] is a user input action that should be
/// timed for browser response latency (click press, key down, text insert, or wheel).
#[must_use]
pub fn is_tracked_browser_action(action: &BrowserAction) -> bool {
    match action.action.as_ref() {
        Some(BrowserActionKind::Pointer(p)) => p.phase == POINTER_PHASE_PRESS,
        Some(BrowserActionKind::Key(k)) => k.down,
        Some(BrowserActionKind::InsertText(text)) => !text.is_empty(),
        Some(BrowserActionKind::Wheel(_)) => true,
        _ => false,
    }
}

/// Emit one structured `tracing` info line for headless runs and diagnostics.
pub fn log_latency_snapshot(snapshot: &InputLatencySnapshot) {
    let echo = snapshot.typing_echo.unwrap_or_default();
    let delivery = snapshot.typing_delivery.unwrap_or_default();
    let browser = snapshot.browser_response.unwrap_or_default();
    let browser_fps = snapshot.browser_fps_max().unwrap_or(0.0);
    tracing::info!(
        target: "horizon::sync::latency",
        typing_echo_p50_ms = echo.p50_ms(),
        typing_echo_p95_ms = echo.p95_ms(),
        typing_echo_max_ms = echo.max_ms(),
        typing_echo_count = echo.count,
        typing_delivery_p50_ms = delivery.p50_ms(),
        typing_delivery_p95_ms = delivery.p95_ms(),
        typing_delivery_max_ms = delivery.max_ms(),
        typing_delivery_count = delivery.count,
        browser_response_p50_ms = browser.p50_ms(),
        browser_response_p95_ms = browser.p95_ms(),
        browser_response_max_ms = browser.max_ms(),
        browser_response_count = browser.count,
        browser_fps = browser_fps,
        browser_watched_panels = snapshot.browser_fps.len(),
        "sync input latency summary",
    );
}

#[derive(Clone, Copy, Debug)]
struct PendingInput {
    input_seq: u64,
    queued_at: Instant,
    expires_at: Instant,
}

#[derive(Clone, Copy, Debug)]
struct LatencySample {
    at: Instant,
    value: Duration,
}

#[derive(Default)]
struct RollingMetric {
    samples: VecDeque<LatencySample>,
}

impl RollingMetric {
    fn push(&mut self, at: Instant, value: Duration) {
        self.samples.push_back(LatencySample { at, value });
        self.prune(at);
    }

    fn prune(&mut self, now: Instant) -> bool {
        let before = self.samples.len();
        while self.samples.len() > MAX_INPUT_LATENCY_SAMPLES
            || self
                .samples
                .front()
                .is_some_and(|s| now.saturating_duration_since(s.at) > INPUT_LATENCY_WINDOW)
        {
            self.samples.pop_front();
        }
        self.samples.len() != before
    }

    fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    fn clear(&mut self) {
        self.samples.clear();
    }

    fn summarize(&self, scratch: &mut Vec<Duration>) -> Option<LatencyPercentiles> {
        if self.samples.is_empty() {
            return None;
        }
        scratch.clear();
        scratch.extend(self.samples.iter().map(|s| s.value));
        scratch.sort_unstable();
        let count = scratch.len();
        let p50 = scratch[percentile_index(count, 50)];
        let p95 = scratch[percentile_index(count, 95)];
        let max = scratch[count - 1];
        Some(LatencyPercentiles { p50, p95, max, count })
    }
}

/// Subscriber-owned tracker for typing echo, typing delivery, and browser response metrics.
#[derive(Default)]
pub(crate) struct InputLatencyTracker {
    pending_typing_echo: HashMap<PanelKey, VecDeque<PendingInput>>,
    pending_typing_delivery: VecDeque<PendingInput>,
    pending_browser: HashMap<PanelKey, VecDeque<PendingInput>>,
    watched_browsers: HashSet<PanelKey>,
    browser_frame_times: HashMap<PanelKey, VecDeque<Instant>>,
    typing_echo: RollingMetric,
    typing_delivery: RollingMetric,
    browser_response: RollingMetric,
    scratch: Vec<Duration>,
    snapshot: Arc<InputLatencySnapshot>,
    dirty_for_log: bool,
    last_logged_at: Option<Instant>,
}

impl InputLatencyTracker {
    pub(crate) fn snapshot_arc(&self) -> Arc<InputLatencySnapshot> {
        Arc::clone(&self.snapshot)
    }

    pub(crate) fn connected(&mut self, now: Instant, new_store: bool) {
        self.clear_pending();
        if new_store {
            self.typing_echo.clear();
            self.typing_delivery.clear();
            self.browser_response.clear();
            self.dirty_for_log = false;
            self.last_logged_at = None;
        }
        self.refresh_snapshot(now);
    }

    pub(crate) fn disconnected(&mut self, now: Instant) {
        self.clear_pending();
        self.refresh_snapshot(now);
    }

    pub(crate) fn set_browser_watches(&mut self, watches: &[BrowserWatchTarget], now: Instant) {
        self.watched_browsers.clear();
        for target in watches {
            self.watched_browsers
                .insert((target.node_id.clone(), target.panel_id.clone()));
        }
        let before = self.browser_frame_times.len();
        self.browser_frame_times
            .retain(|key, _| self.watched_browsers.contains(key));
        self.pending_browser
            .retain(|key, _| self.watched_browsers.contains(key));
        if self.browser_frame_times.len() != before {
            self.refresh_snapshot(now);
        }
    }

    pub(crate) fn record_typing_queued(&mut self, panel: PanelKey, input_seq: u64, ttl_ms: u32, now: Instant) {
        let entry = PendingInput {
            input_seq,
            queued_at: now,
            expires_at: now + Duration::from_millis(u64::from(ttl_ms)),
        };
        push_pending(
            self.pending_typing_echo.entry(panel).or_default(),
            entry,
            MAX_PENDING_INPUTS_PER_PANEL,
            now,
        );
        push_pending(&mut self.pending_typing_delivery, entry, MAX_PENDING_DELIVERY, now);
    }

    pub(crate) fn record_browser_action_queued(&mut self, panel: PanelKey, input_seq: u64, ttl_ms: u32, now: Instant) {
        let entry = PendingInput {
            input_seq,
            queued_at: now,
            expires_at: now + Duration::from_millis(u64::from(ttl_ms)),
        };
        push_pending(
            self.pending_browser.entry(panel).or_default(),
            entry,
            MAX_PENDING_INPUTS_PER_PANEL,
            now,
        );
    }

    /// Record a hub `InputStatus` outcome. Returns a snapshot when a periodic log line is due.
    pub(crate) fn record_input_status(
        &mut self,
        input_seq: u64,
        outcome: i32,
        now: Instant,
    ) -> Option<Arc<InputLatencySnapshot>> {
        if outcome == InputOutcome::Delivered as i32 {
            let pending = take_matching_seq(&mut self.pending_typing_delivery, input_seq)?;
            if now < pending.expires_at {
                let elapsed = now.saturating_duration_since(pending.queued_at);
                self.typing_delivery.push(now, elapsed);
                self.dirty_for_log = true;
                self.refresh_snapshot(now);
                return self.take_due_log_snapshot(now);
            }
            return None;
        }
        let _ = take_matching_seq(&mut self.pending_typing_delivery, input_seq);
        remove_seq_from_map(&mut self.pending_typing_echo, input_seq);
        remove_seq_from_map(&mut self.pending_browser, input_seq);
        None
    }

    /// Record a terminal mirror state change. Returns a snapshot when a periodic log line is due.
    pub(crate) fn record_terminal_mirror_change(
        &mut self,
        panel: &PanelKey,
        now: Instant,
    ) -> Option<Arc<InputLatencySnapshot>> {
        let pending = pop_oldest_valid(&mut self.pending_typing_echo, panel, now)?;
        let elapsed = now.saturating_duration_since(pending.queued_at);
        self.typing_echo.push(now, elapsed);
        self.dirty_for_log = true;
        self.refresh_snapshot(now);
        self.take_due_log_snapshot(now)
    }

    /// Record a received browser frame. Returns a snapshot when a periodic log line is due.
    pub(crate) fn record_browser_frame(&mut self, panel: &PanelKey, now: Instant) -> Option<Arc<InputLatencySnapshot>> {
        let mut recorded_sample = false;
        if let Some(pending) = pop_oldest_valid(&mut self.pending_browser, panel, now) {
            let elapsed = now.saturating_duration_since(pending.queued_at);
            self.browser_response.push(now, elapsed);
            self.dirty_for_log = true;
            recorded_sample = true;
        }
        let is_watched = self.watched_browsers.contains(panel);
        if is_watched {
            let times = self.browser_frame_times.entry(panel.clone()).or_default();
            times.push_back(now);
            prune_frame_times(times, now);
        }
        if recorded_sample || is_watched {
            self.refresh_snapshot(now);
        }
        if recorded_sample {
            self.take_due_log_snapshot(now)
        } else {
            None
        }
    }

    /// Expire aged samples and frame timestamps. Does zero work when idle.
    pub(crate) fn prune(&mut self, now: Instant) -> Option<Arc<InputLatencySnapshot>> {
        if self.is_idle() {
            return None;
        }
        let mut changed = false;
        changed |= self.typing_echo.prune(now);
        changed |= self.typing_delivery.prune(now);
        changed |= self.browser_response.prune(now);
        prune_pending_map(&mut self.pending_typing_echo, now);
        prune_pending_deque(&mut self.pending_typing_delivery, now);
        prune_pending_map(&mut self.pending_browser, now);
        self.browser_frame_times.retain(|_, times| {
            let before = times.len();
            prune_frame_times(times, now);
            if times.len() != before {
                changed = true;
            }
            !times.is_empty()
        });
        if changed {
            self.refresh_snapshot(now);
        }
        self.take_due_log_snapshot(now)
    }

    fn is_idle(&self) -> bool {
        self.typing_echo.is_empty()
            && self.typing_delivery.is_empty()
            && self.browser_response.is_empty()
            && self.browser_frame_times.is_empty()
            && self.pending_typing_echo.is_empty()
            && self.pending_typing_delivery.is_empty()
            && self.pending_browser.is_empty()
            && !self.dirty_for_log
    }

    fn clear_pending(&mut self) {
        self.pending_typing_echo.clear();
        self.pending_typing_delivery.clear();
        self.pending_browser.clear();
        self.browser_frame_times.clear();
    }

    fn refresh_snapshot(&mut self, now: Instant) {
        self.typing_echo.prune(now);
        self.typing_delivery.prune(now);
        self.browser_response.prune(now);
        let typing_echo = self.typing_echo.summarize(&mut self.scratch);
        let typing_delivery = self.typing_delivery.summarize(&mut self.scratch);
        let browser_response = self.browser_response.summarize(&mut self.scratch);
        let mut browser_fps = Vec::with_capacity(self.browser_frame_times.len());
        for ((node_id, panel_id), times) in &self.browser_frame_times {
            let fps = compute_fps(times, now);
            if fps > 0.0 {
                browser_fps.push(BrowserPanelFps {
                    node_id: node_id.clone(),
                    panel_id: panel_id.clone(),
                    fps,
                });
            }
        }
        browser_fps.sort_by(|a, b| (&a.node_id, &a.panel_id).cmp(&(&b.node_id, &b.panel_id)));
        let next = Arc::make_mut(&mut self.snapshot);
        next.typing_echo = typing_echo;
        next.typing_delivery = typing_delivery;
        next.browser_response = browser_response;
        next.browser_fps = browser_fps;
    }

    fn take_due_log_snapshot(&mut self, now: Instant) -> Option<Arc<InputLatencySnapshot>> {
        if !self.dirty_for_log {
            return None;
        }
        let due = self
            .last_logged_at
            .is_none_or(|prev| now.saturating_duration_since(prev) >= LATENCY_LOG_INTERVAL);
        if !due {
            return None;
        }
        self.dirty_for_log = false;
        self.last_logged_at = Some(now);
        Some(Arc::clone(&self.snapshot))
    }
}

fn duration_ms(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

fn percentile_index(count: usize, pct: usize) -> usize {
    (count * pct).div_ceil(100).saturating_sub(1).min(count - 1)
}

fn push_pending(deque: &mut VecDeque<PendingInput>, entry: PendingInput, cap: usize, now: Instant) {
    prune_pending_deque(deque, now);
    while deque.len() >= cap {
        deque.pop_front();
    }
    deque.push_back(entry);
}

fn prune_pending_deque(deque: &mut VecDeque<PendingInput>, now: Instant) {
    deque.retain(|entry| now < entry.expires_at);
}

fn prune_pending_map(map: &mut HashMap<PanelKey, VecDeque<PendingInput>>, now: Instant) {
    map.retain(|_, deque| {
        prune_pending_deque(deque, now);
        !deque.is_empty()
    });
}

fn take_matching_seq(deque: &mut VecDeque<PendingInput>, input_seq: u64) -> Option<PendingInput> {
    let pos = deque.iter().position(|entry| entry.input_seq == input_seq)?;
    deque.remove(pos)
}

fn remove_seq_from_map(map: &mut HashMap<PanelKey, VecDeque<PendingInput>>, input_seq: u64) {
    map.retain(|_, deque| {
        deque.retain(|entry| entry.input_seq != input_seq);
        !deque.is_empty()
    });
}

fn pop_oldest_valid(
    map: &mut HashMap<PanelKey, VecDeque<PendingInput>>,
    panel: &PanelKey,
    now: Instant,
) -> Option<PendingInput> {
    let deque = map.get_mut(panel)?;
    prune_pending_deque(deque, now);
    let popped = deque.pop_front();
    if deque.is_empty() {
        map.remove(panel);
    }
    popped
}

fn prune_frame_times(times: &mut VecDeque<Instant>, now: Instant) {
    while times.len() > MAX_BROWSER_FPS_TIMESTAMPS
        || times
            .front()
            .is_some_and(|at| now.saturating_duration_since(*at) > BROWSER_FPS_WINDOW)
    {
        times.pop_front();
    }
}

#[allow(clippy::cast_precision_loss)]
fn compute_fps(times: &VecDeque<Instant>, now: Instant) -> f32 {
    let Some(&oldest) = times.front() else {
        return 0.0;
    };
    let Some(&newest) = times.back() else {
        return 0.0;
    };
    if now.saturating_duration_since(newest) > BROWSER_FPS_WINDOW {
        return 0.0;
    }
    let window_secs = now.saturating_duration_since(oldest).as_secs_f32().max(1.0);
    times.len() as f32 / window_secs
}

#[cfg(test)]
mod tests {
    use horizon_sync_protocol::{BrowserKeyEvent, BrowserPointerEvent, BrowserWheelEvent};

    use super::*;

    fn key(panel: &str) -> PanelKey {
        ("node-a".into(), panel.into())
    }

    fn ms(v: u64) -> Duration {
        Duration::from_millis(v)
    }

    #[test]
    fn typing_echo_matches_oldest_unmatched_per_panel_and_records_delivery() {
        let t0 = Instant::now();
        let mut tracker = InputLatencyTracker::default();
        tracker.record_typing_queued(key("p1"), 1, 5_000, t0);
        tracker.record_typing_queued(key("p1"), 2, 5_000, t0 + ms(20));
        tracker.record_typing_queued(key("p2"), 3, 5_000, t0 + ms(30));

        // Delivery status arrives for seq 1 before echo.
        let _ = tracker.record_input_status(1, InputOutcome::Delivered as i32, t0 + ms(50));
        // Mirror change for p1 matches oldest pending input (seq 1, queued at t0).
        let _ = tracker.record_terminal_mirror_change(&key("p1"), t0 + ms(120));
        // Second mirror change for p1 matches seq 2 (queued at t0 + 20ms -> 140ms).
        let _ = tracker.record_terminal_mirror_change(&key("p1"), t0 + ms(160));
        // Extra mirror change with no pending input is ignored.
        let _ = tracker.record_terminal_mirror_change(&key("p1"), t0 + ms(200));
        // Delivery for seq 2 arrives after echo and is still recorded in typing_delivery.
        let _ = tracker.record_input_status(2, InputOutcome::Delivered as i32, t0 + ms(180));
        // Mirror change for p2 matches seq 3 (queued at t0 + 30ms -> 70ms).
        let _ = tracker.record_terminal_mirror_change(&key("p2"), t0 + ms(100));

        let snap = tracker.snapshot_arc();
        let echo = snap.typing_echo.expect("typing echo");
        assert_eq!(echo.count, 3);
        // Sorted echo durations: [70ms, 120ms, 140ms]
        assert_eq!(echo.p50, ms(120));
        assert_eq!(echo.p95, ms(140));
        assert_eq!(echo.max, ms(140));

        let delivery = snap.typing_delivery.expect("typing delivery");
        assert_eq!(delivery.count, 2);
        // Sorted delivery durations: [50ms, 160ms]
        assert_eq!(delivery.p50, ms(50));
        assert_eq!(delivery.p95, ms(160));
        assert_eq!(delivery.max, ms(160));
    }

    #[test]
    fn expired_and_rejected_inputs_are_ignored() {
        let t0 = Instant::now();
        let mut tracker = InputLatencyTracker::default();
        // seq 1 expires after 100ms.
        tracker.record_typing_queued(key("p1"), 1, 100, t0);
        // seq 2 is rejected by hub.
        tracker.record_typing_queued(key("p1"), 2, 5_000, t0 + ms(10));
        // seq 3 is valid.
        tracker.record_typing_queued(key("p1"), 3, 5_000, t0 + ms(50));

        let _ = tracker.record_input_status(2, InputOutcome::RoleDenied as i32, t0 + ms(60));
        // At t0 + 150ms, seq 1 is expired, seq 2 was removed, so seq 3 matches (100ms).
        let _ = tracker.record_terminal_mirror_change(&key("p1"), t0 + ms(150));

        let snap = tracker.snapshot_arc();
        let echo = snap.typing_echo.expect("only seq 3 matched");
        assert_eq!(echo.count, 1);
        assert_eq!(echo.p50, ms(100));
        assert!(snap.typing_delivery.is_none());
    }

    #[test]
    fn per_panel_pending_list_is_capped_and_drops_oldest() {
        let t0 = Instant::now();
        let mut tracker = InputLatencyTracker::default();
        for seq in 1..=(MAX_PENDING_INPUTS_PER_PANEL as u64 + 5) {
            tracker.record_typing_queued(key("p1"), seq, 10_000, t0 + ms(seq * 10));
        }
        // Oldest surviving entry is seq 6, queued at t0 + 60ms.
        let _ = tracker.record_terminal_mirror_change(&key("p1"), t0 + ms(1_000));
        let echo = tracker.snapshot_arc().typing_echo.expect("echo");
        assert_eq!(echo.count, 1);
        assert_eq!(echo.p50, ms(940));
    }

    #[test]
    fn reconnect_and_disconnect_reset_pending_inputs() {
        let t0 = Instant::now();
        let mut tracker = InputLatencyTracker::default();
        tracker.record_typing_queued(key("p1"), 1, 5_000, t0);
        let _ = tracker.record_terminal_mirror_change(&key("p1"), t0 + ms(80));
        assert_eq!(tracker.snapshot_arc().typing_echo.expect("echo").count, 1);

        // Queue another input, then disconnect and reconnect to the same store.
        tracker.record_typing_queued(key("p1"), 2, 5_000, t0 + ms(100));
        tracker.disconnected(t0 + ms(120));
        tracker.connected(t0 + ms(200), false);
        // Post-reconnect snapshot must not match pre-disconnect input.
        let _ = tracker.record_terminal_mirror_change(&key("p1"), t0 + ms(250));
        assert_eq!(tracker.snapshot_arc().typing_echo.expect("echo").count, 1);

        // Connecting to a new store clears historical samples as well.
        tracker.connected(t0 + ms(300), true);
        assert!(tracker.snapshot_arc().typing_echo.is_none());
    }

    #[test]
    fn rolling_window_bounds_age_and_sample_count_and_computes_percentiles() {
        let t0 = Instant::now();
        let mut tracker = InputLatencyTracker::default();
        // Push 220 samples spaced 100ms apart with durations 1ms..=220ms.
        for i in 1..=220u64 {
            let q = t0 + ms(i * 100);
            tracker.record_typing_queued(key("p1"), i, 5_000, q);
            let _ = tracker.record_terminal_mirror_change(&key("p1"), q + ms(i));
        }
        let snap = tracker.snapshot_arc();
        let echo = snap.typing_echo.expect("echo");
        // Only the last 200 samples (21ms..=220ms) remain.
        assert_eq!(echo.count, MAX_INPUT_LATENCY_SAMPLES);
        assert_eq!(echo.p50, ms(120));
        assert_eq!(echo.p95, ms(210));
        assert_eq!(echo.max, ms(220));

        // Advance past the 60s window and prune.
        let _ = tracker.prune(t0 + ms(220 * 100 + 220) + INPUT_LATENCY_WINDOW + ms(1));
        assert!(tracker.snapshot_arc().typing_echo.is_none());
    }

    #[test]
    fn browser_response_and_watched_fps_track_actions_and_prune_unwatched() {
        let t0 = Instant::now();
        let mut tracker = InputLatencyTracker::default();
        tracker.set_browser_watches(
            &[BrowserWatchTarget {
                node_id: "node-a".into(),
                panel_id: "b1".into(),
                ..Default::default()
            }],
            t0,
        );

        let press = BrowserAction {
            action: Some(BrowserActionKind::Pointer(BrowserPointerEvent {
                phase: 1,
                ..Default::default()
            })),
        };
        let hover = BrowserAction {
            action: Some(BrowserActionKind::Pointer(BrowserPointerEvent {
                phase: 3,
                ..Default::default()
            })),
        };
        let key_down = BrowserAction {
            action: Some(BrowserActionKind::Key(BrowserKeyEvent {
                down: true,
                ..Default::default()
            })),
        };
        let key_up = BrowserAction {
            action: Some(BrowserActionKind::Key(BrowserKeyEvent {
                down: false,
                ..Default::default()
            })),
        };
        let wheel = BrowserAction {
            action: Some(BrowserActionKind::Wheel(BrowserWheelEvent::default())),
        };
        assert!(is_tracked_browser_action(&press));
        assert!(!is_tracked_browser_action(&hover));
        assert!(is_tracked_browser_action(&key_down));
        assert!(!is_tracked_browser_action(&key_up));
        assert!(is_tracked_browser_action(&wheel));

        tracker.record_browser_action_queued(key("b1"), 10, 5_000, t0);
        let _ = tracker.record_browser_frame(&key("b1"), t0 + ms(250));
        // Stream 10 frames over 2 seconds (5 fps).
        for i in 1..10u64 {
            let _ = tracker.record_browser_frame(&key("b1"), t0 + ms(250 + i * 200));
        }

        let snap = tracker.snapshot_arc();
        let resp = snap.browser_response.expect("browser response");
        assert_eq!(resp.count, 1);
        assert_eq!(resp.p50, ms(250));
        assert_eq!(snap.browser_fps.len(), 1);
        let fps = snap.browser_fps[0].fps;
        assert!((fps - 5.55).abs() < 0.2, "unexpected fps {fps}");

        // Stopping browser watches clears per-panel FPS entries.
        tracker.set_browser_watches(&[], t0 + ms(2_200));
        assert!(tracker.snapshot_arc().browser_fps.is_empty());
    }

    #[test]
    fn log_summary_is_rate_limited_to_at_most_once_per_30_seconds() {
        let t0 = Instant::now();
        let mut tracker = InputLatencyTracker::default();
        tracker.record_typing_queued(key("p1"), 1, 5_000, t0);
        // First sample logs immediately.
        assert!(tracker.record_terminal_mirror_change(&key("p1"), t0 + ms(50)).is_some());

        // Second sample 10s later does not log yet.
        tracker.record_typing_queued(key("p1"), 2, 5_000, t0 + Duration::from_secs(10));
        assert!(
            tracker
                .record_terminal_mirror_change(&key("p1"), t0 + Duration::from_secs(10) + ms(60))
                .is_none()
        );

        // At 30s after first log, prune or next sample emits the log.
        assert!(tracker.prune(t0 + ms(50) + LATENCY_LOG_INTERVAL).is_some());
        // No new samples arrived, so another 30s later emits nothing.
        assert!(tracker.prune(t0 + ms(50) + LATENCY_LOG_INTERVAL * 2).is_none());
    }
}
