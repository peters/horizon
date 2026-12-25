//! Exact place of the message at the top of the view, for a document that comes back.
//!
//! The saved reading position of a message has only the part of its height above the top edge,
//! in thousandths. This place keeps that part without rounding, and also the distance from the
//! top edge down to a message that starts below it.

use horizon_conversation::BlockId;

use super::super::ConversationView;
use super::{AnchorRestoreMode, ScrollAnchor, VirtualListState};

/// Largest difference in points between two places that count as the same place.
const SAME_PLACE_PX: f32 = 0.5;

/// Largest part of a message above the edge, so that the message stays the first visible one.
const LARGEST_PART: f32 = 0.9999;

/// Place of a message relative to the top edge of the view. At most one field is not zero.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct SeenPlace {
    /// Part `0.0..=1.0` of the height of the message above the top edge.
    pub(crate) part: f32,
    /// Points from the top edge down to the message.
    pub(crate) inset: f32,
}

impl From<ScrollAnchor> for SeenPlace {
    fn from(anchor: ScrollAnchor) -> Self {
        Self {
            part: anchor.within_fraction,
            inset: (-anchor.within_px).max(0.0),
        }
    }
}

impl SeenPlace {
    /// The place within the limits of the current layout: a visible rest of the message, and at
    /// most the free space at the top of the view.
    fn fit(self, scroll_pad_top: f32) -> Self {
        Self {
            part: self.part.clamp(0.0, LARGEST_PART),
            inset: self.inset.clamp(0.0, scroll_pad_top.max(0.0)),
        }
    }
}

impl VirtualListState {
    fn pin_seen_place(&mut self, block_id: BlockId, place: SeenPlace, scroll_pad_top: f32) {
        let place = place.fit(scroll_pad_top);
        self.pin_block_fraction(block_id, place.part);
        if place.inset > 0.0 {
            let _ = self.pin_block_offset(block_id, -place.inset, AnchorRestoreMode::ExactPx);
        }
    }

    /// The message before can also show: an older page puts it into the free space above a
    /// message that was the first one.
    fn is_at_place(&self, block_id: BlockId, place: SeenPlace, scroll_pad_top: f32) -> bool {
        let Some(slot) = self.find_slot(block_id) else {
            return false;
        };
        let place = place.fit(scroll_pad_top);
        let now = self
            .anchor_for_slot(&slot, self.scroll_offset_y, scroll_pad_top)
            .within_px;
        (now - (place.part * slot.height - place.inset)).abs() <= SAME_PLACE_PX
    }
}

impl ConversationView {
    fn top_pad(&self) -> f32 {
        self.place_hold.metrics().map_or(0.0, |metrics| metrics.scroll_pad_top)
    }

    /// Record that the person moved the view with a key, a button, a link or a send. Only the
    /// code that reads the input calls this. The functions that move the view do not: a return
    /// to a message uses the same ones. The wheel, the scroll bar and a click in the turn outline
    /// need no record: they show as a scroll or an animation in the same frame.
    pub(crate) fn note_navigation(&mut self) {
        self.virtual_list.navigated = true;
    }

    /// Consume the record of [`Self::note_navigation`].
    pub(crate) fn take_navigation(&mut self) -> bool {
        std::mem::take(&mut self.virtual_list.navigated)
    }

    /// `true` while an away view returns to its message after a restart or an interruption.
    pub(crate) const fn is_returning(&self) -> bool {
        self.paging_state.remote_restore.is_some()
    }

    /// `true` when the view is at the live end or on its way there.
    pub(crate) fn goes_to_live_end(&self) -> bool {
        self.virtual_list.is_following_tail() || self.virtual_list.is_animating_to_bottom()
    }

    /// Place of the first visible message in the last frame.
    pub(crate) fn seen_place(&self) -> SeenPlace {
        self.virtual_list
            .capture_anchor(self.top_pad())
            .map(SeenPlace::from)
            .unwrap_or_default()
    }

    /// Message at the top of the view in the last frame.
    #[cfg(test)]
    pub(crate) fn seen_block_for_test(&self) -> Option<BlockId> {
        self.virtual_list
            .capture_anchor(self.top_pad())
            .map(|anchor| anchor.block_id)
    }

    /// Height in points of `block_id` in the last frame.
    #[cfg(test)]
    pub(crate) fn block_height_for_test(&self, block_id: BlockId) -> Option<f32> {
        self.virtual_list.find_slot(block_id).map(|slot| slot.height)
    }

    /// Put `block_id` back at `place` and stop following the tail.
    pub(crate) fn restore_seen_place(&mut self, block_id: BlockId, place: SeenPlace) {
        self.restore_reading_position(block_id, place.part);
        self.virtual_list.pin_seen_place(block_id, place, self.top_pad());
    }

    /// `true` when the last frame showed `block_id` at `place`.
    pub(crate) fn is_at_seen_place(&self, block_id: BlockId, place: SeenPlace) -> bool {
        self.virtual_list.is_at_place(block_id, place, self.top_pad())
    }
}
