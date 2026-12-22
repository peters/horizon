//! The row that a person reads while the space around the text changes.
//!
//! Two changes have no event of the document: another row above the list (the
//! "Why" strip, the find bar) moves the top of the list, and another width or
//! text size gives every block a new height. Both keep the row in its place.

use horizon_conversation::BlockId;

use super::{AnchorRestoreMode, LayoutInputs, ScrollAnchor, ScrollPin, VirtualListState};

/// Part of the viewport in which the first complete block is the row that the
/// person reads, although the end of the block before it is still in view.
const READING_ROW_FRACTION: f32 = 1.0 / 6.0;

/// A pin within this distance of the painted offset has its place on screen.
const SETTLED_PX: f32 = 0.5;

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ReadingRow {
    /// Distance from the top of the panel to the top of the list.
    list_top: Option<f32>,
    /// Row of the last width change. It stays the row until the person scrolls,
    /// so a drag of the panel edge out and back returns to the same place.
    held: Option<BlockId>,
    /// Place that the first change of the list top left.
    left: Option<LeftPlace>,
}

/// A place to return to when the row above the list goes away again.
#[derive(Clone, Copy, Debug)]
struct LeftPlace {
    list_top: f32,
    layout: LayoutInputs,
    anchor: ScrollAnchor,
}

impl VirtualListState {
    /// Move the list under a new top edge and keep the text at its screen pixel.
    ///
    /// Call this before the document sync, which takes the anchor from the new
    /// offset. A view at the end needs no change: its last row keeps its place.
    pub fn note_list_top(&mut self, list_top: Option<f32>) {
        let Some((now, before)) = list_top
            .zip(std::mem::replace(&mut self.reading_row.list_top, list_top))
            .filter(|(now, before)| (now - before).is_finite() && (now - before).abs() > 0.01)
        else {
            return;
        };
        let delta = now - before;
        self.shift_tail_place(delta);
        if self.follow_tail || self.slots.is_empty() || self.scroll_anim.is_pending_or_active() {
            return;
        }
        if let Some(anchor) = self.take_left_place(now, before) {
            let offset = self.restore_anchor(anchor, self.last_scroll_pad_top, AnchorRestoreMode::ExactPx);
            self.active_pin = Some(ScrollPin::Anchor {
                anchor,
                mode: AnchorRestoreMode::ExactPx,
            });
            self.scroll_offset_y = offset;
            self.pending_scroll_offset = Some(offset);
            return;
        }
        match self.active_pin {
            // A jump puts its block at the edge of the list.
            Some(ScrollPin::Block { .. }) => return,
            Some(ScrollPin::Anchor { anchor, mode }) => {
                self.active_pin = Some(ScrollPin::Anchor {
                    anchor: self.shifted_anchor(anchor, mode, delta),
                    mode,
                });
            }
            None => {}
        }
        let offset = (self.scroll_offset_y + delta).max(0.0);
        self.scroll_offset_y = offset;
        self.pending_scroll_offset = Some(offset);
    }

    /// Remember the place at the first change, and give it back when the list
    /// top returns to it.
    ///
    /// The panel can get another width in between. A block that the top edge
    /// cuts then has other lines, so the opposite shift alone does not return
    /// to the same line.
    fn take_left_place(&mut self, now: f32, before: f32) -> Option<ScrollAnchor> {
        let layout = self.last_layout_inputs?;
        let Some(left) = self.reading_row.left else {
            let height = self.last_viewport_height.unwrap_or(0.0).max(1.0);
            self.reading_row.left = self
                .premeasure_anchor(self.scroll_offset_y, height, self.last_scroll_pad_top)
                .map(|anchor| LeftPlace {
                    list_top: before,
                    layout,
                    anchor,
                });
            return None;
        };
        if (left.list_top - now).abs() > SETTLED_PX {
            return None;
        }
        self.reading_row.left = None;
        (left.layout.same_layout_context(&layout) && self.find_slot(left.anchor.block_id).is_some())
            .then_some(left.anchor)
    }

    fn shifted_anchor(&self, anchor: ScrollAnchor, mode: AnchorRestoreMode, delta: f32) -> ScrollAnchor {
        let height = self.find_slot(anchor.block_id).map_or(0.0, |slot| slot.height);
        let within_px = if mode == AnchorRestoreMode::Fraction && anchor.within_px >= 0.0 {
            anchor.within_fraction * height
        } else {
            anchor.within_px
        } + delta;
        ScrollAnchor {
            within_px,
            within_fraction: if height > 0.0 {
                (within_px / height).clamp(0.0, 1.0)
            } else {
                anchor.within_fraction
            },
            ..anchor
        }
    }

    /// The anchor for a change of the width or the text size.
    ///
    /// A block that the top edge cuts gets another number of lines, so the part
    /// of it that stays in view changes its height and moves the rows below.
    /// When only a small part is left, the first complete block is the anchor.
    pub(super) fn capture_layout_anchor(&mut self, scroll_pad_top: f32) -> Option<ScrollAnchor> {
        let view_top = self.scroll_offset_y;
        let viewport_height = self.last_viewport_height.unwrap_or(0.0);
        let visible = self.visible_loaded_slot_range(view_top, viewport_height, scroll_pad_top);
        let anchors = self.slots[visible]
            .iter()
            .filter(|slot| slot.height > 0.0)
            .map(|slot| self.anchor_for_slot(slot, view_top, scroll_pad_top));
        let mut first = None;
        let mut near_top = None;
        let mut held = None;
        for anchor in anchors {
            let top = -anchor.within_px;
            if top > viewport_height * 0.5 && first.is_some() {
                break;
            }
            first = first.or(Some(anchor));
            if top >= 0.0 {
                near_top = near_top.or(Some(anchor).filter(|_| top <= viewport_height * READING_ROW_FRACTION));
                held = held.or(Some(anchor).filter(|anchor| Some(anchor.block_id) == self.reading_row.held));
            }
        }
        let anchor = held.or(near_top).or(first);
        self.reading_row.held = anchor
            .filter(|anchor| anchor.within_px <= 0.0)
            .map(|anchor| anchor.block_id);
        anchor
    }

    /// The anchor for a layout change while a pin still holds the view.
    ///
    /// A document change holds the first block in view, also one that the top
    /// edge cuts. When that place is on screen, the reading row replaces it.
    pub(super) fn layout_anchor_for_pin(
        &mut self,
        anchor: ScrollAnchor,
        mode: AnchorRestoreMode,
        scroll_pad_top: f32,
    ) -> (ScrollAnchor, AnchorRestoreMode) {
        if mode == AnchorRestoreMode::OpeningGroup
            || self.reading_row.held == Some(anchor.block_id)
            || (self.restore_anchor(anchor, scroll_pad_top, mode) - self.scroll_offset_y).abs() > SETTLED_PX
        {
            return (anchor, mode);
        }
        match self.capture_layout_anchor(scroll_pad_top) {
            // A new measure of the same place only adds rounding.
            Some(row) if row.block_id != anchor.block_id => (row, AnchorRestoreMode::ExactPx),
            _ => (anchor, mode),
        }
    }

    /// Whether the row of the last width change is still in view. The list then
    /// kept the place itself, so a place from an earlier frame is out of date.
    pub(crate) fn holds_reading_row(&self, scroll_pad_top: f32) -> bool {
        let Some(held) = self.reading_row.held.filter(|_| !self.follow_tail) else {
            return false;
        };
        let height = self.last_viewport_height.unwrap_or(0.0);
        let visible = self.visible_loaded_slot_range(self.scroll_offset_y, height, scroll_pad_top);
        self.slots[visible].iter().any(|slot| slot.id == held)
    }

    /// The person scrolled or asked for another place, or the list lost the row.
    pub(super) const fn release_reading_row(&mut self) {
        self.reading_row.held = None;
        self.reading_row.left = None;
    }
}
