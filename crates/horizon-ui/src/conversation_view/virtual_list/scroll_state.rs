use super::VirtualListState;

impl VirtualListState {
    /// Force the view to scroll to the latest block on the next frame and resume tail-follow.
    pub fn jump_to_latest(&mut self) {
        self.follow_tail = true;
        self.pending_scroll_to_bottom = true;
        self.pending_explicit_jump = true;
        self.pending_scroll_offset = None;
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
        }
    }

    /// Explicitly set the vertical scroll offset (used by tests or programmatic jumps).
    #[allow(dead_code)]
    pub fn set_scroll_offset_y(&mut self, offset: f32) {
        let clamped = offset.max(0.0);
        self.follow_tail = false;
        self.scroll_offset_y = clamped;
        self.pending_scroll_offset = Some(clamped);
        self.pending_scroll_to_bottom = false;
    }

    /// Keep tail-follow anchored (or pin the current scroll offset when scrolled
    /// up) when the scroll viewport changes height (for example when the
    /// composer grows or a question card opens below the list).
    pub fn sync_viewport_height(&mut self, viewport_height: f32) {
        if self.last_viewport_height > 0.0 && (viewport_height - self.last_viewport_height).abs() > 0.5 {
            if self.follow_tail {
                self.pending_scroll_to_bottom = true;
            } else if self.pending_scroll_offset.is_none() {
                self.pending_scroll_offset = Some(self.scroll_offset_y);
            }
        }
        self.last_viewport_height = viewport_height;
    }

    /// Return the scroll offset override to pass into `ScrollArea::vertical_scroll_offset` this frame.
    pub fn take_scroll_override(&mut self, viewport_height: f32, content_pad_y: f32) -> Option<f32> {
        let content_height = self.total_height + content_pad_y;
        self.applied_scroll_to_bottom_this_frame = false;
        if self.pending_scroll_to_bottom {
            self.pending_scroll_to_bottom = false;
            self.applied_scroll_to_bottom_this_frame = true;
            self.pending_scroll_offset = None;
            let max_scroll = (content_height - viewport_height).max(0.0);
            self.scroll_offset_y = max_scroll;
            return Some(max_scroll);
        }
        if let Some(offset) = self.pending_scroll_offset.take() {
            let max_scroll = (content_height - viewport_height).max(0.0);
            let clamped = offset.clamp(0.0, max_scroll);
            self.scroll_offset_y = clamped;
            return Some(clamped);
        }
        None
    }

    /// Update follow-the-tail state and apply any scroll-stability delta after a frame's scroll pass.
    pub fn finish_scroll_frame(
        &mut self,
        actual_scroll_y: f32,
        actual_content_height: f32,
        viewport_height: f32,
        content_pad_y: f32,
        above_height_delta: f32,
        tail_threshold: f32,
    ) {
        let max_scroll = (self.total_height + content_pad_y - viewport_height).max(0.0);
        let actual_max_scroll = (actual_content_height - viewport_height).max(0.0);
        let effective_max_scroll = max_scroll.min(actual_max_scroll);
        let prev_scroll = self.scroll_offset_y;
        let user_scrolled_up = std::mem::take(&mut self.user_scrolled_up_this_frame);
        let clamped_at_bottom = actual_scroll_y + 1.0 >= effective_max_scroll;
        let moved_up = actual_scroll_y + 0.5 < prev_scroll && !clamped_at_bottom;
        let moved_down = actual_scroll_y > prev_scroll + 0.5;

        if self.applied_scroll_to_bottom_this_frame {
            self.applied_scroll_to_bottom_this_frame = false;
            if user_scrolled_up {
                self.follow_tail = false;
                self.pending_scroll_to_bottom = false;
            } else {
                self.follow_tail = true;
                let target_max = max_scroll.max(actual_max_scroll);
                if target_max > 1.0 && actual_scroll_y + 1.0 < target_max {
                    self.pending_scroll_to_bottom = true;
                }
            }
            self.scroll_offset_y = actual_scroll_y;
            return;
        }

        if max_scroll <= 1.0 {
            self.follow_tail = true;
        } else if user_scrolled_up || moved_up {
            self.follow_tail = false;
            self.pending_scroll_to_bottom = false;
        } else if actual_scroll_y + tail_threshold >= effective_max_scroll && (self.follow_tail || moved_down) {
            self.follow_tail = true;
        } else if actual_scroll_y + tail_threshold < effective_max_scroll && !self.pending_scroll_to_bottom {
            self.follow_tail = false;
        }

        if self.follow_tail && actual_max_scroll > 1.0 && actual_scroll_y + 1.0 < actual_max_scroll {
            self.pending_scroll_to_bottom = true;
        }

        self.scroll_offset_y = actual_scroll_y;

        if !self.follow_tail && above_height_delta.abs() > 0.5 {
            let compensated = (actual_scroll_y + above_height_delta).max(0.0);
            self.scroll_offset_y = compensated;
            self.pending_scroll_offset = Some(compensated);
        }
    }
}
