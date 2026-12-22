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
const CONGESTION_RTT_MS: f64 = 180.0;
const HEALTHY_RTT_MS: f64 = 80.0;
const CONGESTION_IN_FLIGHT: usize = 6;
const HEALTHY_IN_FLIGHT: usize = 2;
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

/// Per-(subscriber, panel) ACK-RTT and in-flight congestion controller with hysteresis.
///
/// Tracks four discrete quality tiers so links with low RTT stay at full requested
/// detail while congested connections step bitrate, dimensions, and frame rate down
/// without causing continuous encoder restarts.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct AdaptiveQualityState {
    tier: u8,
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
        let ewma = match self.ewma_rtt_ms {
            Some(prev) => (EWMA_ALPHA * sample_ms) + ((1.0 - EWMA_ALPHA) * prev),
            None => sample_ms,
        };
        self.ewma_rtt_ms = Some(ewma);

        let congested = ewma >= CONGESTION_RTT_MS || in_flight_before_ack >= CONGESTION_IN_FLIGHT;
        let healthy = ewma <= HEALTHY_RTT_MS && in_flight_before_ack <= HEALTHY_IN_FLIGHT;

        if congested {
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
        self.ewma_rtt_ms = Some(CONGESTION_RTT_MS * 2.0);
        if next != self.tier {
            self.tier = next;
            return true;
        }
        false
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
    fn sustained_high_rtt_steps_down_and_sustained_low_rtt_recovers_with_hysteresis() {
        let mut abr = AdaptiveQualityState::default();
        let t0 = Instant::now();

        // Single high-RTT spike does not step down immediately.
        assert!(!abr.record_ack(Duration::from_millis(260), 2, t0));
        assert_eq!(abr.tier(), 0);

        // Sustained high RTT past hold window steps down one tier.
        assert!(!abr.record_ack(Duration::from_millis(260), 2, t0 + Duration::from_millis(800)));
        assert!(abr.record_ack(Duration::from_millis(260), 2, t0 + Duration::from_millis(1_600)));
        assert_eq!(abr.tier(), 1);
        let scaled_t1 = abr.scale_browser_target(&sample_browser_target());
        assert_eq!(
            (scaled_t1.max_width, scaled_t1.max_height, scaled_t1.quality),
            (1_600, 900, 66)
        );

        // Brief recovery (< 6 s) holds Tier 1 steady without oscillating.
        let rec_start = t0 + Duration::from_secs(2);
        for i in 0..10 {
            let changed = abr.record_ack(Duration::from_millis(20), 1, rec_start + Duration::from_millis(i * 400));
            assert!(!changed);
        }
        assert_eq!(abr.tier(), 1);

        // Sustained healthy ACKs past 6 s step back up to Tier 0.
        let mut stepped_up = false;
        for i in 0..15 {
            if abr.record_ack(
                Duration::from_millis(20),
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
