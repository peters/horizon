//! Virtualized vertical block layout with prefix-sum offsets, same-frame scroll
//! anchoring, and follow-the-tail tracking.
//!
//! # Scroll invariant
//!
//! While the view does not follow the tail, the anchor block stays at the same
//! screen pixel across any document or layout change in the same frame; while
//! it follows the tail, the bottom stays at the bottom.
//!
//! One anchor type ([`ScrollAnchor`]) and one capture/restore rule
//! ([`VirtualListState::capture_anchor`] / [`VirtualListState::restore_anchor`])
//! govern every cause:
//! - a new document revision;
//! - blocks prepended above the viewport;
//! - blocks evicted above the viewport (if the anchor block itself is evicted,
//!   the scroll position resets to the top);
//! - a height change above the viewport (first measurement, picture decode or
//!   failure, streaming text growth above, or tool-run toggle above);
//! - a layout-context change (identified exclusively by [`LayoutInputs`] and
//!   restored by `within_fraction` once measured);
//! - a viewport height change (composer growth or panel resize).

mod estimate;
mod scroll_state;
mod slots;

pub use scroll_state::ScrollFrameFinish;

use horizon_conversation::BlockId;

use super::cache::LayoutInputs;
use super::scroll_anim::ScrollAnimation;

/// Screen-pixel anchor identifying the top visible block in the virtual list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollAnchor {
    /// Absolute log-line identifier of the anchored block.
    pub block_id: BlockId,
    /// Offset from the top of `block_id` to the top of the scroll viewport,
    /// in logical points (negative when top scroll padding is visible).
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
    /// Scale by `within_fraction * slot.height` across a layout-context change.
    Fraction,
}

/// Vertical alignment of a target block inside the scroll viewport.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockAlign {
    Top,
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
    pub has_embed: bool,
    pub embed_height_sum: f32,
}

/// Persistent virtual-list geometry and scroll state for one [`super::ConversationView`].
///
/// [`LayoutInputs`] is the sole layout-context identity; no width or zoom field
/// is stored independently here.
pub struct VirtualListState {
    slots: Vec<BlockSlot>,
    scratch_slots: Vec<BlockSlot>,
    synced_revision: Option<u64>,
    last_layout_inputs: Option<LayoutInputs>,
    last_scroll_pad_top: f32,
    last_viewport_height: f32,
    last_hide_trailing_question: bool,
    last_expand_tool_runs_by_default: bool,
    total_height: f32,
    follow_tail: bool,
    scroll_offset_y: f32,
    pending_scroll_offset: Option<f32>,
    pending_scroll_to_bottom: bool,
    pending_explicit_jump: bool,
    applied_scroll_to_bottom_this_frame: bool,
    user_scrolled_up_this_frame: bool,
    offsets_dirty: bool,
    active_pin: Option<ScrollPin>,
    scroll_anim: ScrollAnimation,
    ignoring_stale_wheel_coast: bool,
}

impl Default for VirtualListState {
    fn default() -> Self {
        Self {
            slots: Vec::new(),
            scratch_slots: Vec::new(),
            synced_revision: None,
            last_layout_inputs: None,
            last_scroll_pad_top: 0.0,
            last_viewport_height: 0.0,
            last_hide_trailing_question: false,
            last_expand_tool_runs_by_default: false,
            total_height: 0.0,
            follow_tail: true,
            scroll_offset_y: 0.0,
            pending_scroll_offset: None,
            pending_scroll_to_bottom: false,
            pending_explicit_jump: false,
            applied_scroll_to_bottom_this_frame: false,
            user_scrolled_up_this_frame: false,
            offsets_dirty: false,
            active_pin: None,
            scroll_anim: ScrollAnimation::default(),
            ignoring_stale_wheel_coast: false,
        }
    }
}

impl VirtualListState {
    #[must_use]
    pub const fn is_following_tail(&self) -> bool {
        self.follow_tail
    }

    #[must_use]
    pub const fn has_pending_scroll(&self) -> bool {
        self.pending_scroll_to_bottom
            || self.pending_scroll_offset.is_some()
            || self.active_pin.is_some()
            || self.scroll_anim.is_pending_or_active()
    }

    #[must_use]
    pub const fn is_animating(&self) -> bool {
        self.scroll_anim.is_pending_or_active()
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
    pub const fn ignoring_stale_wheel_coast(&self) -> bool {
        self.ignoring_stale_wheel_coast
    }

    pub fn set_ignoring_stale_wheel_coast(&mut self, value: bool) {
        self.ignoring_stale_wheel_coast = value;
    }

    #[must_use]
    pub const fn has_active_pin(&self) -> bool {
        self.active_pin.is_some()
    }

    #[must_use]
    pub const fn total_height(&self) -> f32 {
        self.total_height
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
}
