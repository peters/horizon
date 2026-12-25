use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::config::DeviceMirrorConfig;

/// Floor below which the shared encode budget never reduces a watched panel's frame rate
/// (unless the watcher itself asked for fewer than 5 fps).
pub const MIN_BUDGET_FPS: u32 = 5;

/// Activity window after which a watched panel with no encoded frames stops reserving CPU
/// budget so completely static/idle panels never throttle active ones.
pub(crate) const PANEL_IDLE_WINDOW: Duration = Duration::from_secs(2);

/// Exponential moving average weight for new encode duration samples.
const EMA_ALPHA: f64 = 0.25;

/// Fraction of budget below which the controller resumes raising the shared rate scale.
/// Between 80% and 100% of budget, the scale holds steady without raising.
const RAISE_HYSTERESIS_RATIO: f64 = 0.80;

/// Step size when recovering the shared scale factor after load falls below the hysteresis band.
const RAISE_STEP: f64 = 0.10;

#[derive(Clone, Copy, Debug)]
struct PanelBudgetState {
    asked_fps: u32,
    ema_cost_us: Option<f64>,
    last_encoded_at: Option<Instant>,
}

/// Deterministic CPU budget controller shared across all watched device and browser H.264 panels
/// on a home.
///
/// Tracks a moving average of encode time per panel. When the sum of `asked_fps * ema_cost`
/// across all watched panels exceeds `budget_percent` of one core, scales down every panel's
/// effective frame rate by the same factor (never below [`MIN_BUDGET_FPS`]), and holds the
/// reduced scale steady until total load falls below 80% of the budget.
#[derive(Clone, Debug)]
pub(crate) struct EncodeBudgetController {
    budget_us_per_sec: f64,
    scale_factor: f64,
    panels: HashMap<String, PanelBudgetState>,
}

impl Default for EncodeBudgetController {
    fn default() -> Self {
        Self::new(DeviceMirrorConfig::default().encode_budget_percent)
    }
}

impl EncodeBudgetController {
    #[must_use]
    pub(crate) fn new(budget_percent: u32) -> Self {
        let clamped = budget_percent.clamp(25, 400);
        Self {
            budget_us_per_sec: f64::from(clamped) * 10_000.0,
            scale_factor: 1.0,
            panels: HashMap::new(),
        }
    }

    pub(crate) fn reset(&mut self) {
        self.panels.clear();
        self.scale_factor = 1.0;
    }

    pub(crate) fn set_panel_asked_fps(&mut self, panel_id: &str, asked_fps: u32) {
        if asked_fps == 0 {
            self.panels.remove(panel_id);
        } else if let Some(entry) = self.panels.get_mut(panel_id) {
            entry.asked_fps = asked_fps;
        } else {
            self.panels.insert(
                panel_id.to_string(),
                PanelBudgetState {
                    asked_fps,
                    ema_cost_us: None,
                    last_encoded_at: None,
                },
            );
        }
        self.recompute_scale();
    }

    pub(crate) fn remove_panel(&mut self, panel_id: &str) {
        if self.panels.remove(panel_id).is_some() {
            self.recompute_scale();
        }
    }

    /// Drop stale encode-cost reservations for panels that have not encoded a frame within
    /// [`PANEL_IDLE_WINDOW`], returning `true` if any panel transitioned from active to idle.
    pub(crate) fn expire_idle(&mut self, now: Instant) -> bool {
        let changed = self.expire_idle_without_recompute(now);
        if changed {
            self.recompute_scale();
        }
        changed
    }

    fn expire_idle_without_recompute(&mut self, now: Instant) -> bool {
        let mut expired = false;
        for entry in self.panels.values_mut() {
            if entry
                .last_encoded_at
                .is_some_and(|last| now.saturating_duration_since(last) >= PANEL_IDLE_WINDOW)
            {
                entry.ema_cost_us = None;
                entry.last_encoded_at = None;
                expired = true;
            }
        }
        expired
    }

    pub(crate) fn record_encode_cost_at(&mut self, panel_id: &str, cost: Duration, now: Instant) {
        self.expire_idle_without_recompute(now);
        #[allow(clippy::cast_precision_loss)]
        let sample_us = cost.as_micros() as f64;
        if let Some(entry) = self.panels.get_mut(panel_id) {
            entry.ema_cost_us = Some(match entry.ema_cost_us {
                Some(prev) => prev * (1.0 - EMA_ALPHA) + sample_us * EMA_ALPHA,
                None => sample_us,
            });
            entry.last_encoded_at = Some(now);
            self.recompute_scale();
        }
    }

    #[cfg(test)]
    pub(crate) fn record_encode_cost(&mut self, panel_id: &str, cost: Duration) {
        self.record_encode_cost_at(panel_id, cost, Instant::now());
    }

    #[must_use]
    pub(crate) fn effective_fps(&self, asked_fps: u32) -> u32 {
        if asked_fps <= MIN_BUDGET_FPS {
            return asked_fps;
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let scaled = (f64::from(asked_fps) * self.scale_factor).floor() as u32;
        scaled.clamp(MIN_BUDGET_FPS, asked_fps)
    }

    #[cfg(test)]
    pub(crate) fn scale_factor(&self) -> f64 {
        self.scale_factor
    }

    fn recompute_scale(&mut self) {
        let asked_load_us: f64 = self
            .panels
            .values()
            .filter_map(|p| p.ema_cost_us.map(|us| us * f64::from(p.asked_fps)))
            .sum();
        if asked_load_us <= 0.0 {
            self.scale_factor = 1.0;
            return;
        }
        if asked_load_us > self.budget_us_per_sec {
            let needed = (self.budget_us_per_sec / asked_load_us).clamp(0.0, 1.0);
            if needed < self.scale_factor {
                self.scale_factor = needed;
                return;
            }
        }
        if self.scale_factor < 1.0 {
            let active_load_us = asked_load_us * self.scale_factor;
            if active_load_us <= self.budget_us_per_sec * RAISE_HYSTERESIS_RATIO {
                let target = (self.budget_us_per_sec / asked_load_us).min(1.0);
                self.scale_factor = (self.scale_factor + RAISE_STEP).min(target).min(1.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_scales_all_panels_equally_and_floors_at_5_fps() {
        // 100% of one core = 1_000_000 us/s.
        let mut ctrl = EncodeBudgetController::new(100);
        ctrl.set_panel_asked_fps("p1", 30);
        ctrl.set_panel_asked_fps("p2", 30);
        // 25 ms per frame at 30 fps = 750 ms/s per panel -> 1500 ms/s total (> 1000 ms/s).
        ctrl.record_encode_cost("p1", Duration::from_millis(25));
        ctrl.record_encode_cost("p2", Duration::from_millis(25));
        // Needed scale = 1000 / 1500 = 0.666... -> 30 * 0.666 = 20 fps for both.
        assert_eq!(ctrl.effective_fps(30), 20);
        assert_eq!(ctrl.effective_fps(15), 10);

        // Extreme load: 100 ms/frame on both -> 6000 ms/s -> scale 0.166, floor at 5 fps.
        for _ in 0..20 {
            ctrl.record_encode_cost("p1", Duration::from_millis(100));
            ctrl.record_encode_cost("p2", Duration::from_millis(100));
        }
        assert_eq!(ctrl.effective_fps(30), MIN_BUDGET_FPS);
        // A panel asking for 3 fps stays at 3 fps (never raised above asked).
        assert_eq!(ctrl.effective_fps(3), 3);
    }

    #[test]
    fn budget_holds_steady_in_hysteresis_band_and_recovers_when_load_falls() {
        let mut ctrl = EncodeBudgetController::new(100);
        ctrl.set_panel_asked_fps("p1", 30);
        // 50 ms/frame at 30 fps = 1500 ms/s -> scale drops to 0.666...
        ctrl.record_encode_cost("p1", Duration::from_millis(50));
        let reduced = ctrl.scale_factor();
        assert!(reduced < 0.70);

        // Slightly lower cost so active load stays in 80%..=100% band: scale must NOT rise.
        ctrl.record_encode_cost("p1", Duration::from_millis(45));
        assert!(
            (ctrl.scale_factor() - reduced).abs() < f64::EPSILON,
            "scale must not rise while active load is above 80% of budget"
        );

        // Load falls well below budget: scale recovers back toward 1.0.
        for _ in 0..30 {
            ctrl.record_encode_cost("p1", Duration::from_millis(5));
        }
        assert!((ctrl.scale_factor() - 1.0).abs() < 1e-6);
        assert_eq!(ctrl.effective_fps(30), 30);
    }

    #[test]
    fn removing_panel_frees_budget_for_remaining_panels() {
        let mut ctrl = EncodeBudgetController::new(100);
        ctrl.set_panel_asked_fps("p1", 30);
        ctrl.set_panel_asked_fps("p2", 30);
        ctrl.record_encode_cost("p1", Duration::from_millis(25));
        ctrl.record_encode_cost("p2", Duration::from_millis(25));
        assert_eq!(ctrl.effective_fps(30), 20);

        ctrl.remove_panel("p2");
        // p1 alone at 25ms * 30 = 750ms/s; at scale 0.666 active load is 500ms/s (<= 800ms/s),
        // so scale starts recovering immediately.
        assert!(ctrl.scale_factor() > 0.67);
    }

    #[test]
    fn idle_panel_stops_reserving_budget_after_activity_window_and_recovers_when_resumed() {
        let mut ctrl = EncodeBudgetController::new(100);
        ctrl.set_panel_asked_fps("active", 30);
        ctrl.set_panel_asked_fps("static", 30);
        let t0 = Instant::now();
        // Both active: 25 ms * 30 fps each = 1500 ms/s > 1000 ms/s -> 20 fps.
        ctrl.record_encode_cost_at("active", Duration::from_millis(25), t0);
        ctrl.record_encode_cost_at("static", Duration::from_millis(25), t0);
        assert_eq!(ctrl.effective_fps(30), 20);

        // Before 2 s elapses, "static" still counts against the budget.
        ctrl.record_encode_cost_at("active", Duration::from_millis(25), t0 + Duration::from_millis(1_500));
        assert_eq!(ctrl.effective_fps(30), 20);

        // Once "static" has encoded nothing for PANEL_IDLE_WINDOW (2 s), its reservation expires
        // and "active" (750 ms/s <= 1000 ms/s) recovers back to 30 fps.
        for step in 0..5u64 {
            let ts = t0 + PANEL_IDLE_WINDOW + Duration::from_millis(step * 40);
            ctrl.record_encode_cost_at("active", Duration::from_millis(25), ts);
        }
        assert_eq!(ctrl.effective_fps(30), 30);

        // If all panels go idle for PANEL_IDLE_WINDOW, expire_idle resets scale to 1.0 immediately.
        for step in 0..10u64 {
            ctrl.record_encode_cost_at(
                "active",
                Duration::from_millis(50),
                t0 + Duration::from_secs(3) + Duration::from_millis(step * 40),
            );
        }
        assert!(ctrl.effective_fps(30) < 30);
        assert!(ctrl.expire_idle(t0 + Duration::from_secs(4) + PANEL_IDLE_WINDOW));
        assert_eq!(ctrl.effective_fps(30), 30);
        // Repeated idle checks without newly expired panels are a no-op.
        assert!(!ctrl.expire_idle(t0 + Duration::from_secs(5) + PANEL_IDLE_WINDOW));
    }
}
