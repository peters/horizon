//! Short, ease-out scroll animation for Jump to live, `End`/`Ctrl+End`, and
//! `Home`/`Ctrl+Home` in [`super::ConversationView`].
//!
//! # Invariant
//!
//! An active animation finishes within 220 ms (nominal 190 ms cubic ease-out)
//! at the live bottom or target, never overshoots its target, and cancels
//! within one frame on any scrolling input (wheel, touchpad, scrollbar thumb
//! drag, scrollbar track click, or navigation key). Under reduced motion
//! (`ui.style().animation_time <= 0.0`), every jump is instant.
//!
//! This module is pure and deterministic (stepped clock `now_secs: f64`, no
//! wall-clock sleeps, no direct scroll offset writes). [`super::virtual_list::VirtualListState`]
//! applies every sampled position strictly through the S3 [`ScrollAnchor`] pin
//! and lands via `jump_to_latest` or `scroll_to_block`.
//!
//! # Stated limits
//!
//! Jumps farther than [`SCROLL_ANIM_MAX_TRAVEL_VIEWPORTS`] (1.5 viewports)
//! from the target snap to 1.5 viewports before the target on frame 0 and
//! animate only the final approach so long jumps read as arriving rather than
//! a long ride.

use horizon_conversation::BlockId;

use super::virtual_list::{AnchorRestoreMode, BlockAlign, ScrollAnchor};

/// Fixed duration for animated jumps (190 ms, settling within 220 ms at 60 Hz).
pub const SCROLL_ANIM_DURATION_SECS: f64 = 0.190;

/// Maximum animated travel distance in multiples of the scroll viewport height.
/// Longer jumps start this far from the target and ease in over the final stretch.
pub const SCROLL_ANIM_MAX_TRAVEL_VIEWPORTS: f32 = 1.5;

/// Distances at or below this threshold (in logical points) land immediately
/// instead of scheduling a multi-frame animation.
pub const SCROLL_ANIM_SNAP_THRESHOLD_PX: f32 = 1.0;

/// Remaining distance (in logical points) at or below which an active
/// animation snaps cleanly onto its target on the current frame.
pub const SCROLL_ANIM_FINISH_EPSILON_PX: f32 = 0.5;

/// Target of a [`ScrollAnimation`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollAnimTarget {
    /// Live bottom of the conversation (`max_scroll`), re-evaluated each frame
    /// so streaming growth lands directly on the new bottom with tail-follow on.
    Bottom,
    /// First message of the whole history. The animation lands on the first loaded
    /// block (`scroll_to_loaded_top`). When older history is not loaded, the view then
    /// waits for it ([`ScrollAnimation::wait_for_history`]).
    HistoryTop,
    /// Specific loaded block aligned inside the viewport (hook for animated
    /// `scroll_to_block` callers).
    #[allow(dead_code)]
    Block { block_id: BlockId, align: BlockAlign },
}

/// Sampled animation target for one frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollAnimStep {
    /// Target vertical scroll offset (in logical points) to pin through the S3 anchor.
    pub offset_y: f32,
    /// `true` on the final frame when the animation has landed on `target`.
    pub finished: bool,
    /// Logical target being approached.
    pub target: ScrollAnimTarget,
}

#[derive(Clone, Copy, Debug)]
struct ActiveScrollAnim {
    start_y: f32,
    start_anchor: Option<ScrollAnchor>,
    start_anchor_mode: AnchorRestoreMode,
    target: ScrollAnimTarget,
    start_time_secs: f64,
    duration_secs: f64,
}

#[derive(Clone, Copy, Debug, Default)]
enum ScrollAnimState {
    #[default]
    Idle,
    /// Armed by a click or key action before the next viewport pass stamps
    /// `start_time_secs`, checks `reduced_motion`, and captures `start_anchor`.
    Pending {
        target: ScrollAnimTarget,
    },
    Running(ActiveScrollAnim),
    /// The jump to [`ScrollAnimTarget::HistoryTop`] landed, but older history is not
    /// loaded yet. The view rests above the loaded text until the last page arrives.
    WaitingForHistory,
}

/// Pure, deterministic scroll animation state machine.
#[derive(Clone, Copy, Debug, Default)]
pub struct ScrollAnimation {
    state: ScrollAnimState,
}

impl ScrollAnimation {
    /// Whether a jump is not at its destination yet: armed, running, or waiting for
    /// older history.
    #[must_use]
    pub const fn is_pending_or_active(&self) -> bool {
        !matches!(self.state, ScrollAnimState::Idle)
    }

    /// Whether an animation is waiting for the first frame pass to start.
    #[must_use]
    pub const fn is_pending(&self) -> bool {
        matches!(self.state, ScrollAnimState::Pending { .. })
    }

    /// Whether an animation has started and is actively stepping across frames.
    #[must_use]
    pub const fn is_running(&self) -> bool {
        matches!(self.state, ScrollAnimState::Running(_))
    }

    /// Whether the view waits for the older pages of a jump to the top of the history.
    #[must_use]
    pub const fn is_waiting_for_history(&self) -> bool {
        matches!(self.state, ScrollAnimState::WaitingForHistory)
    }

    /// Whether the jump decides the offset of each frame: it runs or waits for history.
    #[must_use]
    pub const fn places_view(&self) -> bool {
        self.is_running() || self.is_waiting_for_history()
    }

    /// Wait for older history at the end of a jump to the top of the history. Each
    /// [`Self::cancel`] and each [`Self::request`] ends the wait.
    pub fn wait_for_history(&mut self) {
        self.state = ScrollAnimState::WaitingForHistory;
    }

    /// Active or pending target, if any.
    #[must_use]
    pub const fn target(&self) -> Option<ScrollAnimTarget> {
        match self.state {
            ScrollAnimState::Idle => None,
            ScrollAnimState::WaitingForHistory => Some(ScrollAnimTarget::HistoryTop),
            ScrollAnimState::Pending { target } | ScrollAnimState::Running(ActiveScrollAnim { target, .. }) => {
                Some(target)
            }
        }
    }

    /// Whether an armed or running animation targets the live bottom.
    #[must_use]
    pub const fn is_targeting_bottom(&self) -> bool {
        matches!(self.target(), Some(ScrollAnimTarget::Bottom))
    }

    /// Return the anchored starting point and restore mode of a running
    /// animation so document revisions, prepends, evictions, and layout changes
    /// keep the interpolation start point coherent with the virtual list.
    #[must_use]
    pub const fn start_anchor(&self) -> Option<(ScrollAnchor, AnchorRestoreMode)> {
        match self.state {
            ScrollAnimState::Running(ActiveScrollAnim {
                start_anchor: Some(anchor),
                start_anchor_mode,
                ..
            }) => Some((anchor, start_anchor_mode)),
            _ => None,
        }
    }

    /// Record the [`ScrollAnchor`] captured at the animation's snapped start offset.
    pub fn set_start_anchor(&mut self, anchor: Option<ScrollAnchor>) {
        if let ScrollAnimState::Running(active) = &mut self.state {
            active.start_anchor = anchor;
            active.start_anchor_mode = AnchorRestoreMode::ExactPx;
        }
    }

    /// Switch a running animation's start anchor to proportional (`Fraction`)
    /// restoration after a layout-context change (width, zoom, or font change).
    pub fn on_layout_context_changed(&mut self) {
        if let ScrollAnimState::Running(active) = &mut self.state {
            active.start_anchor_mode = AnchorRestoreMode::Fraction;
        }
    }

    /// Arm an animation toward `target` to begin on the next frame pass.
    ///
    /// If an animation toward the exact same `target` is already running, keeps
    /// its existing clock so repeated presses do not stretch completion past 220 ms.
    pub fn request(&mut self, target: ScrollAnimTarget) {
        if matches!(
            self.state,
            ScrollAnimState::Running(ActiveScrollAnim { target: current, .. }) if current == target
        ) {
            return;
        }
        self.state = ScrollAnimState::Pending { target };
    }

    /// Cancel any pending or running animation immediately.
    pub fn cancel(&mut self) {
        self.state = ScrollAnimState::Idle;
    }

    /// Transition into a running animation from `from_y` toward `target_y`.
    ///
    /// Returns the immediate offset for frame 0. Under `reduced_motion`,
    /// non-finite inputs, or distances `<= SCROLL_ANIM_SNAP_THRESHOLD_PX`,
    /// clears state to idle and returns `target_y` so the caller lands at once.
    #[allow(clippy::too_many_arguments)]
    pub fn begin(
        &mut self,
        from_y: f32,
        target: ScrollAnimTarget,
        target_y: f32,
        max_scroll: f32,
        viewport_height: f32,
        now_secs: f64,
        reduced_motion: bool,
    ) -> f32 {
        let clamped_max = sanitize_extent(max_scroll);
        let clamped_target = sanitize_offset(target_y, clamped_max);
        let clamped_from = sanitize_offset(from_y, clamped_max);
        let delta = clamped_target - clamped_from;

        if reduced_motion
            || !now_secs.is_finite()
            || !max_scroll.is_finite()
            || !target_y.is_finite()
            || !from_y.is_finite()
            || delta.abs() <= SCROLL_ANIM_SNAP_THRESHOLD_PX
        {
            self.state = ScrollAnimState::Idle;
            return clamped_target;
        }

        let safe_viewport = if viewport_height.is_finite() && viewport_height > 0.0 {
            viewport_height
        } else {
            1.0
        };
        let max_travel = safe_viewport * SCROLL_ANIM_MAX_TRAVEL_VIEWPORTS;
        let snapped_start = if delta.abs() > max_travel {
            (clamped_target - delta.signum() * max_travel).clamp(0.0, clamped_max)
        } else {
            clamped_from
        };

        self.state = ScrollAnimState::Running(ActiveScrollAnim {
            start_y: snapped_start,
            start_anchor: None,
            start_anchor_mode: AnchorRestoreMode::ExactPx,
            target,
            start_time_secs: now_secs,
            duration_secs: SCROLL_ANIM_DURATION_SECS,
        });
        snapped_start
    }

    /// Sample the running animation at `now_secs` with an optional anchor-resolved
    /// `live_start_y` and the live `target_y` / `max_scroll`.
    ///
    /// Returns `None` if no animation is running. When the step lands
    /// (`finished == true`), transitions the state back to idle.
    pub fn sample(
        &mut self,
        now_secs: f64,
        live_start_y: Option<f32>,
        target_y: f32,
        max_scroll: f32,
    ) -> Option<ScrollAnimStep> {
        let ScrollAnimState::Running(active) = self.state else {
            return None;
        };
        let clamped_max = sanitize_extent(max_scroll);
        let clamped_target = sanitize_offset(target_y, clamped_max);
        let start_y = sanitize_offset(live_start_y.unwrap_or(active.start_y), clamped_max);

        if !now_secs.is_finite() || !max_scroll.is_finite() || !target_y.is_finite() {
            self.state = ScrollAnimState::Idle;
            return Some(ScrollAnimStep {
                offset_y: clamped_target,
                finished: true,
                target: active.target,
            });
        }

        let elapsed = (now_secs - active.start_time_secs).max(0.0);
        #[allow(clippy::cast_possible_truncation)]
        let t = (elapsed / active.duration_secs).clamp(0.0, 1.0) as f32;
        let eased = ease_out_cubic(t);

        let raw_y = f64::from(start_y) + (f64::from(clamped_target) - f64::from(start_y)) * f64::from(eased);
        let (lo, hi) = if start_y <= clamped_target {
            (start_y, clamped_target)
        } else {
            (clamped_target, start_y)
        };
        #[allow(clippy::cast_possible_truncation)]
        let offset_y = (raw_y as f32).clamp(lo, hi).clamp(0.0, clamped_max);

        let finished = t >= 1.0 || (clamped_target - offset_y).abs() <= SCROLL_ANIM_FINISH_EPSILON_PX;
        if finished {
            self.state = ScrollAnimState::Idle;
            Some(ScrollAnimStep {
                offset_y: clamped_target,
                finished: true,
                target: active.target,
            })
        } else {
            Some(ScrollAnimStep {
                offset_y,
                finished: false,
                target: active.target,
            })
        }
    }
}

/// Monotonic cubic ease-out curve (`0.0 -> 0.0`, `1.0 -> 1.0`, zero overshoot).
#[must_use]
pub fn ease_out_cubic(t: f32) -> f32 {
    if !t.is_finite() {
        return 1.0;
    }
    let clamped = t.clamp(0.0, 1.0);
    let inv = 1.0 - clamped;
    1.0 - inv * inv * inv
}

fn sanitize_extent(value: f32) -> f32 {
    if value.is_finite() { value.max(0.0) } else { 0.0 }
}

fn sanitize_offset(value: f32, clamped_max: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, clamped_max)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ease_out_cubic_is_monotonic_with_zero_overshoot() {
        let mut prev = -1.0_f32;
        for step in 0..=100 {
            #[allow(clippy::cast_precision_loss)]
            let t = step as f32 / 100.0;
            let v = ease_out_cubic(t);
            assert!(v >= prev, "curve must be monotonic at t={t}: prev={prev}, v={v}");
            assert!((0.0..=1.0).contains(&v), "curve must stay in [0, 1] at t={t}: v={v}");
            prev = v;
        }
        assert!((ease_out_cubic(0.0) - 0.0).abs() < f32::EPSILON);
        assert!((ease_out_cubic(1.0) - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn long_distance_jump_caps_at_one_and_half_viewports_and_finishes_within_220ms() {
        let mut anim = ScrollAnimation::default();
        let viewport_h = 600.0_f32;
        let max_scroll = 50_000.0_f32;
        let start = anim.begin(
            0.0,
            ScrollAnimTarget::Bottom,
            max_scroll,
            max_scroll,
            viewport_h,
            10.0,
            false,
        );

        let expected_start = max_scroll - viewport_h * SCROLL_ANIM_MAX_TRAVEL_VIEWPORTS;
        assert!(
            (start - expected_start).abs() < 0.01,
            "expected snap to {expected_start}, got {start}"
        );
        assert!(anim.is_running());
        assert!(anim.is_targeting_bottom());

        // Step clock at 60 fps (16.667 ms): monotonic, zero overshoot, <= 220 ms.
        let mut prev = start;
        let mut finished_elapsed_ms = None;
        for frame in 1..=20 {
            let now = 10.0 + f64::from(frame) * (1.0 / 60.0);
            if let Some(step) = anim.sample(now, None, max_scroll, max_scroll) {
                assert!(step.offset_y >= prev, "must advance monotonically at frame {frame}");
                assert!(step.offset_y <= max_scroll, "must never overshoot target");
                prev = step.offset_y;
                if step.finished {
                    finished_elapsed_ms = Some((now - 10.0) * 1_000.0);
                    assert!((step.offset_y - max_scroll).abs() < 0.01);
                    break;
                }
            }
        }
        let elapsed_ms = finished_elapsed_ms.expect("animation must finish");
        assert!(
            elapsed_ms <= 220.0,
            "must complete within 220 ms, got {elapsed_ms:.1} ms"
        );
        assert!(!anim.is_pending_or_active());
    }

    #[test]
    fn short_viewport_still_strictly_respects_one_and_half_viewport_cap() {
        let mut anim = ScrollAnimation::default();
        let viewport_h = 60.0_f32;
        let max_scroll = 5_000.0_f32;
        let start = anim.begin(
            0.0,
            ScrollAnimTarget::Bottom,
            max_scroll,
            max_scroll,
            viewport_h,
            1.0,
            false,
        );
        let travel = max_scroll - start;
        assert!(
            (travel - viewport_h * SCROLL_ANIM_MAX_TRAVEL_VIEWPORTS).abs() < 0.01,
            "travel {travel} must strictly equal 1.5 * {viewport_h}"
        );
    }

    #[test]
    fn moving_live_bottom_target_while_streaming_lands_on_new_bottom() {
        let mut anim = ScrollAnimation::default();
        let viewport_h = 500.0_f32;
        let mut max_scroll = 4_000.0_f32;
        let start = anim.begin(
            3_400.0,
            ScrollAnimTarget::Bottom,
            max_scroll,
            max_scroll,
            viewport_h,
            1.0,
            false,
        );
        assert!((start - 3_400.0).abs() < 0.01, "short jump must not snap");

        let mut last_y = start;
        let mut finished_ms = None;
        for frame in 1..=15 {
            max_scroll += 25.0;
            let now = 1.0 + f64::from(frame) * (1.0 / 60.0);
            if let Some(step) = anim.sample(now, None, max_scroll, max_scroll) {
                assert!(step.offset_y >= last_y, "must stay monotonic while streaming");
                assert!(step.offset_y <= max_scroll, "must not overshoot live tail");
                last_y = step.offset_y;
                if step.finished {
                    finished_ms = Some((now - 1.0) * 1_000.0);
                    assert!(
                        (step.offset_y - max_scroll).abs() < 0.01,
                        "must land directly on moving live tail {max_scroll}, got {}",
                        step.offset_y
                    );
                    break;
                }
            }
        }
        assert!(finished_ms.expect("must finish") <= 220.0);
        assert!(!anim.is_pending_or_active());
    }

    #[test]
    fn cancel_stops_immediately_and_reduced_motion_jumps_in_zero_ms() {
        let mut anim = ScrollAnimation::default();
        let start = anim.begin(0.0, ScrollAnimTarget::Bottom, 5_000.0, 5_000.0, 500.0, 2.0, false);
        assert!(anim.is_running());
        assert!(start < 5_000.0);

        anim.cancel();
        assert!(!anim.is_pending_or_active());
        assert!(anim.sample(2.05, None, 5_000.0, 5_000.0).is_none());

        let jumped = anim.begin(0.0, ScrollAnimTarget::Bottom, 5_000.0, 5_000.0, 500.0, 3.0, true);
        assert!((jumped - 5_000.0).abs() < 0.01);
        assert!(!anim.is_pending_or_active());
    }

    #[test]
    fn loaded_top_and_block_targets_snap_and_ease_monotonically_without_overshoot() {
        let mut anim = ScrollAnimation::default();
        let viewport_h = 500.0_f32;
        let max_scroll = 20_000.0_f32;

        let home_start = anim.begin(
            max_scroll,
            ScrollAnimTarget::HistoryTop,
            0.0,
            max_scroll,
            viewport_h,
            0.0,
            false,
        );
        assert!((home_start - 750.0).abs() < 0.01);
        let mut prev = home_start;
        for frame in 1..=15 {
            let now = f64::from(frame) * (1.0 / 60.0);
            if let Some(step) = anim.sample(now, None, 0.0, max_scroll) {
                assert!(step.offset_y <= prev, "Home animation must decrease monotonically");
                assert!(step.offset_y >= 0.0, "Home animation must never undershoot 0");
                prev = step.offset_y;
                if step.finished {
                    assert!(step.offset_y.abs() < 0.01);
                    assert_eq!(step.target, ScrollAnimTarget::HistoryTop);
                    break;
                }
            }
        }
        assert!(!anim.is_pending_or_active());

        let block_target = ScrollAnimTarget::Block {
            block_id: BlockId::new(42),
            align: BlockAlign::Center,
        };
        let block_start = anim.begin(max_scroll, block_target, 8_000.0, max_scroll, viewport_h, 5.0, false);
        assert!((block_start - 8_750.0).abs() < 0.01);
        let end_step = anim
            .sample(5.0 + SCROLL_ANIM_DURATION_SECS, None, 8_000.0, max_scroll)
            .expect("block end");
        assert!(end_step.finished);
        assert!((end_step.offset_y - 8_000.0).abs() < 0.01);
    }

    #[test]
    fn duplicate_request_for_same_running_target_preserves_elapsed_clock() {
        let mut anim = ScrollAnimation::default();
        let _ = anim.begin(0.0, ScrollAnimTarget::Bottom, 5_000.0, 5_000.0, 500.0, 1.0, false);
        assert!(anim.is_running());

        anim.request(ScrollAnimTarget::Bottom);
        assert!(anim.is_running(), "re-requesting same target must not reset to Pending");
        let end = anim
            .sample(1.0 + SCROLL_ANIM_DURATION_SECS, None, 5_000.0, 5_000.0)
            .expect("must still finish at original 190 ms deadline");
        assert!(end.finished);

        // Non-finite inputs must never panic and must resolve cleanly to idle.
        assert_eq!(ease_out_cubic(f32::NAN), 1.0);
        let y = anim.begin(
            f32::NAN,
            ScrollAnimTarget::Bottom,
            f32::INFINITY,
            100.0,
            500.0,
            1.0,
            false,
        );
        assert_eq!(y, 0.0);
        assert!(!anim.is_pending_or_active());
        let _ = anim.begin(0.0, ScrollAnimTarget::Bottom, 5_000.0, 5_000.0, 500.0, 1.0, false);
        let nan_step = anim
            .sample(1.05, Some(f32::NAN), f32::NAN, 5_000.0)
            .expect("non-finite sample must resolve without panicking");
        assert!(nan_step.finished);
        assert!(!anim.is_pending_or_active());
    }
}
