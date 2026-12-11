use egui::Ui;
use horizon_conversation::BlockId;

use super::super::scroll_anim::ScrollAnimTarget;
use super::{
    AnchorRestoreMode, BlockAlign, ScrollAnchor, ScrollPin, ScrollToBlock, StalledScrollClamp, VirtualListState,
};

/// Post-viewport scroll state reported to [`VirtualListState::finish_scroll_frame`].
#[derive(Clone, Copy, Debug)]
pub struct ScrollFrameFinish {
    pub actual_scroll_y: f32,
    pub painted_y: f32,
    pub actual_content_height: f32,
    pub viewport_height: f32,
    pub content_pad_y: f32,
    pub tail_threshold: f32,
    pub scrollbar_interacted: bool,
    pub any_height_changed: bool,
}

impl VirtualListState {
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
        if visible.is_empty() {
            return None;
        }
        let slot = self.slots.get(visible.start).copied()?;
        let loaded_origin = self.loaded_origin_y(scroll_pad_top);
        #[allow(clippy::cast_possible_truncation)]
        let within_px = ((f64::from(scroll_offset_y) - loaded_origin) - f64::from(slot.y_start)) as f32;
        let within_fraction = if slot.height > 0.0 {
            (within_px / slot.height).clamp(0.0, 1.0)
        } else {
            0.0
        };
        Some(ScrollAnchor {
            block_id: slot.id,
            within_px,
            within_fraction,
        })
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
            AnchorRestoreMode::ExactPx => loaded_origin + f64::from(slot.y_start) + f64::from(anchor.within_px),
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

    /// Pin the scroll position to `block_id` aligned at `align` inside the viewport.
    ///
    /// Built on the same internal scroll pin as anchor restoration so unmeasured
    /// blocks above and at `block_id` settle in the same frame. Returns
    /// [`ScrollToBlock::NotLoaded`] when `block_id` is absent from the loaded slots.
    pub fn scroll_to_block(&mut self, block_id: BlockId, align: BlockAlign) -> ScrollToBlock {
        if self.find_slot(block_id).is_none() {
            return ScrollToBlock::NotLoaded;
        }
        self.scroll_anim.cancel();
        self.ignoring_stale_wheel_coast = false;
        self.follow_tail = false;
        self.pending_scroll_to_bottom = false;
        self.pending_explicit_jump = false;
        self.pending_scroll_offset = None;
        self.user_scrolled_up_this_frame = false;
        self.active_pin = Some(ScrollPin::Block { block_id, align });
        ScrollToBlock::Scheduled
    }

    /// Pin the scroll position so that `offset_in_block` (points below the top
    /// of `block_id`) lands at the vertical center of the viewport.
    pub fn scroll_to_block_offset(&mut self, block_id: BlockId, offset_in_block: f32) -> ScrollToBlock {
        let Some(slot) = self.find_slot(block_id) else {
            return ScrollToBlock::NotLoaded;
        };
        let slot_h = slot.height.max(1.0);
        let viewport_height = self.last_viewport_height.unwrap_or(0.0);
        let within_px = offset_in_block - 0.5 * viewport_height;
        let within_fraction = (within_px / slot_h).clamp(0.0, 1.0);
        self.scroll_anim.cancel();
        self.ignoring_stale_wheel_coast = false;
        self.follow_tail = false;
        self.pending_scroll_to_bottom = false;
        self.pending_explicit_jump = false;
        self.pending_scroll_offset = None;
        self.user_scrolled_up_this_frame = false;
        self.active_pin = Some(ScrollPin::Anchor {
            anchor: ScrollAnchor {
                block_id,
                within_px,
                within_fraction,
            },
            mode: AnchorRestoreMode::ExactPx,
        });
        ScrollToBlock::Scheduled
    }

    fn first_loaded_block_id(&self) -> Option<BlockId> {
        self.slots
            .iter()
            .find(|slot| slot.height > 0.0)
            .or_else(|| self.slots.first())
            .map(|slot| slot.id)
    }

    /// Pin the scroll position to the first loaded block at the top of the
    /// viewport through [`Self::scroll_to_block`].
    pub fn scroll_to_loaded_top(&mut self) -> ScrollToBlock {
        let Some(first_id) = self.first_loaded_block_id() else {
            return ScrollToBlock::NotLoaded;
        };
        self.scroll_to_block(first_id, BlockAlign::Top)
    }

    /// Arm a short ease-out animation to the live bottom (falling back to an
    /// instant jump under reduced motion). Follow mode turns on when it lands.
    pub fn animate_to_latest(&mut self) {
        if self.scroll_anim.is_running() && self.scroll_anim.target() == Some(ScrollAnimTarget::Bottom) {
            return;
        }
        self.scroll_anim.request(ScrollAnimTarget::Bottom);
        self.pending_scroll_to_bottom = false;
        self.pending_explicit_jump = true;
        self.pending_scroll_offset = None;
        self.active_pin = None;
        self.user_scrolled_up_this_frame = false;
    }

    /// Arm a short ease-out animation to the first loaded block at the top of
    /// the viewport (falling back to an instant jump under reduced motion).
    pub fn animate_to_loaded_top(&mut self) -> ScrollToBlock {
        if self.first_loaded_block_id().is_none() {
            return ScrollToBlock::NotLoaded;
        }
        if self.scroll_anim.is_running() && self.scroll_anim.target() == Some(ScrollAnimTarget::LoadedTop) {
            return ScrollToBlock::Scheduled;
        }
        self.follow_tail = false;
        self.scroll_anim.request(ScrollAnimTarget::LoadedTop);
        self.pending_scroll_to_bottom = false;
        self.pending_explicit_jump = true;
        self.pending_scroll_offset = None;
        self.active_pin = None;
        self.user_scrolled_up_this_frame = false;
        ScrollToBlock::Scheduled
    }

    /// Arm a short ease-out animation to `block_id` aligned at `align` inside
    /// the viewport (returns [`ScrollToBlock::NotLoaded`] without mutating
    /// scroll state if `block_id` is absent).
    #[allow(dead_code)]
    pub fn animate_scroll_to_block(&mut self, block_id: BlockId, align: BlockAlign) -> ScrollToBlock {
        if self.find_slot(block_id).is_none() {
            return ScrollToBlock::NotLoaded;
        }
        let target = ScrollAnimTarget::Block { block_id, align };
        if self.scroll_anim.is_running() && self.scroll_anim.target() == Some(target) {
            return ScrollToBlock::Scheduled;
        }
        self.follow_tail = false;
        self.scroll_anim.request(target);
        self.pending_scroll_to_bottom = false;
        self.pending_explicit_jump = true;
        self.pending_scroll_offset = None;
        self.active_pin = None;
        self.user_scrolled_up_this_frame = false;
        ScrollToBlock::Scheduled
    }

    /// Cancel any pending or active scroll animation immediately.
    pub fn cancel_scroll_animation(&mut self) {
        self.scroll_anim.cancel();
        self.ignoring_stale_wheel_coast = false;
    }

    /// Advance or start any pending/active scroll animation for the current
    /// frame, routing every movement strictly through the S3 [`ScrollAnchor`]
    /// pin and landing through [`Self::jump_to_latest`] or
    /// [`Self::scroll_to_block`]. Never writes a scroll offset directly.
    pub fn step_scroll_animation(
        &mut self,
        now_secs: f64,
        reduced_motion: bool,
        viewport_height: f32,
        content_pad_y: f32,
        scroll_pad_top: f32,
    ) {
        let Some(target) = self.scroll_anim.target() else {
            return;
        };
        let max_scroll = (self.total_height() + content_pad_y - viewport_height).max(0.0);
        if self.slots.is_empty() || !now_secs.is_finite() {
            self.cancel_scroll_animation();
            self.land_scroll_animation(target);
            return;
        }
        let Some(target_y) = self.resolve_anim_target(target, viewport_height, content_pad_y, scroll_pad_top) else {
            self.cancel_scroll_animation();
            return;
        };

        if self.scroll_anim.is_pending() {
            let raw_from_y =
                if let Some(pin_y) = self.resolve_active_pin(viewport_height, content_pad_y, scroll_pad_top) {
                    pin_y
                } else if self.follow_tail && self.last_viewport_height.is_none() {
                    max_scroll
                } else {
                    self.scroll_offset_y
                }
                .clamp(0.0, max_scroll);
            let from_y = self.clamp_anim_start_to_visible_loaded(
                raw_from_y,
                target_y,
                max_scroll,
                viewport_height,
                scroll_pad_top,
            );
            let start_y = self.scroll_anim.begin(
                from_y,
                target,
                target_y,
                max_scroll,
                viewport_height,
                now_secs,
                reduced_motion,
            );
            if self.scroll_anim.is_running() {
                let start_anchor = self.capture_anchor_at_viewport(start_y, viewport_height, scroll_pad_top);
                self.scroll_anim.set_start_anchor(start_anchor);
                self.pin_offset_via_anchor(start_y, viewport_height, scroll_pad_top);
            } else {
                self.ignoring_stale_wheel_coast = false;
                self.land_scroll_animation(target);
            }
            return;
        }

        if reduced_motion {
            self.cancel_scroll_animation();
            self.land_scroll_animation(target);
            return;
        }

        let live_start_y = self.scroll_anim.start_anchor().and_then(|(anchor, mode)| {
            self.find_slot(anchor.block_id)
                .map(|_| self.restore_anchor_clamped(anchor, scroll_pad_top, mode, viewport_height, content_pad_y))
        });
        let Some(step) = self.scroll_anim.sample(now_secs, live_start_y, target_y, max_scroll) else {
            return;
        };
        if step.finished {
            self.ignoring_stale_wheel_coast = false;
            self.land_scroll_animation(step.target);
        } else {
            self.pin_offset_via_anchor(step.offset_y, viewport_height, scroll_pad_top);
        }
    }

    fn resolve_anim_target(
        &self,
        target: ScrollAnimTarget,
        viewport_height: f32,
        content_pad_y: f32,
        scroll_pad_top: f32,
    ) -> Option<f32> {
        let max_scroll = (self.total_height() + content_pad_y - viewport_height).max(0.0);
        match target {
            ScrollAnimTarget::Bottom => Some(max_scroll),
            ScrollAnimTarget::LoadedTop => {
                let first_id = self.first_loaded_block_id()?;
                Some(
                    self.resolve_block_align(first_id, BlockAlign::Top, viewport_height, scroll_pad_top)
                        .clamp(0.0, max_scroll),
                )
            }
            ScrollAnimTarget::Block { block_id, align } => {
                self.find_slot(block_id)?;
                Some(
                    self.resolve_block_align(block_id, align, viewport_height, scroll_pad_top)
                        .clamp(0.0, max_scroll),
                )
            }
        }
    }

    fn clamp_anim_start_to_visible_loaded(
        &self,
        raw_from_y: f32,
        target_y: f32,
        max_scroll: f32,
        viewport_height: f32,
        scroll_pad_top: f32,
    ) -> f32 {
        if self.loaded_height <= 0.0
            || !self
                .visible_loaded_slot_range(raw_from_y, viewport_height, scroll_pad_top)
                .is_empty()
            || self
                .visible_loaded_slot_range(target_y, viewport_height, scroll_pad_top)
                .is_empty()
        {
            return raw_from_y;
        }
        let loaded_origin = self.loaded_origin_y(scroll_pad_top);
        let min_visible_y =
            if viewport_height.is_finite() && viewport_height > 0.0 && loaded_origin >= f64::from(viewport_height) {
                #[allow(clippy::cast_possible_truncation)]
                {
                    (loaded_origin - f64::from(viewport_height) + 1.0).min(f64::from(max_scroll)) as f32
                }
            } else {
                0.0
            };
        #[allow(clippy::cast_possible_truncation)]
        let max_visible_y = (loaded_origin + f64::from(self.loaded_height) - 1.0)
            .max(0.0)
            .min(f64::from(max_scroll)) as f32;
        raw_from_y
            .clamp(min_visible_y, max_visible_y.max(min_visible_y))
            .clamp(0.0, max_scroll)
    }

    fn pin_offset_via_anchor(&mut self, target_y: f32, viewport_height: f32, scroll_pad_top: f32) {
        let pin = if let Some(anchor) = self.capture_anchor_at_viewport(target_y, viewport_height, scroll_pad_top) {
            ScrollPin::Anchor {
                anchor,
                mode: AnchorRestoreMode::ExactPx,
            }
        } else if self.top_reserve_height() > 0.0
            && let Some(first_id) = self.first_loaded_block_id()
        {
            ScrollPin::Block {
                block_id: first_id,
                align: BlockAlign::Top,
            }
        } else {
            return;
        };
        self.follow_tail = false;
        self.pending_scroll_to_bottom = false;
        self.pending_scroll_offset = None;
        self.active_pin = Some(pin);
    }

    fn land_scroll_animation(&mut self, target: ScrollAnimTarget) {
        match target {
            ScrollAnimTarget::Bottom => self.apply_jump_to_latest(false),
            ScrollAnimTarget::LoadedTop => {
                let _ = self.scroll_to_loaded_top();
            }
            ScrollAnimTarget::Block { block_id, align } => {
                let _ = self.scroll_to_block(block_id, align);
            }
        }
    }

    /// Step the scroll position vertically by `delta_y` strictly through the
    /// S3 [`ScrollAnchor`] pin (or [`Self::jump_to_latest`] when paging down
    /// reaches the live bottom), with zero direct offset writes.
    pub fn scroll_by_page_anchor(
        &mut self,
        delta_y: f32,
        viewport_height: f32,
        base_viewport_height: f32,
        content_pad_y: f32,
        scroll_pad_top: f32,
        tail_threshold: f32,
    ) -> bool {
        if !delta_y.is_finite() || delta_y.abs() <= f32::EPSILON || self.slots.is_empty() {
            return false;
        }
        self.cancel_scroll_animation();
        let total_height = self.total_height();
        let max_scroll = (total_height + content_pad_y - viewport_height).max(0.0);
        let base_max_scroll = (total_height + content_pad_y - base_viewport_height).max(0.0);
        if max_scroll <= 1.0 {
            return false;
        }
        let base_y = if let Some(pin_y) = self.resolve_active_pin(viewport_height, content_pad_y, scroll_pad_top) {
            pin_y
        } else if self.pending_scroll_to_bottom {
            base_max_scroll
        } else if let Some(pending) = self.pending_scroll_offset {
            pending.clamp(0.0, max_scroll)
        } else if self.follow_tail && self.last_viewport_height.is_none() {
            base_max_scroll
        } else {
            self.scroll_offset_y.clamp(0.0, max_scroll)
        };
        let target_y = (base_y + delta_y).clamp(0.0, max_scroll);

        if delta_y > 0.0 && target_y + tail_threshold >= base_max_scroll {
            if self.follow_tail && base_y + 0.5 >= base_max_scroll {
                return false;
            }
            self.jump_to_latest();
            return true;
        }
        if delta_y < 0.0 && !self.follow_tail && base_y <= 0.5 {
            return false;
        }
        let Some(anchor) = self.capture_anchor_at_viewport(target_y, viewport_height, scroll_pad_top) else {
            if delta_y < 0.0
                && self.top_reserve_height() > 0.0
                && f64::from(base_y) > self.loaded_origin_y(scroll_pad_top) + 0.5
            {
                return self.scroll_to_loaded_top() == ScrollToBlock::Scheduled;
            }
            return false;
        };
        self.follow_tail = false;
        self.pending_scroll_to_bottom = false;
        self.pending_explicit_jump = false;
        self.pending_scroll_offset = None;
        self.user_scrolled_up_this_frame = false;
        self.active_pin = Some(ScrollPin::Anchor {
            anchor,
            mode: AnchorRestoreMode::ExactPx,
        });
        true
    }

    /// Resolve an active scroll pin to a clamped vertical scroll offset.
    #[must_use]
    pub fn resolve_active_pin(&self, viewport_height: f32, content_pad_y: f32, scroll_pad_top: f32) -> Option<f32> {
        let pin = self.active_pin?;
        Some(self.resolve_pin(pin, viewport_height, content_pad_y, scroll_pad_top))
    }

    #[must_use]
    fn resolve_pin(&self, pin: ScrollPin, viewport_height: f32, content_pad_y: f32, scroll_pad_top: f32) -> f32 {
        let max_scroll = (self.total_height() + content_pad_y - viewport_height).max(0.0);
        let raw = match pin {
            ScrollPin::Anchor { anchor, mode } => self.restore_anchor(anchor, scroll_pad_top, mode),
            ScrollPin::Block { block_id, align } => {
                self.resolve_block_align(block_id, align, viewport_height, scroll_pad_top)
            }
        };
        raw.clamp(0.0, max_scroll)
    }

    #[must_use]
    fn resolve_block_align(
        &self,
        block_id: BlockId,
        align: BlockAlign,
        viewport_height: f32,
        scroll_pad_top: f32,
    ) -> f32 {
        let Some(slot) = self.find_slot(block_id) else {
            return 0.0;
        };
        let block_top = self.loaded_origin_y(scroll_pad_top) + f64::from(slot.y_start);
        let target = match align {
            BlockAlign::Top => {
                if self.top_reserve_height() <= 0.0 && slot.y_start <= 0.0 {
                    0.0
                } else {
                    block_top
                }
            }
            BlockAlign::Center => block_top + f64::from(slot.height) * 0.5 - f64::from(viewport_height) * 0.5,
            BlockAlign::Bottom => block_top + f64::from(slot.height) - f64::from(viewport_height),
        };
        #[allow(clippy::cast_possible_truncation)]
        {
            (target as f32).max(0.0)
        }
    }

    /// Return the slot index targeted by the active pin, if any.
    #[must_use]
    pub fn active_pin_target_index(&self) -> Option<usize> {
        let block_id = match self.active_pin? {
            ScrollPin::Anchor { anchor, .. } => anchor.block_id,
            ScrollPin::Block { block_id, .. } => block_id,
        };
        self.find_slot_index(block_id)
    }

    /// Return `true` when the active pin's target block and every visible block
    /// around `paint_y` are already measured.
    #[must_use]
    pub fn is_active_pin_settled(
        &self,
        paint_y: f32,
        viewport_height: f32,
        scroll_pad_top: f32,
        overscan: f32,
    ) -> bool {
        if let Some(target_idx) = self.active_pin_target_index()
            && !self.slots[target_idx].measured
        {
            return false;
        }
        let loaded_origin = self.loaded_origin_y(scroll_pad_top);
        #[allow(clippy::cast_possible_truncation)]
        let adj_min = (f64::from(paint_y) - loaded_origin) as f32;
        #[allow(clippy::cast_possible_truncation)]
        let adj_max = (f64::from(paint_y) + f64::from(viewport_height) - loaded_origin) as f32;
        let visible = self.visible_range(adj_min, adj_max, overscan);
        self.slots[visible].iter().all(|slot| slot.measured)
    }

    /// Clear the active pin once its target offset has converged.
    pub fn clear_active_pin(&mut self) {
        self.active_pin = None;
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

    fn apply_jump_to_latest(&mut self, mark_explicit_jump: bool) {
        self.scroll_anim.cancel();
        self.ignoring_stale_wheel_coast = false;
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
        self.cancel_scroll_animation();
        self.follow_tail = false;
        self.pending_scroll_to_bottom = false;
        self.active_pin = None;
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

    fn matches_stalled_clamp(
        &self,
        actual_scroll_y: f32,
        actual_content_height: f32,
        viewport_height: f32,
        any_height_changed: bool,
    ) -> bool {
        if any_height_changed {
            return false;
        }
        let Some(clamp) = self.stalled_scroll_clamp else {
            return false;
        };
        (actual_scroll_y - clamp.actual_scroll_y).abs() <= 0.5
            && (actual_content_height - clamp.actual_content_height).abs() <= 0.5
            && (self.total_height() - clamp.total_height).abs() <= 0.5
            && (viewport_height - clamp.viewport_height).abs() <= 0.5
    }

    fn settle_unreachable_scroll(
        &mut self,
        actual_scroll_y: f32,
        actual_content_height: f32,
        total_height: f32,
        viewport_height: f32,
    ) {
        self.pending_scroll_to_bottom = false;
        self.pending_scroll_offset = None;
        self.active_pin = None;
        self.user_moved_scroll_this_frame = false;
        self.stalled_scroll_clamp = Some(StalledScrollClamp {
            actual_scroll_y,
            actual_content_height,
            total_height,
            viewport_height,
        });
        self.scroll_offset_y = actual_scroll_y;
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_applied_scroll_to_bottom(
        &mut self,
        actual_scroll_y: f32,
        actual_content_height: f32,
        total_height: f32,
        viewport_height: f32,
        max_scroll: f32,
        actual_max_scroll: f32,
        effective_max_scroll: f32,
        tail_threshold: f32,
        user_scrolled_up: bool,
        scrollbar_interacted: bool,
        target_unreachable: bool,
    ) {
        self.applied_scroll_to_bottom_this_frame = false;
        let interrupted =
            user_scrolled_up || (scrollbar_interacted && actual_scroll_y + tail_threshold < effective_max_scroll);
        self.user_moved_scroll_this_frame = interrupted;
        if interrupted {
            self.follow_tail = false;
            self.pending_scroll_to_bottom = false;
            self.stalled_scroll_clamp = None;
        } else {
            self.follow_tail = true;
            if target_unreachable {
                self.settle_unreachable_scroll(actual_scroll_y, actual_content_height, total_height, viewport_height);
                return;
            }
            let target_max = max_scroll.max(actual_max_scroll);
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
        if self.scroll_anim.is_running() {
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

        if self.applied_scroll_to_bottom_this_frame {
            self.finish_applied_scroll_to_bottom(
                actual_scroll_y,
                actual_content_height,
                total_height,
                viewport_height,
                max_scroll,
                actual_max_scroll,
                effective_max_scroll,
                tail_threshold,
                user_scrolled_up,
                scrollbar_interacted,
                target_unreachable,
            );
            return;
        }

        if target_unreachable {
            self.settle_unreachable_scroll(actual_scroll_y, actual_content_height, total_height, viewport_height);
            return;
        }

        if !self.matches_stalled_clamp(
            actual_scroll_y,
            actual_content_height,
            viewport_height,
            any_height_changed,
        ) {
            self.stalled_scroll_clamp = None;
        }

        if user_scrolled_up || moved_up || moved_down {
            self.active_pin = None;
        }

        if max_scroll <= 1.0 {
            self.follow_tail = true;
            self.active_pin = None;
        } else if user_scrolled_up || moved_up {
            self.follow_tail = false;
            self.pending_scroll_to_bottom = false;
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
