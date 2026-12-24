//! One rule for the text that a person reads when the document changes.
//!
//! A [`BlockId`] is a line of the terminal log. An agent that prints its
//! transcript again, an older page that completes the first block, and a new
//! column count give the same message another id. This module finds the message
//! by its content and its neighbours, so the scroll pin follows the text and
//! not the line number.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use horizon_conversation::{BlockId, ConversationDocument};

use super::super::cache::hash_block_body_meta;
use super::super::style::ConversationMetrics;
use super::estimate::{estimate_block_height, height_after_change};
use super::{AnchorRestoreMode, BlockSlot, ScrollAnchor, ScrollPin, VirtualListState};

/// Neighbours on each side that take part in the comparison of two copies.
const CONTEXT_BLOCKS: usize = 8;
/// Equal neighbours that identify a message which occurs more than one time.
const ENOUGH_CONTEXT: usize = 3;
/// Blocks outside the viewport that can hold the place of a changed message.
const NEIGHBOUR_SEARCH: usize = 64;
/// Difference in points that the comparison of two estimated heights ignores.
const FIT_EPSILON: f32 = 1.0;

/// How well another document holds the place that a person reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaceFit {
    /// The text is there, with sufficient content above and below it.
    Kept,
    /// The text is there, but the document ends before the viewport is full.
    Partial,
    /// No text near the reading position is in the document.
    Gone,
}

/// Content of a document, by block. Built only when an id does not continue.
struct ContentIndex {
    hashes: Vec<u64>,
    places: HashMap<u64, Vec<usize>>,
}

impl ContentIndex {
    fn of(doc: &ConversationDocument) -> Self {
        let hashes: Vec<u64> = doc
            .blocks
            .iter()
            .map(|block| hash_block_body_meta(&block.body).0)
            .collect();
        let mut places: HashMap<u64, Vec<usize>> = HashMap::with_capacity(hashes.len());
        for (index, hash) in hashes.iter().enumerate() {
            places.entry(*hash).or_default().push(index);
        }
        Self { hashes, places }
    }
}

/// Finds blocks of the last document in the next one.
struct Successors<'a> {
    slots: &'a [BlockSlot],
    doc: &'a ConversationDocument,
    index: Option<ContentIndex>,
}

impl<'a> Successors<'a> {
    fn new(slots: &'a [BlockSlot], doc: &'a ConversationDocument) -> Self {
        Self {
            slots,
            doc,
            index: None,
        }
    }

    fn block_index(&self, id: BlockId) -> Option<usize> {
        self.doc
            .blocks
            .binary_search_by_key(&id, |block| block.id)
            .ok()
            .or_else(|| self.doc.blocks.iter().position(|block| block.id == id))
    }

    fn hash_at(&self, index: usize) -> u64 {
        self.index.as_ref().map_or_else(
            || hash_block_body_meta(&self.doc.blocks[index].body).0,
            |content| content.hashes[index],
        )
    }

    /// Index in the next document of the message in slot `old`.
    fn find(&mut self, old: usize) -> Option<usize> {
        let slot = self.slots[old];
        if let Some(same_id) = self.block_index(slot.id)
            && (self.hash_at(same_id) == slot.content_hash || self.continues_after_same_block(old, same_id))
        {
            return Some(same_id);
        }
        self.find_by_content(old)
    }

    /// A message that grows keeps its id and the unchanged message before it.
    fn continues_after_same_block(&self, old: usize, new: usize) -> bool {
        let (Some(old_before), Some(new_before)) = (old.checked_sub(1), new.checked_sub(1)) else {
            return false;
        };
        let before = self.slots[old_before];
        self.doc.blocks[new_before].id == before.id && self.hash_at(new_before) == before.content_hash
    }

    fn find_by_content(&mut self, old: usize) -> Option<usize> {
        let slots = self.slots;
        let index = self.index.get_or_insert_with(|| ContentIndex::of(self.doc));
        let hash = slots[old].content_hash;
        let copies = index.places.get(&hash)?;
        let from_end = slots.len() - old;
        let context = |new: usize| {
            let before = (1..=CONTEXT_BLOCKS)
                .take_while(|step| {
                    let (Some(a), Some(b)) = (old.checked_sub(*step), new.checked_sub(*step)) else {
                        return false;
                    };
                    slots[a].content_hash == index.hashes[b]
                })
                .count();
            let after = (1..=CONTEXT_BLOCKS)
                .take_while(|step| {
                    let (Some(a), Some(b)) = (slots.get(old + step), index.hashes.get(new + step)) else {
                        return false;
                    };
                    a.content_hash == *b
                })
                .count();
            before + after
        };
        let (score, _, best) = copies
            .iter()
            .map(|new| {
                let distance = (index.hashes.len() - new).abs_diff(from_end);
                (context(*new), std::cmp::Reverse(distance), *new)
            })
            .max()?;
        let is_only_copy = copies.len() == 1 && slots.iter().filter(|slot| slot.content_hash == hash).count() == 1;
        (is_only_copy || score >= ENOUGH_CONTEXT).then_some(best)
    }
}

/// A reading position in the next document.
#[derive(Clone, Copy, Debug)]
struct Place {
    index: usize,
    anchor: ScrollAnchor,
    /// The anchor names the block that held the position before.
    same_block: bool,
}

/// Whether the sum of `heights` is `needed` or more.
fn reaches(heights: &mut dyn Iterator<Item = f32>, needed: f32) -> bool {
    let mut sum = 0.0;
    while sum + FIT_EPSILON < needed {
        let Some(height) = heights.next() else {
            return false;
        };
        sum += height;
    }
    true
}

impl VirtualListState {
    /// Move `pin` to the block of `doc` that holds the same text.
    ///
    /// The first visible message that is still there holds the position. When
    /// each visible message changed, the nearest unchanged message outside the
    /// viewport holds it. Without such a message the pin does not change.
    pub(super) fn surviving_pin(&self, pin: ScrollPin, doc: &ConversationDocument, scroll_pad_top: f32) -> ScrollPin {
        match pin {
            ScrollPin::Block { block_id, align } => {
                let Some(old) = self.find_slot_index(block_id) else {
                    return pin;
                };
                Successors::new(&self.slots, doc)
                    .find(old)
                    .map_or(pin, |new| ScrollPin::Block {
                        block_id: doc.blocks[new].id,
                        align,
                    })
            }
            ScrollPin::Anchor { anchor, mode } => {
                self.surviving_place(anchor, mode, doc, scroll_pad_top)
                    .map_or(pin, |place| ScrollPin::Anchor {
                        anchor: place.anchor,
                        mode: if place.same_block || mode == AnchorRestoreMode::Fraction {
                            mode
                        } else {
                            AnchorRestoreMode::ExactPx
                        },
                    })
            }
        }
    }

    /// `anchor` on the block of `doc` that holds the same text, if any.
    pub(super) fn surviving_anchor(
        &self,
        anchor: ScrollAnchor,
        doc: &ConversationDocument,
        scroll_pad_top: f32,
    ) -> Option<ScrollAnchor> {
        self.surviving_place(anchor, AnchorRestoreMode::ExactPx, doc, scroll_pad_top)
            .map(|place| place.anchor)
    }

    /// Whether `doc` can show the text at the reading position at the same
    /// place on the screen.
    #[must_use]
    pub fn place_fit(&self, doc: &ConversationDocument, metrics: &ConversationMetrics) -> PlaceFit {
        let pad = metrics.scroll_pad_top;
        let (anchor, mode) = match self.active_pin {
            Some(ScrollPin::Anchor { anchor, mode }) => (anchor, mode),
            _ => match self.capture_anchor(pad) {
                Some(anchor) => (anchor, AnchorRestoreMode::ExactPx),
                None => return PlaceFit::Kept,
            },
        };
        let Some(place) = self.surviving_place(anchor, mode, doc, pad) else {
            return PlaceFit::Gone;
        };
        let known: HashMap<u64, f32> = self.heights_by_content();
        let height = |index: usize| {
            let body = &doc.blocks[index].body;
            known
                .get(&hash_block_body_meta(body).0)
                .copied()
                .unwrap_or_else(|| estimate_block_height(body, metrics.column_width, metrics, &|_| None))
        };
        let within = Self::pixels_within(place.anchor, mode, height(place.index));
        let needed_below = within + self.last_viewport_height.unwrap_or(0.0) - metrics.scroll_pad_bottom;
        let mut below = (place.index..doc.blocks.len()).map(|index| height(index) + metrics.block_gap);
        let mut above = (0..place.index).rev().map(|index| height(index) + metrics.block_gap);
        // The gap after the last block is not content.
        if reaches(&mut below, needed_below) && reaches(&mut above, -within - pad) {
            PlaceFit::Kept
        } else {
            PlaceFit::Partial
        }
    }

    /// Whether `doc` holds the text of `anchor` and `needed` points below it.
    pub(super) fn holds_text_below(
        &self,
        anchor: ScrollAnchor,
        needed: f32,
        doc: &ConversationDocument,
        metrics: &ConversationMetrics,
    ) -> bool {
        let Some(place) = self.surviving_place(anchor, AnchorRestoreMode::ExactPx, doc, metrics.scroll_pad_top) else {
            return false;
        };
        let mut below = doc.blocks[place.index..].iter().map(|block| {
            let (hash, _) = hash_block_body_meta(&block.body);
            let last = self.find_slot(block.id);
            let height = match last {
                Some(slot) if slot.measured && slot.content_hash == hash => slot.height,
                _ => height_after_change(
                    last.as_ref(),
                    estimate_block_height(&block.body, metrics.column_width, metrics, &|_| None),
                ),
            };
            height + metrics.block_gap
        });
        reaches(&mut below, place.anchor.within_px + needed)
    }

    /// Ids of `blocks` in `doc`. A block that is not in `doc` keeps its id.
    #[must_use]
    pub fn successors_of(&self, blocks: &HashSet<BlockId>, doc: &ConversationDocument) -> HashSet<BlockId> {
        let mut successors = Successors::new(&self.slots, doc);
        blocks
            .iter()
            .map(|id| {
                self.find_slot_index(*id)
                    .and_then(|old| successors.find(old))
                    .map_or(*id, |new| doc.blocks[new].id)
            })
            .collect()
    }

    /// Ids in `doc` of the messages at both ends of a selection. `None` when another document took
    /// the place of the one with the selected text. `holds_text` compares the text at the old ids.
    #[must_use]
    pub fn selection_successors(
        &self,
        ends: [BlockId; 2],
        doc: &ConversationDocument,
        holds_text: impl FnOnce() -> bool,
    ) -> Option<[BlockId; 2]> {
        let mut successors = Successors::new(&self.slots, doc);
        let found = ends.map(|id| {
            let new = successors.find(self.find_slot_index(id)?)?;
            Some(doc.blocks[new].id)
        });
        if let [Some(start), Some(end)] = found {
            return Some([start, end]);
        }
        let has_other_message =
            |(id, found): (&BlockId, &Option<BlockId>)| *found != Some(*id) && successors.block_index(*id).is_some();
        let stays = if ends.iter().zip(&found).any(has_other_message) {
            holds_text()
        } else {
            // The document can release a message and still be the same one. A page goes from the
            // old end, so the newest message answers this without a search through all the text.
            (0..self.slots.len()).rev().any(|old| successors.find(old).is_some())
        };
        stays.then_some(ends)
    }

    /// Whether the next document sync has other blocks.
    pub fn is_document_new(&self, doc: &ConversationDocument) -> bool {
        self.synced_revision != Some(doc.revision)
            || self.synced_history_generation != Some(self.staged_history.history_generation)
            || self.slots.len() != doc.blocks.len()
    }

    /// Whether the next document sync has another history generation.
    #[must_use]
    pub fn is_history_generation_new(&self) -> bool {
        self.synced_history_generation
            .is_some_and(|synced| synced != self.staged_history.history_generation)
    }

    /// Measured heights by content, for messages that get another id.
    pub(super) fn heights_by_content(&self) -> HashMap<u64, f32> {
        self.slots
            .iter()
            .filter(|slot| slot.measured && slot.height > 0.0)
            .map(|slot| (slot.content_hash, slot.height))
            .collect()
    }

    fn pixels_within(anchor: ScrollAnchor, mode: AnchorRestoreMode, height: f32) -> f32 {
        if mode == AnchorRestoreMode::Fraction && anchor.within_px >= 0.0 {
            anchor.within_fraction * height
        } else {
            anchor.within_px
        }
    }

    fn surviving_place(
        &self,
        anchor: ScrollAnchor,
        mode: AnchorRestoreMode,
        doc: &ConversationDocument,
        scroll_pad_top: f32,
    ) -> Option<Place> {
        let old = self.find_slot_index(anchor.block_id)?;
        let mut successors = Successors::new(&self.slots, doc);
        let same_block = |index: usize| Place {
            index,
            anchor: ScrollAnchor {
                block_id: doc.blocks[index].id,
                ..anchor
            },
            same_block: true,
        };
        if let Some(index) = successors.find(old) {
            return Some(same_block(index));
        }
        let within = Self::pixels_within(anchor, mode, self.slots[old].height);
        let beside = |slot: &BlockSlot, index: usize| {
            let within_px = within - (slot.y_start - self.slots[old].y_start);
            Place {
                index,
                anchor: ScrollAnchor {
                    block_id: doc.blocks[index].id,
                    within_px,
                    within_fraction: (within_px / slot.height.max(1.0)).clamp(0.0, 1.0),
                },
                same_block: false,
            }
        };
        let viewport_height = self.last_viewport_height.unwrap_or(0.0);
        let visible = self.visible_loaded_slot_range(self.scroll_offset_y, viewport_height, scroll_pad_top);
        let visible_end = visible.end.max(old + 1);
        let next_slots = |range: Range<usize>| {
            let first = range.start;
            let slots = self.slots.get(range).unwrap_or_default().iter();
            (first..).zip(slots).filter(|(_, slot)| slot.height > 0.0)
        };
        for (next, slot) in next_slots(old + 1..visible_end) {
            if let Some(index) = successors.find(next) {
                return Some(beside(slot, index));
            }
        }
        // Each visible message changed, for example one long reply that grows.
        for step in 1..=NEIGHBOUR_SEARCH.min(old) {
            if let Some(before) = successors.find(old - step) {
                let index = before + step;
                return (index < doc.blocks.len()).then(|| same_block(index));
            }
        }
        let last = self.slots.len().min(visible_end + NEIGHBOUR_SEARCH);
        for (next, slot) in next_slots(visible_end..last) {
            if let Some(index) = successors.find(next) {
                // Without a message for the last visible one, the text is gone.
                return (index > next - visible_end).then(|| beside(slot, index));
            }
        }
        None
    }
}
