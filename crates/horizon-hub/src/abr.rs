use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    BrowserWatchTarget, DeviceFrameFormat, DeviceWatchTarget, MAX_BROWSER_FPS, MAX_BROWSER_QUALITY,
    MAX_BROWSER_VIEWPORT_HEIGHT, MAX_BROWSER_VIEWPORT_WIDTH, MAX_DEVICE_FPS, MAX_DEVICE_FRAMEBUFFER_HEIGHT,
    MAX_DEVICE_FRAMEBUFFER_WIDTH, MAX_DEVICE_H264_FPS, MAX_DEVICE_QUALITY, MIN_BROWSER_FPS, MIN_BROWSER_QUALITY,
    MIN_BROWSER_VIEWPORT_HEIGHT, MIN_BROWSER_VIEWPORT_WIDTH, MIN_DEVICE_FPS, MIN_DEVICE_FRAMEBUFFER_HEIGHT,
    MIN_DEVICE_FRAMEBUFFER_WIDTH, MIN_DEVICE_QUALITY,
};

const MAX_TIER: u8 = 3;
const EWMA_ALPHA: f64 = 0.25;
const CONGESTION_QUEUE_DELAY_MS: f64 = 120.0;
const HEALTHY_QUEUE_BASE_MS: f64 = 30.0;
const HEALTHY_QUEUE_RTT_RATIO: f64 = 0.10;
const HEALTHY_QUEUE_RTT_CAP_MS: f64 = 30.0;
const SATURATION_QUEUE_DEADBAND_MS: f64 = 30.0;
const REBASELINE_SPREAD_BASE_MS: f64 = 25.0;
const REBASELINE_SPREAD_RTT_RATIO: f64 = 0.05;
const REBASELINE_SPREAD_RTT_CAP_MS: f64 = 15.0;
const MIN_RTT_WINDOW: Duration = Duration::from_secs(30);
const MIN_RTT_WINDOW_SAMPLES: u32 = 8;
const DEGRADED_REBASELINE_WINDOW: Duration = Duration::from_secs(20);
const DEGRADED_REBASELINE_MIN_SAMPLES: u32 = 8;
const CONGESTION_IN_FLIGHT: usize = 6;
const STEP_DOWN_HOLD: Duration = Duration::from_millis(1_500);
const STEP_DOWN_COOLDOWN: Duration = Duration::from_secs(2);
const STEP_DOWN_MIN_SAMPLES: u32 = 3;
const STEP_UP_HOLD: Duration = Duration::from_secs(6);
const STEP_UP_COOLDOWN: Duration = Duration::from_secs(6);
const STEP_UP_MIN_SAMPLES: u32 = 8;

/// Scaling factors `(quality_pct, dims_pct, fps_pct)` for each congestion tier.
const TIER_SCALES: [(u32, u32, u32); 4] = [
    (100, 100, 100), // Tier 0: full requested quality
    (82, 100, 100),  // Tier 1: reduced bitrate, native resolution
    (65, 80, 80),    // Tier 2: moderate congestion
    (45, 65, 60),    // Tier 3: heavy congestion
];

fn healthy_queue_limit_ms(min_rtt_ms: f64) -> f64 {
    HEALTHY_QUEUE_BASE_MS + (min_rtt_ms * HEALTHY_QUEUE_RTT_RATIO).min(HEALTHY_QUEUE_RTT_CAP_MS)
}

fn saturation_queue_threshold_ms(min_rtt_ms: f64) -> f64 {
    healthy_queue_limit_ms(min_rtt_ms) + SATURATION_QUEUE_DEADBAND_MS
}

fn rebaseline_max_spread_ms(min_rtt_ms: f64) -> f64 {
    REBASELINE_SPREAD_BASE_MS + (min_rtt_ms * REBASELINE_SPREAD_RTT_RATIO).min(REBASELINE_SPREAD_RTT_CAP_MS)
}

/// Per-(subscriber, panel) baseline-relative ACK queuing-delay and in-flight
/// congestion controller with hysteresis.
///
/// Tracks a windowed minimum RTT baseline per `(subscriber, panel)` so links
/// with high propagation delay (for example trans-continental or satellite
/// links with full bandwidth-delay pipe depth) stay at full quality when
/// queuing delay is low, while sustained bufferbloat, window saturation paired
/// with rising queuing delay, or ACK timeouts step bitrate, dimensions, and
/// frame rate down across four discrete tiers without oscillating. At Tier 0
/// the baseline rises across a completed 30 s non-congested window; while
/// degraded (`tier > 0`), it only rises if RTT remains flat and non-oscillating
/// with zero timeouts across a 20 s stability window after stepping down
/// (indicating a propagation-delay shift rather than a rate-sensitive or
/// oscillating queue).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct AdaptiveQualityState {
    tier: u8,
    min_rtt_ms: Option<f64>,
    window_min_ms: Option<f64>,
    window_samples: u32,
    window_started_at: Option<Instant>,
    degraded_min_ms: Option<f64>,
    degraded_max_ms: Option<f64>,
    degraded_samples: u32,
    degraded_started_at: Option<Instant>,
    ewma_rtt_ms: Option<f64>,
    congested_since: Option<Instant>,
    healthy_since: Option<Instant>,
    congested_samples: u32,
    healthy_samples: u32,
    last_change: Option<Instant>,
}

impl AdaptiveQualityState {
    #[cfg(test)]
    pub(crate) const fn tier(self) -> u8 {
        self.tier
    }

    /// Record one frame acknowledgement and return `true` when the active quality tier changed.
    pub(crate) fn record_ack(&mut self, rtt: Duration, in_flight_before_ack: usize, now: Instant) -> bool {
        let sample_ms = rtt.as_secs_f64() * 1_000.0;
        let min_rtt = self.update_baseline(sample_ms, now);

        let ewma = match self.ewma_rtt_ms {
            Some(prev) => (EWMA_ALPHA * sample_ms) + ((1.0 - EWMA_ALPHA) * prev),
            None => sample_ms,
        };
        self.ewma_rtt_ms = Some(ewma);

        let queue_delay_ms = (ewma - min_rtt).max(0.0);
        let healthy_limit_ms = healthy_queue_limit_ms(min_rtt);
        let saturation_threshold_ms = saturation_queue_threshold_ms(min_rtt);

        let congested = queue_delay_ms >= CONGESTION_QUEUE_DELAY_MS
            || (in_flight_before_ack >= CONGESTION_IN_FLIGHT && queue_delay_ms >= saturation_threshold_ms);
        let healthy = !congested && queue_delay_ms <= healthy_limit_ms;

        if congested {
            self.clear_baseline_window();
            self.healthy_since = None;
            self.healthy_samples = 0;
            let since = *self.congested_since.get_or_insert(now);
            self.congested_samples = self.congested_samples.saturating_add(1);
            let cooldown_ok = self
                .last_change
                .is_none_or(|prev| now.saturating_duration_since(prev) >= STEP_DOWN_COOLDOWN);
            if self.tier < MAX_TIER
                && cooldown_ok
                && self.congested_samples >= STEP_DOWN_MIN_SAMPLES
                && now.saturating_duration_since(since) >= STEP_DOWN_HOLD
            {
                self.tier += 1;
                self.reset_windows(now);
                return true;
            }
            return false;
        }

        self.congested_since = None;
        self.congested_samples = 0;

        if self.tier == 0 && sample_ms > min_rtt {
            let _ = self.window_started_at.get_or_insert(now);
            self.window_min_ms = Some(self.window_min_ms.map_or(sample_ms, |prev| prev.min(sample_ms)));
            self.window_samples = self.window_samples.saturating_add(1);
        }

        if healthy && self.tier > 0 {
            let since = *self.healthy_since.get_or_insert(now);
            self.healthy_samples = self.healthy_samples.saturating_add(1);
            let cooldown_ok = self
                .last_change
                .is_none_or(|prev| now.saturating_duration_since(prev) >= STEP_UP_COOLDOWN);
            if cooldown_ok
                && self.healthy_samples >= STEP_UP_MIN_SAMPLES
                && now.saturating_duration_since(since) >= STEP_UP_HOLD
            {
                self.tier -= 1;
                self.reset_windows(now);
                return true;
            }
        } else {
            self.healthy_since = None;
            self.healthy_samples = 0;
        }
        false
    }

    /// Record an in-flight ACK timeout and step down immediately by two tiers.
    pub(crate) fn record_timeout(&mut self, now: Instant) -> bool {
        let next = self.tier.saturating_add(2).min(MAX_TIER);
        self.reset_windows(now);
        self.ewma_rtt_ms = None;
        if next != self.tier {
            self.tier = next;
            return true;
        }
        false
    }

    fn update_baseline(&mut self, sample_ms: f64, now: Instant) -> f64 {
        let Some(mut min_rtt) = self.min_rtt_ms else {
            self.min_rtt_ms = Some(sample_ms);
            self.reset_baseline_window(now);
            self.clear_degraded_window();
            return sample_ms;
        };

        if sample_ms <= min_rtt {
            self.min_rtt_ms = Some(sample_ms);
            self.reset_baseline_window(now);
            self.clear_degraded_window();
            return sample_ms;
        }

        if self.tier > 0 {
            return self.update_degraded_baseline(min_rtt, sample_ms, now);
        }

        if self.congested_since.is_none() {
            if let Some(started_at) = self.window_started_at {
                if now.saturating_duration_since(started_at) >= MIN_RTT_WINDOW {
                    if self.window_samples >= MIN_RTT_WINDOW_SAMPLES
                        && let Some(window_min) = self.window_min_ms
                    {
                        min_rtt = window_min;
                        self.min_rtt_ms = Some(min_rtt);
                    }
                    self.reset_baseline_window(now);
                }
            } else {
                self.reset_baseline_window(now);
            }
        }
        min_rtt
    }

    fn update_degraded_baseline(&mut self, mut min_rtt: f64, sample_ms: f64, now: Instant) -> f64 {
        let started_at = *self.degraded_started_at.get_or_insert(now);
        let d_min = self.degraded_min_ms.map_or(sample_ms, |prev| prev.min(sample_ms));
        let d_max = self.degraded_max_ms.map_or(sample_ms, |prev| prev.max(sample_ms));
        self.degraded_min_ms = Some(d_min);
        self.degraded_max_ms = Some(d_max);
        self.degraded_samples = self.degraded_samples.saturating_add(1);

        let elapsed = now.saturating_duration_since(started_at);
        if (d_max - d_min) > rebaseline_max_spread_ms(d_min) {
            if elapsed >= DEGRADED_REBASELINE_WINDOW {
                self.clear_degraded_window();
            }
            return min_rtt;
        }

        if self.degraded_samples >= DEGRADED_REBASELINE_MIN_SAMPLES && elapsed >= DEGRADED_REBASELINE_WINDOW {
            min_rtt = d_min;
            self.min_rtt_ms = Some(min_rtt);
            self.clear_degraded_window();
        }
        min_rtt
    }

    fn reset_baseline_window(&mut self, now: Instant) {
        self.window_started_at = Some(now);
        self.window_min_ms = None;
        self.window_samples = 0;
    }

    fn clear_baseline_window(&mut self) {
        self.window_started_at = None;
        self.window_min_ms = None;
        self.window_samples = 0;
    }

    fn clear_degraded_window(&mut self) {
        self.degraded_started_at = None;
        self.degraded_min_ms = None;
        self.degraded_max_ms = None;
        self.degraded_samples = 0;
    }

    /// Apply the active tier scaling to a subscriber's browser watch target.
    #[must_use]
    pub(crate) fn scale_browser_target(self, target: &BrowserWatchTarget) -> BrowserWatchTarget {
        if self.tier == 0 {
            return target.clone();
        }
        let (q_pct, dim_pct, fps_pct) = TIER_SCALES[usize::from(self.tier.min(MAX_TIER))];
        let mut out = target.clone();
        out.quality = scale_clamped(target.quality, q_pct, MIN_BROWSER_QUALITY, MAX_BROWSER_QUALITY);
        out.max_width = scale_even_clamped(
            target.max_width,
            dim_pct,
            MIN_BROWSER_VIEWPORT_WIDTH,
            MAX_BROWSER_VIEWPORT_WIDTH,
        );
        out.max_height = scale_even_clamped(
            target.max_height,
            dim_pct,
            MIN_BROWSER_VIEWPORT_HEIGHT,
            MAX_BROWSER_VIEWPORT_HEIGHT,
        );
        out.max_fps = scale_clamped(target.max_fps, fps_pct, MIN_BROWSER_FPS, MAX_BROWSER_FPS);
        out
    }

    /// Apply the active tier scaling to a subscriber's device watch target.
    #[must_use]
    pub(crate) fn scale_device_target(self, target: &DeviceWatchTarget) -> DeviceWatchTarget {
        if self.tier == 0 {
            return target.clone();
        }
        let (q_pct, dim_pct, fps_pct) = TIER_SCALES[usize::from(self.tier.min(MAX_TIER))];
        let mut out = target.clone();
        out.quality = scale_clamped(target.quality, q_pct, MIN_DEVICE_QUALITY, MAX_DEVICE_QUALITY);
        out.max_width = scale_even_clamped(
            target.max_width,
            dim_pct,
            MIN_DEVICE_FRAMEBUFFER_WIDTH,
            MAX_DEVICE_FRAMEBUFFER_WIDTH,
        );
        out.max_height = scale_even_clamped(
            target.max_height,
            dim_pct,
            MIN_DEVICE_FRAMEBUFFER_HEIGHT,
            MAX_DEVICE_FRAMEBUFFER_HEIGHT,
        );
        let max_fps = if target.preferred_format == DeviceFrameFormat::H264 as i32 {
            MAX_DEVICE_H264_FPS
        } else {
            MAX_DEVICE_FPS
        };
        out.max_fps = scale_clamped(target.max_fps, fps_pct, MIN_DEVICE_FPS, max_fps);
        out
    }

    fn reset_windows(&mut self, now: Instant) {
        self.clear_baseline_window();
        self.clear_degraded_window();
        self.congested_since = None;
        self.healthy_since = None;
        self.congested_samples = 0;
        self.healthy_samples = 0;
        self.last_change = Some(now);
    }
}

fn scale_clamped(value: u32, pct: u32, min_val: u32, max_val: u32) -> u32 {
    let scaled = value.saturating_mul(pct).saturating_add(50) / 100;
    scaled.clamp(min_val, max_val)
}

fn scale_even_clamped(value: u32, pct: u32, min_val: u32, max_val: u32) -> u32 {
    let scaled = scale_clamped(value, pct, min_val, max_val);
    (scaled & !1).clamp(min_val, max_val)
}

#[cfg(test)]
mod tests {
    use horizon_sync_protocol::BrowserFrameFormat;

    use super::*;

    fn sample_browser_target() -> BrowserWatchTarget {
        BrowserWatchTarget {
            node_id: "node-a".into(),
            panel_id: "br-1".into(),
            max_width: 1_600,
            max_height: 900,
            max_fps: 20,
            quality: 80,
            preferred_format: BrowserFrameFormat::H264 as i32,
            key_frame_epoch: 0,
        }
    }

    #[test]
    fn healthy_acks_stay_at_tier_zero_and_preserve_target() {
        let mut abr = AdaptiveQualityState::default();
        let t0 = Instant::now();
        for i in 0..20 {
            let changed = abr.record_ack(Duration::from_millis(25), 1, t0 + Duration::from_millis(i * 50));
            assert!(!changed);
        }
        assert_eq!(abr.tier(), 0);
        let target = sample_browser_target();
        assert_eq!(abr.scale_browser_target(&target), target);
    }

    #[test]
    fn steady_high_base_rtt_link_stays_at_tier_zero() {
        let mut abr = AdaptiveQualityState::default();
        let t0 = Instant::now();
        // A fast trans-continental or satellite link with steady 200 ms base RTT
        // and moderate in-flight depth (4/8) has zero queuing bloat and stays at Tier 0.
        for i in 0..80 {
            let changed = abr.record_ack(Duration::from_millis(200), 4, t0 + Duration::from_millis(i * 100));
            assert!(!changed);
        }
        assert_eq!(abr.tier(), 0);
        let target = sample_browser_target();
        assert_eq!(abr.scale_browser_target(&target), target);
    }

    #[test]
    fn sustained_queuing_delay_steps_down_and_recovers_with_hysteresis() {
        let mut abr = AdaptiveQualityState::default();
        let t0 = Instant::now();

        // Establish a clean 25 ms baseline RTT.
        assert!(!abr.record_ack(Duration::from_millis(25), 1, t0));
        assert_eq!(abr.tier(), 0);

        // Single bloated spike does not step down immediately.
        assert!(!abr.record_ack(Duration::from_millis(260), 2, t0 + Duration::from_millis(100)));
        assert_eq!(abr.tier(), 0);

        // Sustained queuing delay (+120 ms over 25 ms baseline) past 1.5 s steps down one tier.
        let mut stepped_down = false;
        for i in 1..=10 {
            if abr.record_ack(Duration::from_millis(260), 2, t0 + Duration::from_millis(100 + i * 300)) {
                stepped_down = true;
                break;
            }
        }
        assert!(stepped_down);
        assert_eq!(abr.tier(), 1);
        let scaled_t1 = abr.scale_browser_target(&sample_browser_target());
        assert_eq!(
            (scaled_t1.max_width, scaled_t1.max_height, scaled_t1.quality),
            (1_600, 900, 66)
        );

        // Brief recovery (< 6 s) holds Tier 1 steady without oscillating.
        let rec_start = t0 + Duration::from_secs(4);
        for i in 0..10 {
            let changed = abr.record_ack(Duration::from_millis(25), 1, rec_start + Duration::from_millis(i * 400));
            assert!(!changed);
        }
        assert_eq!(abr.tier(), 1);

        // Sustained healthy ACKs past 6 s step back up to Tier 0.
        let mut stepped_up = false;
        for i in 0..15 {
            if abr.record_ack(
                Duration::from_millis(25),
                1,
                rec_start + Duration::from_secs(5) + Duration::from_millis(i * 700),
            ) {
                stepped_up = true;
                break;
            }
        }
        assert!(stepped_up);
        assert_eq!(abr.tier(), 0);
    }

    #[test]
    fn steady_moderate_rtt_recovers_after_ack_timeout() {
        let mut abr = AdaptiveQualityState::default();
        let t0 = Instant::now();
        assert!(!abr.record_ack(Duration::from_millis(120), 2, t0));
        assert!(abr.record_timeout(t0 + Duration::from_secs(1)));
        assert_eq!(abr.tier(), 2);

        // Clean 120 ms ACKs (at baseline RTT) step back up Tier 2 -> Tier 1 -> Tier 0.
        let mut t = t0 + Duration::from_secs(2);
        for _ in 0..40 {
            t += Duration::from_millis(500);
            let _ = abr.record_ack(Duration::from_millis(120), 2, t);
        }
        assert_eq!(abr.tier(), 0);
    }

    #[test]
    fn steady_high_base_rtt_with_full_window_stays_at_tier_zero() {
        let mut abr = AdaptiveQualityState::default();
        let t0 = Instant::now();
        // A 300 ms intercontinental link at 20 fps naturally carries 6-8 frames
        // in flight (BDP = fps * RTT) with zero queuing bloat and stays at Tier 0.
        for i in 0..200u64 {
            let depth = 6 + usize::try_from(i % 3).unwrap_or(0);
            let changed = abr.record_ack(Duration::from_millis(300), depth, t0 + Duration::from_millis(i * 50));
            assert!(!changed);
        }
        assert_eq!(abr.tier(), 0);
        let target = sample_browser_target();
        assert_eq!(abr.scale_browser_target(&target), target);

        // Even a 600 ms satellite link saturating the 8-frame window stays at Tier 0.
        let mut sat = AdaptiveQualityState::default();
        for i in 0..120u64 {
            let changed = sat.record_ack(Duration::from_millis(600), 8, t0 + Duration::from_millis(i * 100));
            assert!(!changed);
        }
        assert_eq!(sat.tier(), 0);
    }

    #[test]
    fn sustained_congestion_past_baseline_window_never_steps_up() {
        let mut abr = AdaptiveQualityState::default();
        let t0 = Instant::now();

        // Establish a clean 25 ms baseline RTT.
        assert!(!abr.record_ack(Duration::from_millis(25), 1, t0));
        assert_eq!(abr.tier(), 0);

        // Hold oscillating bufferbloat around 300 ms EWMA (250-350 ms queue swing) at
        // low in-flight depth (<= 4) for 65 s, well past both the 30 s Tier-0 window
        // and 20 s degraded stability window. The controller must reach Tier 3 and
        // never step back up while the queue remains bloated.
        let bloated_rtts = [250u64, 290, 340, 310, 260, 350];
        let mut t = t0;
        let mut max_tier = 0u8;
        for i in 0..130usize {
            t += Duration::from_millis(500);
            let rtt = Duration::from_millis(bloated_rtts[i % bloated_rtts.len()]);
            let _ = abr.record_ack(rtt, 2, t);
            assert!(
                abr.tier() >= max_tier,
                "tier stepped up from {max_tier} to {} during sustained ~300 ms bufferbloat at +{}s",
                abr.tier(),
                t.saturating_duration_since(t0).as_secs()
            );
            max_tier = max_tier.max(abr.tier());
        }
        assert_eq!(abr.tier(), MAX_TIER);

        // Once queuing clears back to 25 ms, the controller recovers cleanly to Tier 0.
        for _ in 0..80 {
            t += Duration::from_millis(500);
            let _ = abr.record_ack(Duration::from_millis(25), 1, t);
        }
        assert_eq!(abr.tier(), 0);
    }

    #[test]
    fn low_first_sample_then_steady_higher_rtt_recovers_after_timeout() {
        let t0 = Instant::now();

        // Case A: 40 ms initial sample, then steady 115 ms at Tier 0 past the 30 s
        // baseline window, followed by an ACK timeout -> recovers to Tier 0.
        let mut after_window = AdaptiveQualityState::default();
        assert!(!after_window.record_ack(Duration::from_millis(40), 2, t0));
        let mut t = t0;
        for _ in 0..70 {
            t += Duration::from_millis(500);
            assert!(!after_window.record_ack(Duration::from_millis(115), 2, t));
        }
        assert_eq!(after_window.tier(), 0);
        t += Duration::from_secs(1);
        assert!(after_window.record_timeout(t));
        assert_eq!(after_window.tier(), 2);
        for _ in 0..40 {
            t += Duration::from_millis(500);
            let _ = after_window.record_ack(Duration::from_millis(115), 2, t);
        }
        assert_eq!(after_window.tier(), 0);

        // Case B: 40 ms initial sample, then steady 115 ms with an early timeout
        // before the 30 s Tier-0 window finishes -> degraded stability window
        // re-baselines to 115 ms and recovers to Tier 0.
        let mut early_timeout = AdaptiveQualityState::default();
        assert!(!early_timeout.record_ack(Duration::from_millis(40), 2, t0));
        let mut t2 = t0;
        for _ in 0..6 {
            t2 += Duration::from_millis(500);
            assert!(!early_timeout.record_ack(Duration::from_millis(115), 2, t2));
        }
        t2 += Duration::from_secs(1);
        assert!(early_timeout.record_timeout(t2));
        assert_eq!(early_timeout.tier(), 2);
        for _ in 0..90 {
            t2 += Duration::from_millis(500);
            let _ = early_timeout.record_ack(Duration::from_millis(115), 2, t2);
        }
        assert_eq!(early_timeout.tier(), 0);
    }

    #[test]
    fn low_first_sample_then_steady_high_rtt_rebaselines_off_tier_three() {
        let t0 = Instant::now();

        // 40 ms initial sample followed by steady 170 ms propagation delay: initially
        // steps down because queue_delay = 130 ms >= 120 ms, then observes flat RTT
        // after the rate drop, re-baselines to 170 ms, and recovers to Tier 0.
        let mut abr = AdaptiveQualityState::default();
        assert!(!abr.record_ack(Duration::from_millis(40), 2, t0));
        let mut t = t0;
        let mut reached_degraded = false;
        for _ in 0..140 {
            t += Duration::from_millis(500);
            let _ = abr.record_ack(Duration::from_millis(170), 2, t);
            if abr.tier() == MAX_TIER {
                reached_degraded = true;
            }
        }
        assert!(reached_degraded);
        assert_eq!(abr.tier(), 0);

        // Also recovers when the new mobile route has light radio jitter (+/- 12 ms).
        let mut mobile = AdaptiveQualityState::default();
        assert!(!mobile.record_ack(Duration::from_millis(40), 2, t0));
        let jitter = [158u64, 170, 182, 166, 174];
        let mut tm = t0;
        for i in 0..140usize {
            tm += Duration::from_millis(500);
            let _ = mobile.record_ack(Duration::from_millis(jitter[i % jitter.len()]), 2, tm);
        }
        assert_eq!(mobile.tier(), 0);
    }

    #[test]
    fn window_saturation_with_moderate_queuing_delay_steps_down() {
        let mut abr = AdaptiveQualityState::default();
        let t0 = Instant::now();
        assert!(!abr.record_ack(Duration::from_millis(25), 1, t0));

        // 95 ms RTT on a 25 ms baseline (70 ms queuing delay) is below the 120 ms
        // standalone threshold, but paired with a saturated in-flight window (>= 6)
        // it still detects congestion and steps down to Tier 1.
        let mut stepped_down = false;
        for i in 1..=20u64 {
            if abr.record_ack(Duration::from_millis(95), 7, t0 + Duration::from_millis(i * 250)) {
                stepped_down = true;
                break;
            }
        }
        assert!(stepped_down);
        assert_eq!(abr.tier(), 1);
    }

    #[test]
    fn steady_high_base_rtt_with_full_window_recovers_after_ack_timeout() {
        let mut abr = AdaptiveQualityState::default();
        let t0 = Instant::now();
        assert!(!abr.record_ack(Duration::from_millis(300), 7, t0));
        assert!(abr.record_timeout(t0 + Duration::from_secs(1)));
        assert_eq!(abr.tier(), 2);

        // Clean 300 ms ACKs at natural BDP depth (6-8) recover Tier 2 -> Tier 1 -> Tier 0.
        let mut t = t0 + Duration::from_secs(2);
        for i in 0..40u64 {
            t += Duration::from_millis(500);
            let depth = 6 + usize::try_from(i % 3).unwrap_or(0);
            let _ = abr.record_ack(Duration::from_millis(300), depth, t);
        }
        assert_eq!(abr.tier(), 0);
    }

    #[test]
    fn ack_timeout_steps_down_immediately_and_clamps_within_protocol_bounds() {
        let mut abr = AdaptiveQualityState::default();
        let t0 = Instant::now();
        assert!(abr.record_timeout(t0));
        assert_eq!(abr.tier(), 2);

        let scaled = abr.scale_browser_target(&sample_browser_target());
        assert_eq!(scaled.max_width, 1_280);
        assert_eq!(scaled.max_height, 720);
        assert_eq!(scaled.quality, 52);
        assert_eq!(scaled.max_fps, 16);

        assert!(abr.record_timeout(t0 + Duration::from_secs(3)));
        assert_eq!(abr.tier(), 3);
        assert!(!abr.record_timeout(t0 + Duration::from_secs(6)));
        assert_eq!(abr.tier(), 3);
    }
}
