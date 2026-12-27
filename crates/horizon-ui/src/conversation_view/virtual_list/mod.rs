//! Virtualized vertical block layout with prefix-sum offsets, same-frame scroll
//! anchoring, and follow-the-tail tracking.
//!
//! # Scroll invariant
//!
//! While the view does not follow the tail, the anchor block stays at the same
//! screen pixel across any document or layout change in the same frame; while
//! it follows the tail, new text moves older text up, and a shorter end leaves
//! free space below the last block (`tail_slack`) instead of moving text down.
//!
//! The anchor is the text and not its line number: when a [`BlockId`] does not
//! continue, `surviving_anchor` finds the message by content and neighbours.
//!
//! One anchor type ([`ScrollAnchor`]) and one capture/restore rule
//! ([`VirtualListState::capture_anchor`] / [`VirtualListState::restore_anchor`])
//! govern every cause:
//! - a new document revision;
//! - blocks prepended above the viewport;
//! - blocks evicted above the viewport (if the anchor block is evicted and no
//!   message near it survives, the scroll position resets to the top);
//! - a height change above the viewport (first measurement, picture decode or
//!   failure, streaming text growth above, or tool-run toggle above);
//! - a layout-context change (identified exclusively by [`LayoutInputs`]): the
//!   first complete block near the top keeps its pixel, and a larger part of a
//!   cut block is restored by `within_fraction` once measured (`reading_row`);
//! - another row above the list, which moves the top of the list;
//! - a viewport height change (composer growth or panel resize).

mod estimate;
mod reading_row;
mod scroll_pins;
mod scroll_state;
mod seen_place;
mod slots;
mod surviving_anchor;
mod tail_slack;

pub use scroll_state::ScrollFrameFinish;
pub(crate) use seen_place::SeenPlace;
pub use surviving_anchor::PlaceFit;
pub(super) use tail_slack::{REDRAW_SECONDS, SpaceMotion};

use horizon_conversation::BlockId;

use super::cache::LayoutInputs;
use super::scroll_anim::{ScrollAnimTarget, ScrollAnimation};
use super::scrollbar_estimate::{HistoryExtentInput, HistoryScrollbarEstimate};

/// Distance from the top of loaded content (in multiples of viewport height) at
/// which older-history prefetch triggers once per page.
pub const PREFETCH_OLDER_VIEWPORTS: f32 = 2.5;

/// Screen-pixel anchor identifying the top visible block in the virtual list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollAnchor {
    /// Absolute log-line identifier of the anchored block.
    pub block_id: BlockId,
    /// Offset from the top of `block_id` to the top of the scroll viewport,
    /// in logical points. Negative when the block starts below the top edge.
    pub within_px: f32,
    /// Clamped fraction `[0.0, 1.0]` of `block_id`'s height above the top edge
    /// of the scroll viewport, used when a layout-context change re-wraps text.
    pub within_fraction: f32,
}

/// How [`VirtualListState::restore_anchor`] maps a [`ScrollAnchor`] back to a
/// vertical scroll offset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnchorRestoreMode {
    /// Preserve `within_px` exactly so the anchor block stays at the same screen pixel.
    ExactPx,
    /// Keep the clicked header in place until the first expanded row is measured.
    OpeningGroup,
    /// Scale by `within_fraction * slot.height` across a layout-context change.
    Fraction,
}

/// Vertical alignment of a target block inside the scroll viewport.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockAlign {
    Top,
    /// Top of the block one `scroll_pad_top` below the top of the viewport, or
    /// the gap to the block before it when that gap is smaller, so nothing of
    /// the earlier block shows above the target.
    TopInset,
    Center,
    Bottom,
}

/// Outcome of [`VirtualListState::scroll_to_block`].
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollToBlock {
    /// Target block is present in the loaded document window and has been pinned.
    Scheduled,
    /// Target block is not present in the loaded document window.
    NotLoaded,
}

/// Unified scroll pin shared by anchor restoration and programmatic block jumps.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum ScrollPin {
    Anchor {
        anchor: ScrollAnchor,
        mode: AnchorRestoreMode,
    },
    Block {
        block_id: BlockId,
        align: BlockAlign,
    },
}

/// Tracked vertical slot for one block in the virtual list.
#[derive(Clone, Copy, Debug)]
pub struct BlockSlot {
    pub id: BlockId,
    pub content_hash: u64,
    pub y_start: f32,
    pub height: f32,
    pub measured: bool,
    /// The height that `virtual_list/estimate.rs` gives for this content.
    pub estimate: f32,
    pub has_embed: bool,
    pub embed_height_sum: f32,
}

/// Snapshot of the last scroll pass where an explicit pending scroll could not
/// reach its target and stalled at the scroll area's reported offset.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct StalledScrollClamp {
    pub(super) actual_scroll_y: f32,
    pub(super) actual_content_height: f32,
    pub(super) total_height: f32,
    pub(super) viewport_height: f32,
}

/// Persistent virtual-list geometry and scroll state for one [`super::ConversationView`].
///
/// [`LayoutInputs`] is the sole layout-context identity; no width or zoom field
/// is stored independently here.
pub struct VirtualListState {
    slots: Vec<BlockSlot>,
    scratch_slots: Vec<BlockSlot>,
    /// Index of the newest clear line in the synced document.
    newest_clear: Option<usize>,
    synced_revision: Option<u64>,
    synced_history_generation: Option<u64>,
    staged_history: HistoryExtentInput,
    synced_history: HistoryExtentInput,
    scrollbar_estimate: HistoryScrollbarEstimate,
    last_layout_inputs: Option<LayoutInputs>,
    last_scroll_pad_top: f32,
    last_viewport_height: Option<f32>,
    last_hide_trailing_question: bool,
    last_expand_tool_runs_by_default: bool,
    loaded_height: f32,
    tail_slack: tail_slack::TailSlack,
    reading_row: reading_row::ReadingRow,
    follow_tail: bool,
    scroll_offset_y: f32,
    last_actual_scroll_y: Option<f32>,
    pending_scroll_offset: Option<f32>,
    pending_scroll_to_bottom: bool,
    pending_explicit_jump: bool,
    /// The person moved the view, and the owner of a return did not read that yet.
    navigated: bool,
    applied_scroll_to_bottom_this_frame: bool,
    applied_scroll_target_this_frame: Option<f32>,
    stalled_scroll_clamp: Option<StalledScrollClamp>,
    user_scrolled_up_this_frame: bool,
    user_moved_scroll_this_frame: bool,
    /// The wheel or the trackpad set the current place, not the scroll bar or a jump.
    placed_by_wheel: bool,
    scroll_bar_used: bool,
    offsets_dirty: bool,
    active_pin: Option<ScrollPin>,
    scroll_anim: ScrollAnimation,
    history_paging_supported: bool,
    /// The held scroll bar ended the wait for older history.
    pub(super) bar_ended_wait: bool,
}

impl Default for VirtualListState {
    fn default() -> Self {
        Self {
            slots: Vec::new(),
            scratch_slots: Vec::new(),
            newest_clear: None,
            synced_revision: None,
            synced_history_generation: None,
            staged_history: HistoryExtentInput::default(),
            synced_history: HistoryExtentInput::default(),
            scrollbar_estimate: HistoryScrollbarEstimate::default(),
            last_layout_inputs: None,
            last_scroll_pad_top: 0.0,
            last_viewport_height: None,
            last_hide_trailing_question: false,
            last_expand_tool_runs_by_default: false,
            loaded_height: 0.0,
            tail_slack: tail_slack::TailSlack::default(),
            reading_row: reading_row::ReadingRow::default(),
            follow_tail: true,
            scroll_offset_y: 0.0,
            last_actual_scroll_y: None,
            pending_scroll_offset: None,
            pending_scroll_to_bottom: false,
            pending_explicit_jump: false,
            navigated: false,
            applied_scroll_to_bottom_this_frame: false,
            applied_scroll_target_this_frame: None,
            stalled_scroll_clamp: None,
            user_scrolled_up_this_frame: false,
            user_moved_scroll_this_frame: false,
            placed_by_wheel: false,
            scroll_bar_used: false,
            offsets_dirty: false,
            active_pin: None,
            scroll_anim: ScrollAnimation::default(),
            history_paging_supported: false,
            bar_ended_wait: false,
        }
    }
}

impl VirtualListState {
    /// Stage paged-history metadata for the current frame before `sync_document`.
    pub fn stage_history_inputs(&mut self, history: HistoryExtentInput) {
        self.staged_history = history;
    }

    /// Record whether older history can load in this view now. Without it a jump to the
    /// top ends at the first loaded message.
    pub fn note_history_paging_supported(&mut self, supported: bool) {
        self.history_paging_supported = supported;
    }

    #[must_use]
    pub const fn is_following_tail(&self) -> bool {
        self.follow_tail
    }

    #[must_use]
    pub const fn has_pending_scroll(&self) -> bool {
        self.pending_scroll_to_bottom
            || self.pending_scroll_offset.is_some()
            || self.active_pin.is_some()
            || self.is_animating() && !self.scroll_anim.is_waiting_for_history()
    }

    /// Whether a jump is not at its destination yet, also while it waits for older pages.
    #[must_use]
    pub const fn is_animating(&self) -> bool {
        self.scroll_anim.is_pending_or_active()
    }

    /// Whether a jump to the top waits for older pages.
    #[must_use]
    pub const fn is_waiting_for_history(&self) -> bool {
        self.scroll_anim.is_waiting_for_history()
    }

    /// Whether a jump goes to the first message of the whole history.
    #[must_use]
    pub fn is_going_to_top(&self) -> bool {
        self.scroll_anim.target() == Some(ScrollAnimTarget::HistoryTop)
    }

    #[must_use]
    pub const fn is_animating_to_bottom(&self) -> bool {
        self.scroll_anim.is_targeting_bottom()
    }

    #[must_use]
    pub const fn applied_scroll_to_bottom_this_frame(&self) -> bool {
        self.applied_scroll_to_bottom_this_frame
    }

    #[must_use]
    pub const fn has_active_pin(&self) -> bool {
        self.active_pin.is_some()
    }

    /// Virtual height reserved above loaded blocks for unloaded older history.
    #[must_use]
    pub const fn top_reserve_height(&self) -> f32 {
        self.scrollbar_estimate.top_reserve_height()
    }

    /// Virtual height of the loaded block slots alone (excluding top reserve).
    #[must_use]
    pub const fn loaded_height(&self) -> f32 {
        self.loaded_height
    }

    /// Combined virtual content height (`top_reserve_height + loaded_height + tail_slack`).
    #[must_use]
    pub fn total_height(&self) -> f32 {
        #[allow(clippy::cast_possible_truncation)]
        {
            (f64::from(self.top_reserve_height()) + f64::from(self.loaded_height) + f64::from(self.tail_slack())) as f32
        }
    }

    /// Virtual Y coordinate inside the `ScrollArea` where the first loaded block
    /// (`slot.y_start == 0.0`) begins.
    #[must_use]
    pub fn loaded_origin_y(&self, scroll_pad_top: f32) -> f64 {
        f64::from(scroll_pad_top) + f64::from(self.top_reserve_height())
    }

    /// Virtual Y start of `block_id` relative to the first loaded block, or
    /// `None` if `block_id` is not in the loaded slots.
    #[must_use]
    pub fn slot_y_start(&self, block_id: BlockId) -> Option<f32> {
        self.find_slot(block_id).map(|slot| slot.y_start)
    }

    /// Return whether the viewport is scrolled up within
    /// [`PREFETCH_OLDER_VIEWPORTS`] of the top of loaded content while older
    /// scrollback remains above. A fitting panel requests one page per gesture.
    #[must_use]
    pub fn should_prefetch_older(&self, scroll_pad_top: f32, viewport_height: f32, fits: bool) -> bool {
        if self.follow_tail
            || self.scroll_anim.is_targeting_bottom()
            || !self.synced_history.has_more_above
            || (fits && self.synced_history.loading_older)
        {
            return false;
        }
        let threshold = f64::from(viewport_height.max(1.0)) * f64::from(PREFETCH_OLDER_VIEWPORTS);
        let distance_from_loaded_top = f64::from(self.scroll_offset_y) - self.loaded_origin_y(scroll_pad_top);
        distance_from_loaded_top <= threshold
    }

    /// Return the half-open absolute line range currently intersecting the
    /// scroll viewport (excluding overscan), or `None` when no loaded block is
    /// visible on screen.
    #[must_use]
    pub fn visible_line_range(
        &self,
        scroll_pad_top: f32,
        viewport_height: f32,
    ) -> Option<horizon_conversation::LineRange> {
        let visible = self.visible_loaded_slot_range(self.scroll_offset_y, viewport_height, scroll_pad_top);
        if visible.is_empty() {
            return None;
        }
        let start_line = self.slots.get(visible.start)?.id.line();
        let end_line = self.slots.get(visible.end - 1)?.id.line().saturating_add(1);
        Some(horizon_conversation::LineRange::new(start_line, end_line))
    }

    /// Return whether the scroll viewport is within [`PREFETCH_OLDER_VIEWPORTS`]
    /// of the seam block starting at or after `seam_start_line`.
    #[must_use]
    pub fn is_near_line_seam(&self, seam_start_line: u64, scroll_pad_top: f32, viewport_height: f32) -> bool {
        if self.slots.is_empty() {
            return false;
        }
        let idx = self.slots.partition_point(|slot| slot.id.line() < seam_start_line);
        let Some(slot) = self.slots.get(idx) else {
            return false;
        };
        let seam_y = self.loaded_origin_y(scroll_pad_top) + f64::from(slot.y_start);
        let view_top = f64::from(self.scroll_offset_y);
        let view_bottom = view_top + f64::from(viewport_height.max(1.0));
        let distance = if view_bottom < seam_y {
            seam_y - view_bottom
        } else if view_top > seam_y {
            view_top - seam_y
        } else {
            0.0
        };
        let threshold = f64::from(viewport_height.max(1.0)) * f64::from(PREFETCH_OLDER_VIEWPORTS);
        distance <= threshold
    }

    /// Consume whether the person scrolled or dragged the transcript this frame.
    pub fn take_user_moved_scroll_this_frame(&mut self) -> bool {
        std::mem::take(&mut self.user_moved_scroll_this_frame)
    }

    #[must_use]
    #[allow(dead_code)]
    pub const fn scroll_offset_y(&self) -> f32 {
        self.scroll_offset_y
    }

    #[must_use]
    pub fn slots(&self) -> &[BlockSlot] {
        &self.slots
    }

    /// Whether the block at `index` stands above the newest clear line, where the agent no
    /// longer sees it.
    #[must_use]
    pub fn is_above_clear(&self, index: usize) -> bool {
        self.newest_clear.is_some_and(|clear| index < clear)
    }

    #[cfg(test)]
    #[must_use]
    pub const fn scrollbar_estimate(&self) -> &HistoryScrollbarEstimate {
        &self.scrollbar_estimate
    }
}
