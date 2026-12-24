use egui::Ui;
use horizon_conversation::BlockId;

use super::{AnchorRestoreMode, BlockSlot, ScrollAnchor, StalledScrollClamp, VirtualListState};

/// Post-viewport scroll state reported to [`VirtualListState::finish_scroll_frame`].
#[derive(Clone, Copy, Debug)]
pub struct ScrollFrameFinish {
    pub actual_scroll_y: f32,
    pub painted_y: f32,
    pub actual_content_height: f32,
    pub viewport_height: f32,
    pub strip_height_on_scroll_down: Option<f32>,
    pub content_pad_y: f32,
    pub tail_threshold: f32,
    pub scrollbar_interacted: bool,
    pub any_height_changed: bool,
}

impl VirtualListState {
    /// Record whether the person uses the scroll bar in this frame.
    pub fn set_scroll_bar_used(&mut self, used: bool) {
        self.scroll_bar_used = used;
    }

    /// Return the half-open index range of loaded slots with positive height
    /// intersecting `[scroll_offset_y, scroll_offset_y + viewport_height)` (or
    /// `[scroll_offset_y, +inf)` when `viewport_height <= 0.0`, before a
    /// viewport height has been recorded).
    ///
    /// This is the single place that decides whether at least one loaded block
    /// is visible on screen: an anchor exists if and only if this range is
    /// non-empty.
    #[must_use]
    pub(super) fn visible_loaded_slot_range(
        &self,
        scroll_offset_y: f32,
        viewport_height: f32,
        scroll_pad_top: f32,
    ) -> std::ops::Range<usize> {
        if self.slots.is_empty()
            || self.loaded_height <= 0.0
            || !scroll_offset_y.is_finite()
            || !scroll_pad_top.is_finite()
        {
            return 0..0;
        }
        let loaded_origin = self.loaded_origin_y(scroll_pad_top);
        let view_top = f64::from(scroll_offset_y);
        let has_viewport = viewport_height.is_finite() && viewport_height > 0.0;
        let view_bottom = if has_viewport {
            view_top + f64::from(viewport_height)
        } else {
            f64::INFINITY
        };
        if view_bottom <= loaded_origin || view_top >= loaded_origin + f64::from(self.loaded_height) {
            return 0..0;
        }
        let start_candidate = self
            .slots
            .partition_point(|slot| loaded_origin + f64::from(slot.y_start) + f64::from(slot.height) <= view_top);
        let end_candidate = if has_viewport {
            self.slots
                .partition_point(|slot| loaded_origin + f64::from(slot.y_start) < view_bottom)
        } else {
            self.slots.len()
        };
        if start_candidate >= end_candidate {
            return 0..0;
        }
        let slice = &self.slots[start_candidate..end_candidate];
        let Some(first_rel) = slice.iter().position(|slot| slot.height > 0.0) else {
            return 0..0;
        };
        let Some(last_rel) = slice[first_rel..].iter().rposition(|slot| slot.height > 0.0) else {
            return 0..0;
        };
        (start_candidate + first_rel)..(start_candidate + first_rel + last_rel + 1)
    }

    /// Capture the current top-visible [`ScrollAnchor`] at `self.scroll_offset_y`.
    #[must_use]
    pub fn capture_anchor(&self, scroll_pad_top: f32) -> Option<ScrollAnchor> {
        self.capture_anchor_at(self.scroll_offset_y, scroll_pad_top)
    }

    /// Capture the top-visible [`ScrollAnchor`] at an explicit `scroll_offset_y`
    /// using the most recently recorded viewport height.
    #[must_use]
    pub fn capture_anchor_at(&self, scroll_offset_y: f32, scroll_pad_top: f32) -> Option<ScrollAnchor> {
        self.capture_anchor_at_viewport(
            scroll_offset_y,
            self.last_viewport_height.unwrap_or(0.0),
            scroll_pad_top,
        )
    }

    /// Capture the top-visible [`ScrollAnchor`] at an explicit `scroll_offset_y`
    /// and `viewport_height`.
    ///
    /// Returns `Some` whenever at least one loaded block intersects the viewport
    /// (`visible_loaded_slot_range` is non-empty), and `None` only when no loaded
    /// block is on screen.
    #[must_use]
    pub fn capture_anchor_at_viewport(
        &self,
        scroll_offset_y: f32,
        viewport_height: f32,
        scroll_pad_top: f32,
    ) -> Option<ScrollAnchor> {
        let visible = self.visible_loaded_slot_range(scroll_offset_y, viewport_height, scroll_pad_top);
        let slot = self.slots[visible].first()?;
        Some(self.anchor_for_slot(slot, scroll_offset_y, scroll_pad_top))
    }

    /// The first visible block can still have an estimated height after a large
    /// upward step. Keep the next measured block at its screen position so the
    /// new lines appear above it. This anchor lasts only for the measurement.
    pub(in crate::conversation_view) fn premeasure_anchor(
        &self,
        scroll_offset_y: f32,
        viewport_height: f32,
        scroll_pad_top: f32,
    ) -> Option<ScrollAnchor> {
        let visible = self.visible_loaded_slot_range(scroll_offset_y, viewport_height, scroll_pad_top);
        let slots = &self.slots[visible];
        let first = slots.first()?;
        // In the top padding or the unloaded history, keep the first loaded line in place.
        let slot = if f64::from(scroll_offset_y) <= self.loaded_origin_y(scroll_pad_top) {
            first
        } else {
            slots
                .iter()
                .find(|slot| slot.measured && slot.height > 0.0)
                .unwrap_or(first)
        };
        Some(self.anchor_for_slot(slot, scroll_offset_y, scroll_pad_top))
    }

    pub(super) fn anchor_for_slot(&self, slot: &BlockSlot, scroll_offset_y: f32, scroll_pad_top: f32) -> ScrollAnchor {
        let loaded_origin = self.loaded_origin_y(scroll_pad_top);
        #[allow(clippy::cast_possible_truncation)]
        let within_px = ((f64::from(scroll_offset_y) - loaded_origin) - f64::from(slot.y_start)) as f32;
        let within_fraction = if slot.height > 0.0 {
            (within_px / slot.height).clamp(0.0, 1.0)
        } else {
            0.0
        };
        ScrollAnchor {
            block_id: slot.id,
            within_px,
            within_fraction,
        }
    }

    /// Block that crosses the reading line, one `scroll_pad_top` below the top
    /// of the viewport. A block that [`BlockAlign::TopInset`](super::BlockAlign)
    /// put there is this block, although the gap of the block before it is
    /// still in view above the line.
    #[must_use]
    pub fn block_at_reading_line(&self, scroll_pad_top: f32) -> Option<BlockId> {
        // One point below the line, so a block whose top is on the line counts
        // and rounding of the offset cannot select the block before it.
        self.capture_anchor_at(self.scroll_offset_y + scroll_pad_top + 1.0, scroll_pad_top)
            .map(|anchor| anchor.block_id)
            .or_else(|| self.first_visible_block(scroll_pad_top))
    }

    /// Restore `anchor` to a vertical scroll offset using `mode`.
    ///
    /// If `anchor.block_id` was evicted from the loaded window, returns `0.0`.
    #[must_use]
    pub fn restore_anchor(&self, anchor: ScrollAnchor, scroll_pad_top: f32, mode: AnchorRestoreMode) -> f32 {
        let Some(slot) = self.find_slot(anchor.block_id) else {
            return 0.0;
        };
        let loaded_origin = self.loaded_origin_y(scroll_pad_top);
        let offset = match mode {
            AnchorRestoreMode::ExactPx | AnchorRestoreMode::OpeningGroup => {
                loaded_origin + f64::from(slot.y_start) + f64::from(anchor.within_px)
            }
            AnchorRestoreMode::Fraction => {
                if anchor.within_px < 0.0 {
                    if self.top_reserve_height() <= 0.0 && slot.y_start <= 0.0 && anchor.within_px < -1.0 {
                        0.0
                    } else {
                        loaded_origin + f64::from(slot.y_start) + f64::from(anchor.within_px)
                    }
                } else {
                    loaded_origin
                        + f64::from(slot.y_start)
                        + f64::from(anchor.within_fraction.clamp(0.0, 1.0)) * f64::from(slot.height)
                }
            }
        };
        #[allow(clippy::cast_possible_truncation)]
        {
            (offset as f32).max(0.0)
        }
    }

    /// Restore `anchor` and clamp the resulting offset to `[0, max_scroll]`.
    #[must_use]
    pub fn restore_anchor_clamped(
        &self,
        anchor: ScrollAnchor,
        scroll_pad_top: f32,
        mode: AnchorRestoreMode,
        viewport_height: f32,
        content_pad_y: f32,
    ) -> f32 {
        let max_scroll = (self.total_height() + content_pad_y - viewport_height).max(0.0);
        self.restore_anchor(anchor, scroll_pad_top, mode).clamp(0.0, max_scroll)
    }

    /// Return the first block whose bottom edge extends below the top of the
    /// scroll viewport, matching [`Self::capture_anchor`].
    #[must_use]
    pub fn first_visible_block(&self, scroll_pad_top: f32) -> Option<BlockId> {
        self.capture_anchor(scroll_pad_top).map(|anchor| anchor.block_id)
    }

    /// Return the raw offset currently stored in egui's `ScrollArea` state, if any.
    #[must_use]
    pub fn scroll_area_offset_y(ui: &Ui, id_salt: u64) -> Option<f32> {
        let scroll_id = ui.make_persistent_id(("horizon_conversation_scroll", id_salt));
        egui::scroll_area::State::load(ui.ctx(), scroll_id).map(|state| state.clamped_offset().y)
    }

    /// Predict the exact vertical scroll offset that `ScrollArea::begin` will
    /// use to paint this frame before any user wheel delta is applied at `end`.
    #[must_use]
    pub fn peek_paint_offset_y(
        &self,
        ui: &Ui,
        id_salt: u64,
        viewport_height: f32,
        content_pad_y: f32,
        scroll_pad_top: f32,
    ) -> f32 {
        let max_scroll = (self.total_height() + content_pad_y - viewport_height).max(0.0);
        if self.pending_scroll_to_bottom {
            return max_scroll;
        }
        if let Some(target) = self.resolve_active_pin(viewport_height, content_pad_y, scroll_pad_top) {
            return target;
        }
        if let Some(offset) = self.pending_scroll_offset {
            return offset.clamp(0.0, max_scroll);
        }
        if let Some(offset_y) = Self::scroll_area_offset_y(ui, id_salt) {
            return offset_y.clamp(0.0, max_scroll);
        }
        self.scroll_offset_y.clamp(0.0, max_scroll)
    }

    /// Schedule a scroll-to-bottom override for the current frame.
    pub fn set_pending_scroll_to_bottom(&mut self) {
        self.pending_scroll_to_bottom = true;
        self.pending_scroll_offset = None;
    }

    /// Schedule an explicit vertical scroll offset override for the current frame
    /// without altering `follow_tail` or `active_pin`.
    pub fn set_pending_scroll_offset(&mut self, offset: f32) {
        let clamped = offset.max(0.0);
        self.scroll_offset_y = clamped;
        self.pending_scroll_offset = Some(clamped);
    }

    /// Paint the next frame at the place of this frame when `hold` is set and no other
    /// movement is pending. egui can have stored a different offset.
    pub fn hold_offset(&mut self, hold: bool) {
        if !hold || self.has_pending_scroll() {
            return;
        }
        if self.follow_tail {
            self.pending_scroll_to_bottom = true;
        } else {
            self.pending_scroll_offset = Some(self.scroll_offset_y);
        }
    }

    /// Clear any pending scroll offset override once an active pin has already
    /// converged to egui's current `ScrollArea` offset.
    pub fn clear_pending_scroll_offset(&mut self, settled_offset: f32) {
        self.scroll_offset_y = settled_offset.max(0.0);
        self.pending_scroll_offset = None;
    }

    /// Force the view to scroll to the latest block on the next frame and resume tail-follow.
    pub fn jump_to_latest(&mut self) {
        self.apply_jump_to_latest(true);
    }

    pub(in crate::conversation_view) fn apply_jump_to_latest(&mut self, mark_explicit_jump: bool) {
        self.scroll_anim.cancel();
        if mark_explicit_jump && !self.follow_tail {
            self.clear_tail_slack();
        }
        self.release_reading_row();
        self.follow_tail = true;
        self.pending_scroll_to_bottom = true;
        self.pending_explicit_jump = mark_explicit_jump;
        self.pending_scroll_offset = None;
        self.active_pin = None;
        self.user_scrolled_up_this_frame = false;
    }

    /// Consume the pending explicit jump-to-latest flag for the current frame.
    pub fn take_pending_explicit_jump(&mut self) -> bool {
        std::mem::take(&mut self.pending_explicit_jump)
    }

    /// Release follow-the-tail immediately when the person scrolls upward
    /// (wheel notch or smooth touchpad delta), even on a frame where live
    /// streaming output also arrives.
    pub fn on_user_scroll_up(&mut self) {
        self.active_pin = None;
        self.cancel_scroll_animation();
        self.follow_tail = false;
        self.pending_scroll_to_bottom = false;
        self.user_scrolled_up_this_frame = true;
    }

    /// Revert a speculative [`Self::on_user_scroll_up`] call when a nested
    /// scroll area consumed the vertical scroll delta before the outer
    /// transcript `ScrollArea` ran.
    pub fn cancel_user_scroll_up(&mut self, restore_follow_tail: bool) {
        self.user_scrolled_up_this_frame = false;
        if restore_follow_tail {
            self.follow_tail = true;
            self.active_pin = None;
        }
    }

    /// Explicitly set the vertical scroll offset (used by tests or programmatic jumps).
    #[allow(dead_code)]
    pub fn set_scroll_offset_y(&mut self, offset: f32) {
        let clamped = offset.max(0.0);
        self.cancel_scroll_animation();
        self.release_reading_row();
        self.placed_by_wheel = false;
        self.follow_tail = false;
        self.scroll_offset_y = clamped;
        self.pending_scroll_offset = Some(clamped);
        self.pending_scroll_to_bottom = false;
        self.active_pin = None;
    }

    /// Keep tail-follow anchored (or restore the anchor when scrolled up) when
    /// the scroll viewport changes height (for example when the composer grows
    /// per CONV-51, a question card opens below the list, or the panel resizes).
    pub fn sync_viewport_height(&mut self, viewport_height: f32, scroll_pad_top: f32) {
        if let Some(prev_viewport_height) = self.last_viewport_height
            && (viewport_height - prev_viewport_height).abs() > 0.5
        {
            if self.scroll_anim.is_pending_or_active() {
                // The animation tracks the live target and anchored start across
                // viewport height changes (composer growth or panel resize).
            } else if self.follow_tail {
                self.pending_scroll_to_bottom = true;
            } else if self.active_pin.is_none() && self.pending_scroll_offset.is_none() {
                let target = self
                    .capture_anchor(scroll_pad_top)
                    .map_or(self.scroll_offset_y, |anchor| {
                        self.restore_anchor(anchor, scroll_pad_top, AnchorRestoreMode::ExactPx)
                    });
                self.scroll_offset_y = target;
                self.pending_scroll_offset = Some(target);
            }
        }
        self.last_viewport_height = Some(viewport_height);
    }

    /// Return the scroll offset override to pass into `ScrollArea::vertical_scroll_offset` this frame.
    pub fn take_scroll_override(
        &mut self,
        viewport_height: f32,
        content_pad_y: f32,
        scroll_pad_top: f32,
    ) -> Option<f32> {
        let content_height = self.total_height() + content_pad_y;
        self.applied_scroll_to_bottom_this_frame = false;
        self.applied_scroll_target_this_frame = None;
        if self.pending_scroll_to_bottom {
            self.pending_scroll_to_bottom = false;
            self.applied_scroll_to_bottom_this_frame = true;
            self.pending_scroll_offset = None;
            self.active_pin = None;
            self.stalled_scroll_clamp = None;
            let max_scroll = (content_height - viewport_height).max(0.0);
            self.scroll_offset_y = max_scroll;
            self.applied_scroll_target_this_frame = Some(max_scroll);
            return Some(max_scroll);
        }
        if let Some(target) = self.resolve_active_pin(viewport_height, content_pad_y, scroll_pad_top) {
            self.pending_scroll_offset = None;
            self.stalled_scroll_clamp = None;
            self.scroll_offset_y = target;
            self.applied_scroll_target_this_frame = Some(target);
            return Some(target);
        }
        if let Some(offset) = self.pending_scroll_offset.take() {
            let max_scroll = (content_height - viewport_height).max(0.0);
            let clamped = offset.clamp(0.0, max_scroll);
            self.stalled_scroll_clamp = None;
            self.scroll_offset_y = clamped;
            self.applied_scroll_target_this_frame = Some(clamped);
            return Some(clamped);
        }
        None
    }

    fn matches_stalled_clamp(&self, frame: &ScrollFrameFinish) -> bool {
        if frame.any_height_changed {
            return false;
        }
        let Some(clamp) = self.stalled_scroll_clamp else {
            return false;
        };
        (frame.actual_scroll_y - clamp.actual_scroll_y).abs() <= 0.5
            && (frame.actual_content_height - clamp.actual_content_height).abs() <= 0.5
            && (self.total_height() - clamp.total_height).abs() <= 0.5
            && (frame.viewport_height - clamp.viewport_height).abs() <= 0.5
    }

    fn settle_unreachable_scroll(&mut self, frame: &ScrollFrameFinish, total_height: f32) {
        self.pending_scroll_to_bottom = false;
        self.pending_scroll_offset = None;
        self.active_pin = None;
        self.user_moved_scroll_this_frame = false;
        self.stalled_scroll_clamp = Some(StalledScrollClamp {
            actual_scroll_y: frame.actual_scroll_y,
            actual_content_height: frame.actual_content_height,
            total_height,
            viewport_height: frame.viewport_height,
        });
        self.scroll_offset_y = frame.actual_scroll_y;
    }

    fn finish_applied_scroll_to_bottom(
        &mut self,
        frame: &ScrollFrameFinish,
        total_height: f32,
        effective_max_scroll: f32,
        target_max: f32,
        user_scrolled_up: bool,
        target_unreachable: bool,
    ) {
        self.applied_scroll_to_bottom_this_frame = false;
        let actual_scroll_y = frame.actual_scroll_y;
        let interrupted = user_scrolled_up
            || (frame.scrollbar_interacted && actual_scroll_y + frame.tail_threshold < effective_max_scroll);
        self.user_moved_scroll_this_frame = interrupted;
        if interrupted {
            self.follow_tail = false;
            self.pending_scroll_to_bottom = false;
            self.stalled_scroll_clamp = None;
        } else {
            self.follow_tail = true;
            if target_unreachable {
                self.settle_unreachable_scroll(frame, total_height);
                return;
            }
            if target_max > 1.0 && actual_scroll_y + 1.0 < target_max {
                self.pending_scroll_to_bottom = true;
            }
        }
        self.active_pin = None;
        self.scroll_offset_y = actual_scroll_y;
    }

    /// Update follow-the-tail state after a frame's scroll pass, cancelling an
    /// active scroll animation immediately if the person scrolled, dragged the
    /// scrollbar thumb, or clicked the scrollbar track during the pass.
    pub fn finish_scroll_frame(&mut self, finish: ScrollFrameFinish) {
        let ScrollFrameFinish {
            actual_scroll_y,
            painted_y,
            actual_content_height,
            viewport_height,
            strip_height_on_scroll_down,
            content_pad_y,
            tail_threshold,
            scrollbar_interacted,
            any_height_changed,
        } = finish;
        let prev_actual_scroll_y = self.last_actual_scroll_y;
        self.last_actual_scroll_y = Some(actual_scroll_y);
        let applied_target = self.applied_scroll_target_this_frame.take();
        let total_height = self.total_height();
        let max_scroll = (total_height + content_pad_y - viewport_height).max(0.0);
        let actual_max_scroll = (actual_content_height - viewport_height).max(0.0);
        let effective_max_scroll = max_scroll.min(actual_max_scroll);
        let live_limit = strip_height_on_scroll_down.map(|height| (effective_max_scroll - height).max(0.0));
        let user_scrolled_up = std::mem::take(&mut self.user_scrolled_up_this_frame);
        let clamped_by_shrink =
            any_height_changed && actual_scroll_y + 1.0 >= actual_max_scroll && painted_y > actual_max_scroll;
        let user_moved_during_pass = (actual_scroll_y - painted_y).abs() > 0.5 && !clamped_by_shrink;
        let offset_unchanged = prev_actual_scroll_y.is_some_and(|prev| (actual_scroll_y - prev).abs() <= 0.5);
        let target_unreachable = !any_height_changed
            && !user_scrolled_up
            && !scrollbar_interacted
            && offset_unchanged
            && applied_target.is_some_and(|target| (actual_scroll_y - target).abs() > 0.5);

        let mut prev_scroll = self.scroll_offset_y;
        if self.scroll_anim.places_view() {
            if user_scrolled_up || scrollbar_interacted || user_moved_during_pass {
                self.cancel_scroll_animation();
                prev_scroll = painted_y;
            } else {
                self.follow_tail = false;
                self.scroll_offset_y = actual_scroll_y;
                self.user_moved_scroll_this_frame = false;
                return;
            }
        }

        let clamped_at_bottom = actual_scroll_y + 1.0 >= effective_max_scroll;
        let moved_up = actual_scroll_y + 0.5 < prev_scroll && !clamped_at_bottom;
        let moved_down = actual_scroll_y > prev_scroll + 0.5;
        self.user_moved_scroll_this_frame = user_scrolled_up || scrollbar_interacted || moved_up || moved_down;
        if self.user_moved_scroll_this_frame {
            self.placed_by_wheel = !self.scroll_bar_used;
            self.release_reading_row();
        }

        if self.applied_scroll_to_bottom_this_frame {
            self.finish_applied_scroll_to_bottom(
                &finish,
                total_height,
                effective_max_scroll,
                max_scroll.max(actual_max_scroll),
                user_scrolled_up,
                target_unreachable,
            );
            return;
        }

        if target_unreachable {
            self.settle_unreachable_scroll(&finish, total_height);
            return;
        }

        if !self.matches_stalled_clamp(&finish) {
            self.stalled_scroll_clamp = None;
        }

        if user_scrolled_up || moved_up || moved_down {
            self.active_pin = None;
        }

        if max_scroll <= 1.0 {
            // When the reserve itself fits, an upward gesture still needs a frame to
            // request older messages. Do not cancel that request while it is in flight.
            let requesting = user_scrolled_up && self.synced_history.has_more_above;
            let waiting = !self.follow_tail && self.synced_history.loading_older;
            self.follow_tail = !requesting && !waiting;
            self.active_pin = None;
        } else if user_scrolled_up || moved_up {
            self.follow_tail = false;
            self.pending_scroll_to_bottom = false;
        } else if let Some(target) = live_limit.filter(|&y| actual_scroll_y + 1.0 >= y) {
            // The scroll area applies input after paint. Stop at the bottom of the
            // full viewport before the next paint, even if the next step is up.
            self.follow_tail = true;
            self.active_pin = None;
            self.set_pending_scroll_offset(target);
            return;
        } else if actual_scroll_y + tail_threshold >= effective_max_scroll && (self.follow_tail || moved_down) {
            self.follow_tail = true;
            self.active_pin = None;
        } else if actual_scroll_y + tail_threshold < effective_max_scroll
            && !self.pending_scroll_to_bottom
            && self.stalled_scroll_clamp.is_none()
        {
            self.follow_tail = false;
        }

        if self.follow_tail
            && self.stalled_scroll_clamp.is_none()
            && actual_max_scroll > 1.0
            && actual_scroll_y + 1.0 < actual_max_scroll
        {
            self.pending_scroll_to_bottom = true;
        }

        self.scroll_offset_y = actual_scroll_y;
    }
}
