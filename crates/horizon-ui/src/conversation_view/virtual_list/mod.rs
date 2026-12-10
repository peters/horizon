//! Virtualized vertical block layout with prefix-sum offsets, scroll stability,
//! and follow-the-tail tracking.

mod estimate;
mod scroll_state;
mod slots;

use horizon_conversation::BlockId;

use super::cache::LayoutInputs;

/// Tracked vertical slot for one block in the virtual list.
#[derive(Clone, Copy, Debug)]
pub struct BlockSlot {
    pub id: BlockId,
    pub content_hash: u64,
    pub y_start: f32,
    pub height: f32,
    pub measured: bool,
}

/// Persistent virtual-list geometry and scroll state for one [`super::ConversationView`].
pub struct VirtualListState {
    slots: Vec<BlockSlot>,
    scratch_slots: Vec<BlockSlot>,
    synced_revision: Option<u64>,
    last_layout_inputs: Option<LayoutInputs>,
    last_viewport_height: f32,
    last_hide_trailing_question: bool,
    total_height: f32,
    follow_tail: bool,
    scroll_offset_y: f32,
    pending_scroll_offset: Option<f32>,
    pending_scroll_to_bottom: bool,
    pending_explicit_jump: bool,
    applied_scroll_to_bottom_this_frame: bool,
    user_scrolled_up_this_frame: bool,
    offsets_dirty: bool,
}

impl Default for VirtualListState {
    fn default() -> Self {
        Self {
            slots: Vec::new(),
            scratch_slots: Vec::new(),
            synced_revision: None,
            last_layout_inputs: None,
            last_viewport_height: 0.0,
            last_hide_trailing_question: false,
            total_height: 0.0,
            follow_tail: true,
            scroll_offset_y: 0.0,
            pending_scroll_offset: None,
            pending_scroll_to_bottom: false,
            pending_explicit_jump: false,
            applied_scroll_to_bottom_this_frame: false,
            user_scrolled_up_this_frame: false,
            offsets_dirty: false,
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
        self.pending_scroll_to_bottom || self.pending_scroll_offset.is_some()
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
