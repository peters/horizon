use std::collections::HashMap;
use std::ops::Range;

use horizon_conversation::{BlockBody, BlockId, ConversationDocument};

use super::super::cache::{LayoutInputs, hash_block_body};
use super::super::style::ConversationMetrics;
use super::estimate::estimate_block_height;
use super::{BlockSlot, VirtualListState};

impl VirtualListState {
    /// Synchronize slot metadata with `doc`, reusing existing hashes and measured
    /// heights whenever `(revision, block_count, layout_inputs, hide_trailing_question)` are unchanged.
    pub fn sync_document(
        &mut self,
        doc: &ConversationDocument,
        layout_inputs: LayoutInputs,
        hide_trailing_question: bool,
        metrics: &ConversationMetrics,
    ) {
        let geometry_changed = self
            .last_layout_inputs
            .is_none_or(|prev| !prev.same_layout_context(&layout_inputs));
        let hide_changed = self.last_hide_trailing_question != hide_trailing_question;
        if !geometry_changed
            && !hide_changed
            && self.synced_revision == Some(doc.revision)
            && self.slots.len() == doc.blocks.len()
        {
            if self.offsets_dirty {
                self.recompute_offsets(metrics.block_gap);
            }
            return;
        }

        let prev_total = self.total_height;
        let prev_len = self.slots.len();
        let anchor_before_sync = if !self.follow_tail && !self.slots.is_empty() {
            let idx = self
                .slots
                .partition_point(|slot| slot.y_start + slot.height <= self.scroll_offset_y)
                .min(self.slots.len() - 1);
            let slot = self.slots[idx];
            let within = self.scroll_offset_y - slot.y_start;
            Some((slot.id, slot.y_start, within))
        } else {
            None
        };

        let tail_changed = self.rebuild_slots(doc, geometry_changed, hide_changed, hide_trailing_question, metrics);
        self.synced_revision = Some(doc.revision);
        self.last_layout_inputs = Some(layout_inputs);
        self.last_hide_trailing_question = hide_trailing_question;
        self.recompute_offsets(metrics.block_gap);

        let grew = self.slots.len() > prev_len || self.total_height > prev_total + 0.5 || tail_changed;
        if self.follow_tail && (grew || geometry_changed || hide_changed) {
            self.pending_scroll_to_bottom = true;
        } else if let Some((anchor_id, old_y_start, raw_within)) = anchor_before_sync {
            if let Some(slot) = self.find_slot(anchor_id) {
                if (slot.y_start - old_y_start).abs() > 0.5 || geometry_changed {
                    let within = if geometry_changed {
                        raw_within.clamp(0.0, slot.height)
                    } else {
                        raw_within
                    };
                    let target = (slot.y_start + within).max(0.0);
                    self.scroll_offset_y = target;
                    self.pending_scroll_offset = Some(target);
                }
            } else if !self.slots.is_empty() {
                // Anchored block was evicted from the top of the sliding parse window.
                self.scroll_offset_y = 0.0;
                self.pending_scroll_offset = Some(0.0);
            }
        }
    }

    fn find_slot(&self, block_id: BlockId) -> Option<BlockSlot> {
        if let Ok(idx) = self.slots.binary_search_by_key(&block_id, |slot| slot.id) {
            return Some(self.slots[idx]);
        }
        self.slots.iter().copied().find(|slot| slot.id == block_id)
    }

    fn rebuild_slots(
        &mut self,
        doc: &ConversationDocument,
        geometry_changed: bool,
        hide_changed: bool,
        hide_trailing_question: bool,
        metrics: &ConversationMetrics,
    ) -> bool {
        let use_sorted_merge = !geometry_changed && is_sorted_by_id(&self.slots) && is_blocks_sorted_by_id(&doc.blocks);
        let fallback_previous: Option<HashMap<BlockId, BlockSlot>> = if geometry_changed || use_sorted_merge {
            None
        } else {
            Some(self.slots.iter().copied().map(|slot| (slot.id, slot)).collect())
        };

        let mut next_slots = std::mem::take(&mut self.scratch_slots);
        next_slots.clear();
        next_slots.reserve(doc.blocks.len().saturating_sub(next_slots.capacity()));
        let mut prev_cursor = 0usize;
        let mut tail_changed = false;

        for (idx, block) in doc.blocks.iter().enumerate() {
            let content_hash = hash_block_body(&block.body);
            let hidden_trailing_question =
                hide_trailing_question && idx + 1 == doc.blocks.len() && matches!(block.body, BlockBody::Question(_));
            let prev_slot = if geometry_changed {
                None
            } else if use_sorted_merge {
                while prev_cursor < self.slots.len() && self.slots[prev_cursor].id < block.id {
                    prev_cursor += 1;
                }
                if prev_cursor < self.slots.len() && self.slots[prev_cursor].id == block.id {
                    let matched = self.slots[prev_cursor];
                    prev_cursor += 1;
                    Some(matched)
                } else {
                    None
                }
            } else {
                fallback_previous.as_ref().and_then(|map| map.get(&block.id).copied())
            };

            if hidden_trailing_question {
                next_slots.push(BlockSlot {
                    id: block.id,
                    content_hash,
                    y_start: 0.0,
                    height: 0.0,
                    measured: true,
                });
            } else if let Some(prev) = prev_slot
                && prev.content_hash == content_hash
                && (!hide_changed || prev.height > 0.0)
            {
                next_slots.push(prev);
            } else {
                let height = estimate_block_height(&block.body, metrics);
                if idx + 1 >= doc.blocks.len() {
                    tail_changed = true;
                }
                next_slots.push(BlockSlot {
                    id: block.id,
                    content_hash,
                    y_start: 0.0,
                    height,
                    measured: false,
                });
            }
        }

        self.scratch_slots = std::mem::replace(&mut self.slots, next_slots);
        tail_changed
    }

    /// Compute the half-open index range of blocks intersecting `[min_y - overscan, max_y + overscan]`.
    #[must_use]
    pub fn visible_range(&self, viewport_min_y: f32, viewport_max_y: f32, overscan: f32) -> Range<usize> {
        if self.slots.is_empty() {
            return 0..0;
        }
        let search_min = (viewport_min_y - overscan).max(0.0);
        let search_max = (viewport_max_y + overscan).max(search_min);

        let first = self
            .slots
            .partition_point(|slot| slot.y_start + slot.height < search_min);
        let end = self.slots.partition_point(|slot| slot.y_start <= search_max);

        let clamped_first = first.min(self.slots.len());
        let clamped_end = end.clamp(clamped_first, self.slots.len());
        clamped_first..clamped_end
    }

    /// Record the actual rendered height of block `index`.
    ///
    /// Returns the height delta if the block sits above `viewport_min_y`, so the
    /// caller can compensate the scroll offset to prevent content jumping.
    pub fn record_measured_height(&mut self, index: usize, measured_height: f32, viewport_min_y: f32) -> f32 {
        let Some(slot) = self.slots.get_mut(index) else {
            return 0.0;
        };
        let sanitized = measured_height.max(1.0);
        let old_height = slot.height;
        let delta = sanitized - old_height;
        let was_measured = slot.measured;
        slot.measured = true;

        // Replace heuristic estimates with exact first-pass measurements so
        // sub-0.5 pt per-block errors cannot accumulate across visible rows
        // into a permanent scroll-target mismatch.
        let deadband = if was_measured { 0.5 } else { 0.0 };
        if delta.abs() <= deadband {
            return 0.0;
        }

        let above_viewport = slot.y_start + old_height <= viewport_min_y + 1.0;
        slot.height = sanitized;
        self.offsets_dirty = true;

        if above_viewport { delta } else { 0.0 }
    }

    /// Recompute cumulative `y_start` offsets if any block height changed.
    pub fn flush_offsets(&mut self, block_gap: f32) {
        if self.offsets_dirty {
            let prev_total = self.total_height;
            self.recompute_offsets(block_gap);
            if self.follow_tail && self.total_height > prev_total + 0.5 {
                self.pending_scroll_to_bottom = true;
            }
        }
    }

    fn recompute_offsets(&mut self, block_gap: f32) {
        let mut y = 0.0_f32;
        for (idx, slot) in self.slots.iter_mut().enumerate() {
            if idx > 0 && slot.height > 0.0 {
                y += block_gap;
            }
            slot.y_start = y;
            y += slot.height;
        }
        self.total_height = y;
        self.offsets_dirty = false;
    }
}

fn is_sorted_by_id(slots: &[BlockSlot]) -> bool {
    slots.windows(2).all(|w| w[0].id <= w[1].id)
}

fn is_blocks_sorted_by_id(blocks: &[horizon_conversation::Block]) -> bool {
    blocks.windows(2).all(|w| w[0].id <= w[1].id)
}
