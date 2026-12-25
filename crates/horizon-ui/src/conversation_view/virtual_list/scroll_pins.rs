use horizon_conversation::BlockId;

use super::super::scroll_anim::ScrollAnimTarget;
use super::{AnchorRestoreMode, BlockAlign, ScrollAnchor, ScrollPin, ScrollToBlock, VirtualListState};

impl VirtualListState {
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
        self.follow_tail = false;
        self.pending_scroll_to_bottom = false;
        self.pending_explicit_jump = false;
        self.pending_scroll_offset = None;
        self.user_scrolled_up_this_frame = false;
        self.release_reading_row();
        self.active_pin = Some(ScrollPin::Block { block_id, align });
        ScrollToBlock::Scheduled
    }

    /// Pin the scroll position so that `offset_in_block` (points below the top
    /// of `block_id`) lands at the vertical center of the viewport.
    pub fn scroll_to_block_offset(&mut self, block_id: BlockId, offset_in_block: f32) -> ScrollToBlock {
        self.release_reading_row();
        let within_px = offset_in_block - 0.5 * self.last_viewport_height.unwrap_or(0.0);
        self.pin_block_offset(block_id, within_px, AnchorRestoreMode::ExactPx)
    }

    pub(super) fn pin_block_offset(
        &mut self,
        block_id: BlockId,
        within_px: f32,
        mode: AnchorRestoreMode,
    ) -> ScrollToBlock {
        let Some(slot) = self.find_slot(block_id) else {
            return ScrollToBlock::NotLoaded;
        };
        let within_fraction = (within_px / slot.height.max(1.0)).clamp(0.0, 1.0);
        self.scroll_anim.cancel();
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
            mode,
        });
        ScrollToBlock::Scheduled
    }

    /// The jump strip can reduce the viewport on the frame after the click.
    pub fn hold_opened_group(&mut self, block_id: BlockId, scroll_pad_top: f32) {
        let Some(y) = self.slot_y_start(block_id) else {
            return;
        };
        let top = self.loaded_origin_y(scroll_pad_top) + f64::from(y);
        #[allow(clippy::cast_possible_truncation)]
        let within_px = (f64::from(self.scroll_offset_y) - top) as f32;
        let _ = self.pin_block_offset(block_id, within_px, AnchorRestoreMode::OpeningGroup);
    }

    pub fn opening_group_index(&self) -> Option<usize> {
        match self.active_pin? {
            ScrollPin::Anchor {
                anchor,
                mode: AnchorRestoreMode::OpeningGroup,
            } => self.find_slot_index(anchor.block_id),
            _ => None,
        }
    }

    pub fn reveal_opened_group(&mut self, bottom: f32, height: f32) {
        if let Some(ScrollPin::Anchor { anchor, mode }) = &mut self.active_pin
            && *mode == AnchorRestoreMode::OpeningGroup
        {
            // Lift only as far as the first result needs, never past the header.
            anchor.within_px = anchor.within_px.max((bottom - height).min(0.0));
            *mode = AnchorRestoreMode::ExactPx;
        }
    }

    /// Pin the scroll position so that the part `fraction` of the height of
    /// `block_id` is above the top of the viewport, and stop following the
    /// tail.
    ///
    /// The block does not have to be in the slots yet: the pin resolves after
    /// the next document sync, and again each time a height is measured. A
    /// block that the next document does not hold leaves the view at the top
    /// of the loaded content.
    pub fn pin_block_fraction(&mut self, block_id: BlockId, fraction: f32) {
        self.scroll_anim.cancel();
        self.follow_tail = false;
        self.pending_scroll_to_bottom = false;
        self.pending_explicit_jump = false;
        self.pending_scroll_offset = None;
        self.user_scrolled_up_this_frame = false;
        self.active_pin = Some(ScrollPin::Anchor {
            anchor: ScrollAnchor {
                block_id,
                within_px: 0.0,
                within_fraction: fraction.clamp(0.0, 1.0),
            },
            mode: AnchorRestoreMode::Fraction,
        });
    }

    fn first_loaded_block_id(&self) -> Option<BlockId> {
        self.slots
            .iter()
            .find(|slot| slot.height > 0.0)
            .or_else(|| self.slots.first())
            .map(|slot| slot.id)
    }

    /// Pin the scroll position to the first loaded block at the top of the
    /// viewport through [`Self::scroll_to_block`]. The inset shows the status row above it.
    pub fn scroll_to_loaded_top(&mut self) -> ScrollToBlock {
        let Some(first_id) = self.first_loaded_block_id() else {
            return ScrollToBlock::NotLoaded;
        };
        self.scroll_to_block(first_id, BlockAlign::TopInset)
    }

    /// Arm a short ease-out animation to the live bottom (falling back to an
    /// instant jump under reduced motion). Follow mode turns on when it lands.
    pub fn animate_to_latest(&mut self) {
        if self.scroll_anim.is_running() && self.scroll_anim.target() == Some(ScrollAnimTarget::Bottom) {
            return;
        }
        self.release_reading_row();
        self.scroll_anim.request(ScrollAnimTarget::Bottom);
        self.pending_scroll_to_bottom = false;
        self.pending_explicit_jump = true;
        self.pending_scroll_offset = None;
        self.active_pin = None;
        self.user_scrolled_up_this_frame = false;
    }

    /// Arm a short ease-out animation to the first message of the whole history
    /// (falling back to an instant jump under reduced motion). When older history is
    /// not loaded, the view then waits for it at the top of the reserved space.
    pub fn animate_to_history_top(&mut self) -> ScrollToBlock {
        if self.first_loaded_block_id().is_none() {
            return ScrollToBlock::NotLoaded;
        }
        if self.is_going_to_top() && !self.scroll_anim.is_pending() {
            return ScrollToBlock::Scheduled;
        }
        self.follow_tail = false;
        self.release_reading_row();
        self.scroll_anim.request(ScrollAnimTarget::HistoryTop);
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
        self.release_reading_row();
        self.scroll_anim.request(target);
        self.pending_scroll_to_bottom = false;
        self.pending_explicit_jump = true;
        self.pending_scroll_offset = None;
        self.active_pin = None;
        self.user_scrolled_up_this_frame = false;
        ScrollToBlock::Scheduled
    }

    /// Cancel any pending or active scroll animation immediately.
    ///
    /// The wait for older history rests above the loaded text. The input that ends it
    /// starts from the loaded top, where the first text is.
    pub fn cancel_scroll_animation(&mut self) {
        if self.scroll_anim.is_waiting_for_history()
            && let Some(block_id) = self.first_loaded_block_id()
        {
            self.active_pin = Some(ScrollPin::Block {
                block_id,
                align: BlockAlign::TopInset,
            });
        }
        self.scroll_anim.cancel();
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
        if self.scroll_anim.is_waiting_for_history() {
            self.land_scroll_animation(target);
            return;
        }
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
            ScrollAnimTarget::HistoryTop => {
                let first_id = self.first_loaded_block_id()?;
                Some(
                    self.resolve_block_align(first_id, BlockAlign::TopInset, viewport_height, scroll_pad_top)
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
            ScrollAnimTarget::HistoryTop if self.history_paging_supported && self.synced_history.has_more_above => {
                // At offset 0 the older pages load one after the other.
                self.scroll_anim.wait_for_history();
                self.follow_tail = false;
                self.pending_scroll_to_bottom = false;
                self.active_pin = None;
                self.set_pending_scroll_offset(0.0);
            }
            ScrollAnimTarget::HistoryTop => {
                self.scroll_anim.cancel();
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

    /// Space that [`BlockAlign::TopInset`] keeps above `block_id`: one
    /// `scroll_pad_top`, but not more than the gap to the block before it, so
    /// nothing of that block shows above the target.
    fn top_inset(&self, block_id: BlockId, scroll_pad_top: f32) -> f32 {
        let slots = self.slots();
        let Some(index) = self.find_slot_index(block_id) else {
            return scroll_pad_top;
        };
        let target_top = slots[index].y_start;
        slots[..index]
            .iter()
            .rev()
            .find(|slot| slot.height > 0.0)
            .map_or(scroll_pad_top, |before| {
                (target_top - (before.y_start + before.height)).clamp(0.0, scroll_pad_top)
            })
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
            BlockAlign::TopInset => {
                if self.top_reserve_height() <= 0.0 && slot.y_start <= 0.0 {
                    0.0
                } else {
                    block_top - f64::from(self.top_inset(block_id, scroll_pad_top))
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
}
