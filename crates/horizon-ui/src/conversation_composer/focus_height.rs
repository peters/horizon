//! Focus-driven height animation for the conversation composer text field.
//!
//! At rest the field sits at one line (`REST_FIELD_LINES`). When focused it
//! eases out over [`FOCUS_HEIGHT_ANIM_SECS`] to [`FOCUSED_MIN_FIELD_LINES`]
//! lines, grows with content up to [`MAX_FIELD_LINES`] lines, and eases back
//! to one line only when focus leaves **and** the draft is empty. Repaints are
//! requested exclusively while an ease is in progress.

use super::paint::FIELD_LINE_HEIGHT;

/// Resting minimum height in lines when unfocused and empty.
pub const REST_FIELD_LINES: f32 = 1.0;
/// Comfortable minimum height in lines while the composer field holds focus.
pub const FOCUSED_MIN_FIELD_LINES: f32 = 3.0;
/// Maximum visible height in lines before the composer field scrolls internally.
pub const MAX_FIELD_LINES: f32 = 8.0;
/// Duration of the focus-expand / blur-collapse ease-out animation (120 ms).
pub const FOCUS_HEIGHT_ANIM_SECS: f64 = 0.12;

/// Resting minimum height in logical points.
pub const REST_FIELD_HEIGHT: f32 = REST_FIELD_LINES * FIELD_LINE_HEIGHT;
/// Focused minimum height in logical points.
pub const FOCUSED_MIN_FIELD_HEIGHT: f32 = FOCUSED_MIN_FIELD_LINES * FIELD_LINE_HEIGHT;

/// Cubic ease-out curve mapping `[0, 1] -> [0, 1]`.
#[must_use]
pub fn ease_out_cubic(t: f32) -> f32 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    1.0 - inv * inv * inv
}

/// Pure, clock-driven state for animating the composer field's minimum height.
#[derive(Clone, Copy, Debug)]
pub(super) struct FocusHeightAnim {
    initialized: bool,
    current: f32,
    from: f32,
    target: f32,
    started_at: Option<f64>,
    last_rendered_height: f32,
    last_content_height: f32,
}

impl Default for FocusHeightAnim {
    fn default() -> Self {
        Self::new()
    }
}

impl FocusHeightAnim {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            initialized: false,
            current: REST_FIELD_HEIGHT,
            from: REST_FIELD_HEIGHT,
            target: REST_FIELD_HEIGHT,
            started_at: None,
            last_rendered_height: REST_FIELD_HEIGHT,
            last_content_height: REST_FIELD_HEIGHT,
        }
    }

    /// Advance the animation to `now` and return `(min_height, is_animating)`.
    ///
    /// When `is_animating` is `false`, callers must not request extra repaints.
    pub fn step(
        &mut self,
        now: f64,
        focused: bool,
        draft_empty: bool,
        rest_height: f32,
        focused_min_height: f32,
    ) -> (f32, bool) {
        let desired = if focused {
            focused_min_height.max(rest_height)
        } else if draft_empty {
            rest_height
        } else {
            self.target.max(rest_height)
        };

        if !self.initialized {
            self.initialized = true;
            self.current = desired;
            self.from = desired;
            self.target = desired;
            self.started_at = None;
            return (self.current, false);
        }

        if (desired - self.target).abs() > 0.5 {
            self.from = self.current;
            self.target = desired;
            self.started_at = Some(now);
        }

        if let Some(start) = self.started_at {
            let elapsed = (now - start).max(0.0);
            let progress = (elapsed / FOCUS_HEIGHT_ANIM_SECS).clamp(0.0, 1.0);
            #[allow(clippy::cast_possible_truncation)]
            let eased = ease_out_cubic(progress as f32);
            self.current = self.from + (self.target - self.from) * eased;
            if progress >= 1.0 || (self.current - self.target).abs() < 0.25 {
                self.current = self.target;
                self.started_at = None;
                return (self.current, false);
            }
            return (self.current, true);
        }

        self.current = self.target;
        (self.current, false)
    }

    /// Record the actual rendered field height and content height from this frame.
    pub fn record_rendered(&mut self, rendered_height: f32, content_height: f32) {
        self.last_rendered_height = rendered_height;
        self.last_content_height = content_height;
    }

    /// Predict the height delta for the upcoming frame without mutating state,
    /// so the parent layout can adjust the transcript/composer split on the
    /// same frame with zero one-frame lag.
    #[must_use]
    pub fn predict_height_delta(
        &self,
        now: f64,
        focused: bool,
        draft_empty: bool,
        rest_height: f32,
        focused_min_height: f32,
        cap_height: f32,
    ) -> f32 {
        let mut preview = *self;
        let (next_min, _) = preview.step(now, focused, draft_empty, rest_height, focused_min_height);
        let next_rendered = self.last_content_height.max(next_min).min(cap_height);
        next_rendered - self.last_rendered_height
    }

    /// Whether a focus/blur ease is currently running.
    #[cfg(test)]
    #[must_use]
    pub const fn is_animating(&self) -> bool {
        self.started_at.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rest_is_one_line_and_focus_eases_to_three_lines_in_120ms() {
        let mut anim = FocusHeightAnim::new();
        let (h0, animating0) = anim.step(0.0, false, true, REST_FIELD_HEIGHT, FOCUSED_MIN_FIELD_HEIGHT);
        assert!((h0 - REST_FIELD_HEIGHT).abs() < 0.01);
        assert!(!animating0);

        // Gain focus at t = 1.0: starts animating from 1 line toward 3 lines.
        let (h_start, animating_start) = anim.step(1.0, true, true, REST_FIELD_HEIGHT, FOCUSED_MIN_FIELD_HEIGHT);
        assert!((h_start - REST_FIELD_HEIGHT).abs() < 0.01);
        assert!(animating_start);

        // Halfway (60 ms): ease-out cubic at t=0.5 is 0.875 of the way.
        let (h_mid, animating_mid) = anim.step(1.06, true, true, REST_FIELD_HEIGHT, FOCUSED_MIN_FIELD_HEIGHT);
        assert!(h_mid > REST_FIELD_HEIGHT + 20.0);
        assert!(h_mid < FOCUSED_MIN_FIELD_HEIGHT);
        assert!(animating_mid);

        // At 120 ms: settled at 3 lines, stops requesting repaints.
        let (h_end, animating_end) = anim.step(
            1.0 + FOCUS_HEIGHT_ANIM_SECS,
            true,
            true,
            REST_FIELD_HEIGHT,
            FOCUSED_MIN_FIELD_HEIGHT,
        );
        assert!((h_end - FOCUSED_MIN_FIELD_HEIGHT).abs() < 0.01);
        assert!(!animating_end);
        assert!(!anim.is_animating());
    }

    #[test]
    fn blur_collapses_when_empty_and_keeps_height_when_draft_exists() {
        let mut anim = FocusHeightAnim::new();
        let _ = anim.step(0.0, true, true, REST_FIELD_HEIGHT, FOCUSED_MIN_FIELD_HEIGHT);
        let (h_focused, _) = anim.step(
            FOCUS_HEIGHT_ANIM_SECS,
            true,
            true,
            REST_FIELD_HEIGHT,
            FOCUSED_MIN_FIELD_HEIGHT,
        );
        assert!((h_focused - FOCUSED_MIN_FIELD_HEIGHT).abs() < 0.01);

        // Lose focus with a non-empty draft: height stays at 3 lines, no animation.
        let (h_draft, animating_draft) = anim.step(1.0, false, false, REST_FIELD_HEIGHT, FOCUSED_MIN_FIELD_HEIGHT);
        assert!((h_draft - FOCUSED_MIN_FIELD_HEIGHT).abs() < 0.01);
        assert!(!animating_draft);

        // Clear draft while still unfocused: eases back to 1 line.
        let (_, animating_collapse) = anim.step(2.0, false, true, REST_FIELD_HEIGHT, FOCUSED_MIN_FIELD_HEIGHT);
        assert!(animating_collapse);
        let (h_rest, animating_done) = anim.step(
            2.0 + FOCUS_HEIGHT_ANIM_SECS,
            false,
            true,
            REST_FIELD_HEIGHT,
            FOCUSED_MIN_FIELD_HEIGHT,
        );
        assert!((h_rest - REST_FIELD_HEIGHT).abs() < 0.01);
        assert!(!animating_done);
    }

    #[test]
    fn predict_height_delta_matches_next_frame_without_mutating() {
        let mut anim = FocusHeightAnim::new();
        // Initialize at rest first, then transition to focused at t=0.0.
        let _ = anim.step(0.0, false, true, REST_FIELD_HEIGHT, FOCUSED_MIN_FIELD_HEIGHT);
        let _ = anim.step(0.0, true, true, REST_FIELD_HEIGHT, FOCUSED_MIN_FIELD_HEIGHT);
        anim.record_rendered(REST_FIELD_HEIGHT, REST_FIELD_HEIGHT);

        let delta = anim.predict_height_delta(
            0.06,
            true,
            true,
            REST_FIELD_HEIGHT,
            FOCUSED_MIN_FIELD_HEIGHT,
            8.0 * FIELD_LINE_HEIGHT,
        );
        assert!(delta > 20.0);
        let (actual_mid, _) = anim.step(0.06, true, true, REST_FIELD_HEIGHT, FOCUSED_MIN_FIELD_HEIGHT);
        assert!(((actual_mid - REST_FIELD_HEIGHT) - delta).abs() < 0.01);
    }
}
