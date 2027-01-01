use std::collections::HashMap;
use std::ops::Range;

use horizon_conversation::{AssetRef, BlockBody, BlockId, ConversationDocument};

use super::super::cache::{LayoutInputs, hash_block_body_meta};
use super::super::divider::newest_clear_index;
use super::super::style::ConversationMetrics;
use super::estimate::{estimate_block_height, height_after_change};
use super::{AnchorRestoreMode, BlockSlot, ScrollAnchor, ScrollPin, VirtualListState};

/// Height delta threshold (in logical points) below which an already-measured
/// slot ignores floating-point jitter. Unmeasured slots always accept their
/// exact first measurement (`0.0` deadband).
const MEASURED_HEIGHT_EPSILON: f32 = 0.01;

impl VirtualListState {
    /// The pin that keeps the reading position across the next synchronization.
    fn pin_before_sync(&mut self, geometry_changed: bool, scroll_pad_top: f32) -> Option<ScrollPin> {
        if self.follow_tail || self.slots.is_empty() || self.scroll_anim.places_view() {
            return None;
        }
        let pin = match self.active_pin {
            Some(ScrollPin::Anchor { anchor, mode }) if geometry_changed => {
                let (anchor, mode) = self.layout_anchor_for_pin(anchor, mode, scroll_pad_top);
                ScrollPin::Anchor { anchor, mode }
            }
            Some(pin) => pin,
            None => ScrollPin::Anchor {
                anchor: if geometry_changed {
                    self.capture_layout_anchor(scroll_pad_top)?
                } else {
                    self.capture_anchor(scroll_pad_top)
                        .or_else(|| self.anchor_below_view(scroll_pad_top))?
                },
                mode: AnchorRestoreMode::ExactPx,
            },
        };
        Some(match pin {
            ScrollPin::Anchor { anchor, .. } if geometry_changed => ScrollPin::Anchor {
                anchor,
                mode: AnchorRestoreMode::Fraction,
            },
            pin => pin,
        })
    }

    /// The first loaded message, for a view that shows only the space of the
    /// history that is not loaded.
    ///
    /// A wheel movement can take a short live tail out of the view before the
    /// first older page arrives. The distance to the tail is then the reading
    /// position. A place from the scroll bar is a part of the whole history, and
    /// the top edge is its start, so both keep their offset.
    fn anchor_below_view(&self, scroll_pad_top: f32) -> Option<ScrollAnchor> {
        if !self.placed_by_wheel || self.scroll_offset_y <= 0.5 {
            return None;
        }
        let first = self.slots.iter().find(|slot| slot.height > 0.0)?;
        let anchor = self.anchor_for_slot(first, self.scroll_offset_y, scroll_pad_top);
        (anchor.within_px < 0.0).then_some(anchor)
    }

    /// Synchronize slot metadata with `doc` and the staged paged-history extent,
    /// reusing existing hashes and measured heights whenever `(revision,
    /// history_generation, block_count, layout_inputs, hide_trailing_question,
    /// history_extent)` are unchanged.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn sync_document(
        &mut self,
        doc: &ConversationDocument,
        layout_inputs: LayoutInputs,
        hide_trailing_question: bool,
        metrics: &ConversationMetrics,
    ) {
        self.sync_document_with_embed_sizes(doc, layout_inputs, hide_trailing_question, metrics, |_| None);
    }

    /// Synchronize slot metadata with `doc` and the staged paged-history extent,
    /// consulting `known_image_size` for cached picture dimensions so unmeasured
    /// image slots estimate to the exact painted height at the actual column
    /// width from `layout_inputs`.
    pub fn sync_document_with_embed_sizes(
        &mut self,
        doc: &ConversationDocument,
        layout_inputs: LayoutInputs,
        hide_trailing_question: bool,
        metrics: &ConversationMetrics,
        known_image_size: impl Fn(&AssetRef) -> Option<[u32; 2]>,
    ) {
        let staged = self.staged_history;
        let geometry_changed = self
            .last_layout_inputs
            .is_none_or(|prev| !prev.same_layout_context(&layout_inputs));
        let hide_changed = self.last_hide_trailing_question != hide_trailing_question;
        let doc_changed = self.is_document_new(doc);
        let history_extent_changed = self.synced_history.loaded_rows != staged.loaded_rows
            || self.synced_history.effective_unloaded_rows() != staged.effective_unloaded_rows()
            || !self.scrollbar_estimate.matches_layout(layout_inputs);

        if !geometry_changed && !hide_changed && !doc_changed && !history_extent_changed {
            self.synced_history = staged;
            if self.offsets_dirty {
                self.recompute_offsets(metrics.block_gap);
            }
            return;
        }

        let prev_total = self.total_height();
        let prev_len = self.slots.len();
        let prev_scroll_pad_top = if self.last_layout_inputs.is_some() {
            self.last_scroll_pad_top
        } else {
            metrics.scroll_pad_top
        };
        let mut pin_before_sync = self.pin_before_sync(geometry_changed, prev_scroll_pad_top);
        if doc_changed {
            pin_before_sync = pin_before_sync.map(|pin| self.surviving_pin(pin, doc, prev_scroll_pad_top));
        }
        let tail_place = if geometry_changed {
            None
        } else {
            self.surviving_tail_place(doc, prev_scroll_pad_top)
        };
        self.set_tail_place(tail_place);
        let raw_width = f32::from_bits(layout_inputs.wrap_width_bits);
        let column_width = if raw_width.is_finite() && raw_width > 0.0 {
            raw_width
        } else {
            metrics.column_width
        };
        let tail_changed = if geometry_changed || hide_changed || doc_changed {
            let changed = self.rebuild_slots(
                doc,
                column_width,
                geometry_changed,
                hide_changed,
                hide_trailing_question,
                metrics,
                &known_image_size,
            );
            self.recompute_offsets(metrics.block_gap);
            changed
        } else {
            if self.offsets_dirty {
                self.recompute_offsets(metrics.block_gap);
            }
            false
        };

        self.scrollbar_estimate.update(
            layout_inputs,
            self.loaded_height,
            staged.loaded_rows,
            staged.effective_unloaded_rows(),
        );
        if doc_changed {
            self.newest_clear = newest_clear_index(&doc.blocks);
        }
        self.synced_revision = Some(doc.revision);
        self.synced_history_generation = Some(staged.history_generation);
        self.synced_history = staged;
        self.last_layout_inputs = Some(layout_inputs);
        self.last_scroll_pad_top = metrics.scroll_pad_top;
        self.last_hide_trailing_question = hide_trailing_question;

        if geometry_changed && self.scroll_anim.is_running() {
            self.scroll_anim.on_layout_context_changed();
        }
        let changed_extent =
            self.slots.len() != prev_len || (self.total_height() - prev_total).abs() > MEASURED_HEIGHT_EPSILON;
        if self.follow_tail {
            if changed_extent || tail_changed || geometry_changed || hide_changed {
                self.pending_scroll_to_bottom = true;
            }
        } else if let Some(pin) = pin_before_sync {
            self.apply_pin_after_sync(pin, geometry_changed, metrics.scroll_pad_top);
        }
    }

    fn apply_pin_after_sync(&mut self, pin: ScrollPin, geometry_changed: bool, scroll_pad_top: f32) {
        let fallback_top = if self.top_reserve_height() > 0.0 {
            #[allow(clippy::cast_possible_truncation)]
            {
                self.loaded_origin_y(scroll_pad_top) as f32
            }
        } else {
            0.0
        };
        match pin {
            ScrollPin::Block { block_id, align } => {
                if self.find_slot(block_id).is_some() {
                    self.active_pin = Some(ScrollPin::Block { block_id, align });
                } else {
                    self.active_pin = None;
                    if !self.slots.is_empty() {
                        self.scroll_offset_y = fallback_top;
                        self.pending_scroll_offset = Some(fallback_top);
                    }
                }
            }
            ScrollPin::Anchor { anchor, mode } => {
                if self.find_slot(anchor.block_id).is_some() {
                    let target = self.restore_anchor(anchor, scroll_pad_top, mode);
                    self.active_pin = Some(ScrollPin::Anchor { anchor, mode });
                    if (target - self.scroll_offset_y).abs() > MEASURED_HEIGHT_EPSILON || geometry_changed {
                        self.scroll_offset_y = target;
                        self.pending_scroll_offset = Some(target);
                    }
                } else {
                    // Anchored block was evicted from the loaded window.
                    self.release_reading_row();
                    self.active_pin = None;
                    if !self.slots.is_empty() {
                        self.scroll_offset_y = fallback_top;
                        self.pending_scroll_offset = Some(fallback_top);
                    }
                }
            }
        }
    }

    /// Invalidate tool-run slots when `expand_tool_runs_by_default` changes so
    /// pre-measurement measures their new expanded or collapsed heights in the same frame.
    pub fn sync_expand_tool_runs_by_default(&mut self, doc: &ConversationDocument, expand: bool, scroll_pad_top: f32) {
        if self.last_expand_tool_runs_by_default == expand {
            return;
        }
        self.last_expand_tool_runs_by_default = expand;
        let mut any_tool = false;
        for (slot, block) in self.slots.iter_mut().zip(doc.blocks.iter()) {
            if matches!(block.body, BlockBody::ToolRun(_)) {
                slot.measured = false;
                any_tool = true;
            }
        }
        if !any_tool {
            return;
        }
        if self.follow_tail {
            self.pending_scroll_to_bottom = true;
        } else if self.active_pin.is_none()
            && let Some(anchor) = self.capture_anchor(scroll_pad_top)
        {
            self.active_pin = Some(ScrollPin::Anchor {
                anchor,
                mode: AnchorRestoreMode::ExactPx,
            });
        }
    }

    /// Mark one block slot unmeasured (for example after a tool-run toggle) so
    /// the next render pre-measures it and preserves the anchor in the same frame.
    pub fn invalidate_block_height(&mut self, block_id: BlockId, scroll_pad_top: f32) {
        let Some(idx) = self.find_slot_index(block_id) else {
            return;
        };
        if !self.follow_tail
            && self.active_pin.is_none()
            && let Some(anchor) = self.capture_anchor(scroll_pad_top)
        {
            self.active_pin = Some(ScrollPin::Anchor {
                anchor,
                mode: AnchorRestoreMode::ExactPx,
            });
        }
        self.slots[idx].measured = false;
        if self.follow_tail {
            self.pending_scroll_to_bottom = true;
        }
    }

    /// Mark every non-hidden slot unmeasured after a font-atlas reset while
    /// pinning the anchor of a layout change in fraction mode.
    pub fn invalidate_all_measured(&mut self, scroll_pad_top: f32) {
        if self.slots.is_empty() {
            return;
        }
        if self.follow_tail {
            self.pending_scroll_to_bottom = true;
        } else if self.scroll_anim.is_running() {
            self.scroll_anim.on_layout_context_changed();
        } else {
            let pin = match self.active_pin {
                Some(ScrollPin::Block { block_id, align }) => Some(ScrollPin::Block { block_id, align }),
                Some(ScrollPin::Anchor { anchor, .. }) => Some(ScrollPin::Anchor {
                    anchor,
                    mode: AnchorRestoreMode::Fraction,
                }),
                None => self
                    .capture_layout_anchor(scroll_pad_top)
                    .map(|anchor| ScrollPin::Anchor {
                        anchor,
                        mode: AnchorRestoreMode::Fraction,
                    }),
            };
            self.active_pin = pin;
        }
        for slot in &mut self.slots {
            if slot.height > 0.0 {
                slot.measured = false;
            }
        }
    }

    #[must_use]
    pub fn find_slot(&self, block_id: BlockId) -> Option<BlockSlot> {
        self.find_slot_index(block_id).map(|idx| self.slots[idx])
    }

    #[must_use]
    pub fn find_slot_index(&self, block_id: BlockId) -> Option<usize> {
        if let Ok(idx) = self.slots.binary_search_by_key(&block_id, |slot| slot.id) {
            return Some(idx);
        }
        self.slots.iter().position(|slot| slot.id == block_id)
    }

    #[allow(clippy::too_many_arguments)]
    fn rebuild_slots(
        &mut self,
        doc: &ConversationDocument,
        column_width: f32,
        geometry_changed: bool,
        hide_changed: bool,
        hide_trailing_question: bool,
        metrics: &ConversationMetrics,
        known_image_size: &impl Fn(&AssetRef) -> Option<[u32; 2]>,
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
        // The same messages can come back with other ids.
        let known_heights = if !geometry_changed && self.is_history_generation_new() {
            self.heights_by_content()
        } else {
            HashMap::new()
        };

        // A reflow invalidates heights, but the same document still has the same block bodies.
        let same_document = !self.is_document_new(doc);
        for (idx, block) in doc.blocks.iter().enumerate() {
            let (content_hash, has_embed) = if same_document {
                let slot = &self.slots[idx];
                (slot.content_hash, slot.has_embed)
            } else {
                hash_block_body_meta(&block.body)
            };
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
                    estimate: 0.0,
                    has_embed: false,
                    embed_height_sum: 0.0,
                });
            } else if let Some(prev) = prev_slot
                && prev.content_hash == content_hash
                && (!hide_changed || prev.height > 0.0)
            {
                next_slots.push(BlockSlot { has_embed, ..prev });
            } else {
                let estimate = estimate_block_height(&block.body, column_width, metrics, known_image_size);
                let height = known_heights
                    .get(&content_hash)
                    .copied()
                    .unwrap_or_else(|| height_after_change(prev_slot.as_ref(), estimate));
                if idx + 1 >= doc.blocks.len() {
                    tail_changed = true;
                }
                next_slots.push(BlockSlot {
                    id: block.id,
                    content_hash,
                    y_start: 0.0,
                    height,
                    measured: false,
                    estimate,
                    has_embed,
                    embed_height_sum: 0.0,
                });
            }
        }

        self.scratch_slots = std::mem::replace(&mut self.slots, next_slots);
        tail_changed
    }

    /// Compute the half-open index range of blocks intersecting `[min_y - overscan, max_y + overscan]`.
    #[must_use]
    pub fn visible_range(&self, viewport_min_y: f32, viewport_max_y: f32, overscan: f32) -> Range<usize> {
        if self.slots.is_empty() || viewport_max_y + overscan < 0.0 {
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

    /// Record an offscreen pre-measured block height and embed height fingerprint.
    ///
    /// Returns `true` when the slot's height changed and offsets must be flushed.
    pub fn record_premeasured_height(&mut self, index: usize, measured_height: f32, embed_height_sum: f32) -> bool {
        let Some(slot) = self.slots.get_mut(index) else {
            return false;
        };
        slot.embed_height_sum = embed_height_sum;
        self.record_slot_height(index, measured_height)
    }

    /// Record the actual rendered height of block `index`.
    ///
    /// A block that holds only pictures that are not found has no height. Each other block is at
    /// least 1 pt high.
    ///
    /// Returns `true` when the slot's height changed beyond the floating-point
    /// epsilon and cumulative offsets must be recomputed.
    pub fn record_slot_height(&mut self, index: usize, measured_height: f32) -> bool {
        let Some(slot) = self.slots.get_mut(index) else {
            return false;
        };
        let sanitized = if slot.has_embed && measured_height <= 0.0 {
            0.0
        } else {
            measured_height.max(1.0)
        };
        let old_height = slot.height;
        let delta = sanitized - old_height;
        let was_measured = slot.measured;
        slot.measured = true;

        // Replace heuristic estimates with exact first-pass measurements so
        // sub-pixel errors cannot accumulate across visible rows.
        let deadband = if was_measured { MEASURED_HEIGHT_EPSILON } else { 0.0 };
        if delta.abs() <= deadband {
            return false;
        }

        slot.height = sanitized;
        self.offsets_dirty = true;
        true
    }

    /// Record the actual rendered height of block `index`, returning the height
    /// delta if the block sits above `viewport_min_y`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn record_measured_height(&mut self, index: usize, measured_height: f32, viewport_min_y: f32) -> f32 {
        let Some(slot) = self.slots.get(index).copied() else {
            return 0.0;
        };
        let old_height = slot.height;
        let above_viewport = slot.y_start + old_height <= viewport_min_y + 1.0;
        if !self.record_slot_height(index, measured_height) {
            return 0.0;
        }
        let delta = self.slots[index].height - old_height;
        if above_viewport { delta } else { 0.0 }
    }

    /// Recompute cumulative `y_start` offsets if any block height changed.
    pub fn flush_offsets(&mut self, block_gap: f32) {
        if self.offsets_dirty {
            let prev_loaded = self.loaded_height;
            self.recompute_offsets(block_gap);
            if self.follow_tail && (self.loaded_height - prev_loaded).abs() > MEASURED_HEIGHT_EPSILON {
                self.pending_scroll_to_bottom = true;
            }
        }
    }

    fn recompute_offsets(&mut self, block_gap: f32) {
        // Accumulate prefix sums in `f64` so 24,000-line high-zoom transcripts
        // do not drift from repeated `f32` rounding errors.
        let mut y = 0.0_f64;
        let gap = f64::from(block_gap);
        let mut has_prev_visible = false;
        for slot in &mut self.slots {
            if slot.height > 0.0 {
                if has_prev_visible {
                    y += gap;
                }
                #[allow(clippy::cast_possible_truncation)]
                {
                    slot.y_start = y as f32;
                }
                y += f64::from(slot.height);
                has_prev_visible = true;
            } else {
                #[allow(clippy::cast_possible_truncation)]
                {
                    slot.y_start = y as f32;
                }
            }
        }
        #[allow(clippy::cast_possible_truncation)]
        {
            self.loaded_height = y as f32;
        }
        self.offsets_dirty = false;
    }
}

fn is_sorted_by_id(slots: &[BlockSlot]) -> bool {
    slots.windows(2).all(|w| w[0].id <= w[1].id)
}

fn is_blocks_sorted_by_id(blocks: &[horizon_conversation::Block]) -> bool {
    blocks.windows(2).all(|w| w[0].id <= w[1].id)
}
