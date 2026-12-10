//! Virtualized vertical block layout with prefix-sum offsets, scroll stability,
//! and follow-the-tail tracking.

use std::collections::HashMap;
use std::ops::Range;

use horizon_conversation::{BlockBody, BlockId, ConversationDocument, Node};

use super::cache::{LayoutInputs, hash_block_body};
use super::style::ConversationMetrics;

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

/// Fast, zero-allocation height heuristic for blocks not yet scrolled into view.
fn estimate_block_height(body: &BlockBody, metrics: &ConversationMetrics) -> f32 {
    match body {
        BlockBody::Person(nodes) => {
            (estimate_nodes_height(nodes, metrics) + 24.0 * metrics.zoom).max(44.0 * metrics.zoom)
        }
        BlockBody::Agent(nodes) => estimate_nodes_height(nodes, metrics).max(metrics.body_line_height),
        BlockBody::ToolRun(_) => metrics.tool_summary_height,
        BlockBody::Question(q) => {
            let header = 42.0 * metrics.zoom;
            #[allow(clippy::cast_precision_loss)]
            let opts = (q.options.len() as f32) * (metrics.question_option_min_height + 8.0 * metrics.zoom);
            header + opts
        }
        BlockBody::Divider(_) => (metrics.body_line_height + 6.0 * metrics.zoom).max(20.0 * metrics.zoom),
    }
}

fn estimate_nodes_height(nodes: &[Node], metrics: &ConversationMetrics) -> f32 {
    let mut total = 0.0_f32;
    for (idx, node) in nodes.iter().enumerate() {
        if idx > 0 {
            total += metrics.node_gap;
        }
        total += match node {
            Node::Paragraph(inlines) => {
                let chars: usize = inlines.iter().map(|i| i.text.len()).sum();
                let lines = (chars / 80).clamp(1, 24);
                #[allow(clippy::cast_precision_loss)]
                {
                    (lines as f32) * metrics.body_line_height
                }
            }
            Node::Heading { .. } => metrics.body_size * 1.6,
            Node::List { items, .. } => {
                #[allow(clippy::cast_precision_loss)]
                {
                    (items.len().max(1) as f32) * (metrics.body_line_height + metrics.list_item_gap)
                }
            }
            Node::Quote(children) => estimate_nodes_height(children, metrics).max(metrics.body_line_height),
            Node::Code { text, .. } => {
                let lines = text.lines().count().clamp(1, 40);
                #[allow(clippy::cast_precision_loss)]
                {
                    metrics.code_header_height + 20.0 * metrics.zoom + (lines as f32) * metrics.code_line_height
                }
            }
            Node::Table { rows, .. } => {
                #[allow(clippy::cast_precision_loss)]
                {
                    ((rows.len() + 1).min(40) as f32) * (metrics.table_text_size * 1.4 + metrics.table_cell_pad_y * 2.0)
                }
            }
            Node::Embed(embed) => {
                metrics.embed_placeholder_height(embed.width, embed.height, metrics.max_column_width)
                    + 28.0 * metrics.zoom
            }
        };
    }
    total
}
