//! Pure paged history parsing, turn-boundary joining, and window-based eviction
//! for long conversations that exceed [`ReaderLimits::MAX_PARSED_LINES`].
//!
//! This module does no I/O, spawns no threads, and has no UI or core
//! dependencies.
//!
//! # Invariant
//!
//! For every page size (`>= 1`) and every history within
//! [`ReaderLimits::MAX_PARSED_LINES`], the document joined from pages equals a
//! one-shot [`super::build`] of the same lines: every block appears once, in
//! order, with the exact same [`BlockId`] (`BlockId` is the absolute terminal
//! log line where the block starts and is never renumbered), and with the same
//! `has_conversation_form`, `status`, `permission_prompt`, and
//! `agent_sent_files`. Only the tail supplies `queued_previews`.
//!
//! The invariant holds by construction:
//! 1. Each older page is aligned to a `BlockBody::Person` turn boundary
//!    `join_before_line` and parsed with that boundary line appended as a
//!    trailing sentinel so tail-trimming never strips the end of the preceding
//!    turn.
//! 2. [`check_page_join`] verifies every seam against [`crate::reader::ReaderStability`]
//!    (tail look-back windows, open code fences, sentinel parity, `/clear` and
//!    `/compact` session boundaries, Claude Code Ink redraw deduplication
//!    fingerprints, whole-window ANSI layout properties, boxed-format sidebar
//!    or band context, and document embed budgets).
//! 3. When [`check_page_join`] reports a [`ReparseReason`],
//!    [`build_paged_document`] reparses across that unsafe seam (bounded by
//!    [`ReaderLimits::MAX_PARSED_LINES`]) rather than approximating.
//!
//! # Memory Bound (Window Rule)
//!
//! Memory is bounded by a page-window rule ([`select_pages_to_release`]) over
//! loaded page ranges and a caller-supplied keep-range, rather than by draining
//! the oldest blocks above a block cap. Far pages may be released on either
//! side of the keep-range; pages overlapping the keep-range and the live tail
//! page are never released by this layer.
//!
//! The default page sizing constants ([`CONVERSATION_HISTORY_PAGE_LINES`] = 512,
//! [`MAX_LOADED_HISTORY_PAGES`] = 16) are provisional defaults pending owner
//! confirmation.
//!
//! # Stated Limits
//!
//! - A single turn longer than the requested page size expands the page up to
//!   [`MAX_HISTORY_PAGE_LINES`] (`ReaderLimits::MAX_PARSED_LINES - 1`, leaving
//!   one line for the trailing sentinel). Beyond that bound, the page is split
//!   at a line boundary and marked with [`HistoryPage::truncated_turn`].
//! - Any history longer than [`ReaderLimits::MAX_PARSED_LINES`] can never be
//!   passed in full to a single reader pass; if a cross-edge reparse would
//!   exceed that bound, the page stops expanding at the bound and marks
//!   [`HistoryPage::truncated_turn`].

mod join;
mod page;
mod stability;
mod window;

pub use join::{build_paged_document, build_paged_history};
pub use page::{
    HistoryPage, evict_blocks_before, first_turn_boundary_line, parse_older_history_page, parse_tail_history_page,
};
pub use stability::{ReparseReason, check_page_join};
pub use window::{LineRange, PageWindowEntry, select_pages_to_release};

use std::collections::{HashSet, VecDeque};

use crate::model::{AgentKind, AssetRef, Block, BlockId, ConversationDocument, DocumentLimits};
use crate::reader::{ReaderLimits, TerminalLines};

/// Provisional default number of logical terminal lines requested per older
/// history page (plan D4; owner has not yet confirmed final values).
pub const CONVERSATION_HISTORY_PAGE_LINES: usize = 512;

/// Provisional maximum number of older history pages retained in the loaded
/// window at one time, excluding the live tail page (plan D4; owner has not
/// yet confirmed final values).
pub const MAX_LOADED_HISTORY_PAGES: usize = 16;

/// Maximum number of logical terminal lines parsed in a single expanded older
/// page (for a turn longer than [`CONVERSATION_HISTORY_PAGE_LINES`] or a
/// bounded cross-edge reparse). Reserves one line for the trailing boundary
/// sentinel inside [`ReaderLimits::MAX_PARSED_LINES`].
pub const MAX_HISTORY_PAGE_LINES: usize = ReaderLimits::MAX_PARSED_LINES - 1;

const CONVERSATION_CLEARED_LABEL: &str = "Conversation cleared";

/// Multi-page conversation document holding older pages in ascending line order
/// plus the live tail page.
///
/// Inserting one new older page updates only the inserted page and its
/// immediate neighbor without cloning already-loaded pages.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PagedDocument {
    older_pages: VecDeque<HistoryPage>,
    tail: Option<HistoryPage>,
    clear_floor_line: Option<u64>,
    revision: u64,
    total_blocks: usize,
    cross_edge_reparses: usize,
}

impl PagedDocument {
    /// Construct an empty paged document.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            older_pages: VecDeque::new(),
            tail: None,
            clear_floor_line: None,
            revision: 0,
            total_blocks: 0,
            cross_edge_reparses: 0,
        }
    }

    /// Construct a paged document seeded with one live tail page.
    #[must_use]
    pub fn from_tail(tail: HistoryPage) -> Self {
        let total_blocks = tail.blocks().len();
        let revision = tail.doc.revision.max(1);
        let clear_floor_line = tail.clear_divider_line();
        Self {
            older_pages: VecDeque::new(),
            tail: Some(tail),
            clear_floor_line,
            revision,
            total_blocks,
            cross_edge_reparses: 0,
        }
    }

    pub(crate) fn from_assembled(
        older_pages: VecDeque<HistoryPage>,
        tail: Option<HistoryPage>,
        revision: u64,
        total_blocks: usize,
        cross_edge_reparses: usize,
    ) -> Self {
        let clear_floor_line = tail
            .as_ref()
            .and_then(HistoryPage::clear_divider_line)
            .or_else(|| older_pages.iter().rev().find_map(HistoryPage::clear_divider_line));
        Self {
            older_pages,
            tail,
            clear_floor_line,
            revision,
            total_blocks,
            cross_edge_reparses,
        }
    }

    /// Parse `tail_lines` as the live tail page of a fresh [`PagedDocument`].
    #[must_use]
    pub fn parse_tail(kind: AgentKind, tail_lines: &TerminalLines) -> Self {
        Self::from_tail(parse_tail_history_page(kind, tail_lines))
    }

    /// Loaded older pages in strictly ascending line order (excluding the tail).
    #[must_use]
    pub const fn older_pages(&self) -> &VecDeque<HistoryPage> {
        &self.older_pages
    }

    /// Live tail page, if any.
    #[must_use]
    pub const fn tail(&self) -> Option<&HistoryPage> {
        self.tail.as_ref()
    }

    /// Number of loaded older pages (excluding the live tail page).
    #[must_use]
    pub fn older_page_count(&self) -> usize {
        self.older_pages.len()
    }

    /// Reserve page-slot capacity for `additional` older pages.
    pub fn reserve_older_pages(&mut self, additional: usize) {
        self.older_pages.reserve(additional);
    }

    /// Total number of blocks across all loaded pages.
    #[must_use]
    pub const fn total_block_count(&self) -> usize {
        self.total_blocks
    }

    /// Monotonic document revision bumped on structural or tail changes.
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Number of bounded cross-edge reparses performed when constructing this
    /// document.
    #[must_use]
    pub const fn cross_edge_reparses(&self) -> usize {
        self.cross_edge_reparses
    }

    /// Window descriptors of every loaded page in ascending line order.
    #[must_use]
    pub fn page_ranges(&self) -> Vec<PageWindowEntry> {
        let mut out = Vec::with_capacity(self.older_pages.len() + usize::from(self.tail.is_some()));
        for page in &self.older_pages {
            out.push(page.window_entry());
        }
        if let Some(tail) = &self.tail {
            out.push(tail.window_entry());
        }
        out
    }

    /// Iterate over every loaded [`Block`] in strictly ascending [`BlockId`]
    /// order without cloning or flattening into a new vector.
    pub fn blocks_iter(&self) -> impl Iterator<Item = &Block> {
        self.older_pages
            .iter()
            .flat_map(|page| page.doc.blocks.iter())
            .chain(self.tail.iter().flat_map(|tail| tail.doc.blocks.iter()))
    }

    /// Insert one older [`HistoryPage`] at its sorted line position without
    /// cloning any existing loaded pages.
    ///
    /// Refuses insertion when any loaded page at or after the insert position
    /// (older page or live tail) holds a `Conversation cleared` divider, or
    /// when a previously observed clear divider at or after `page.range.start_line`
    /// blocks pre-clear lines (for example after `enforce_window` released the
    /// divider page or `evict_before_line` crossed it).
    ///
    /// Guarantees disjoint ascending ranges and unique ascending [`BlockId`]s
    /// by trimming only overlapping edges on the inserted page or its immediate
    /// neighbor. The right neighbor gives its first lines to the inserted page
    /// when that page ends at the start of one of its blocks, or above all of
    /// them: the right neighbor does not show the rows of a block that starts
    /// above it. Never drains the oldest blocks above a block cap.
    pub fn insert_older_page(&mut self, mut page: HistoryPage) -> bool {
        page.mark_as_older();
        if self.tail.as_ref().is_some_and(HistoryPage::has_clear_divider) {
            return false;
        }

        let mut insert_idx = self
            .older_pages
            .partition_point(|existing| existing.range.start_line < page.range.start_line);

        if self.clear_floor_line.is_some()
            && self
                .older_pages
                .iter()
                .skip(insert_idx)
                .any(HistoryPage::has_clear_divider)
        {
            return false;
        }
        if self.page_blocked_by_clear_floor(&page) {
            return false;
        }

        let trim_right_at = {
            let right_neighbor = if insert_idx < self.older_pages.len() {
                Some(&self.older_pages[insert_idx])
            } else {
                self.tail.as_ref()
            };
            if let Some(right) = right_neighbor
                && page.range.end_line > right.range.start_line
            {
                if page.range.start_line <= right.range.start_line && right.can_start_at(page.range.end_line) {
                    Some(page.range.end_line)
                } else {
                    page.trim_blocks_at_or_after(right.range.start_line);
                    if self.page_blocked_by_clear_floor(&page) {
                        return false;
                    }
                    None
                }
            } else {
                None
            }
        };

        let max_left_clear = if self.clear_floor_line.is_some() {
            self.older_pages
                .iter()
                .take(insert_idx)
                .filter_map(HistoryPage::clear_divider_line)
                .max()
        } else {
            None
        };
        let clears_older = insert_idx > 0
            && page
                .clear_divider_line()
                .is_some_and(|line| max_left_clear.is_none_or(|left_line| line > left_line));

        if !clears_older && insert_idx > 0 {
            let left_end = self.older_pages[insert_idx - 1].range.end_line;
            if page.range.start_line < left_end {
                page.trim_blocks_before(left_end);
            }
        }

        if page.range.is_empty() && page.blocks().is_empty() {
            return false;
        }

        if let Some(cut_line) = trim_right_at {
            if insert_idx < self.older_pages.len() {
                let right = &mut self.older_pages[insert_idx];
                let before = right.blocks().len();
                right.trim_blocks_before(cut_line);
                self.total_blocks = self.total_blocks.saturating_sub(before - right.blocks().len());
            } else if let Some(tail) = self.tail.as_mut() {
                let before = tail.blocks().len();
                tail.trim_blocks_before(cut_line);
                self.total_blocks = self.total_blocks.saturating_sub(before - tail.blocks().len());
            }
        }

        if clears_older {
            for dropped in self.older_pages.drain(..insert_idx) {
                self.total_blocks = self.total_blocks.saturating_sub(dropped.blocks().len());
            }
            insert_idx = 0;
        }

        if let Some(clear_line) = page.clear_divider_line() {
            self.clear_floor_line = Some(self.clear_floor_line.map_or(clear_line, |cur| cur.max(clear_line)));
        }

        self.total_blocks = self.total_blocks.saturating_add(page.blocks().len());
        if insert_idx == 0 {
            self.older_pages.push_front(page);
        } else if insert_idx == self.older_pages.len() {
            self.older_pages.push_back(page);
        } else {
            self.older_pages.insert(insert_idx, page);
        }
        self.revision = self.revision.saturating_add(1);
        true
    }

    fn page_blocked_by_clear_floor(&self, page: &HistoryPage) -> bool {
        let Some(floor) = self.clear_floor_line else {
            return false;
        };
        page.range.start_line <= floor && page.clear_divider_line() < Some(floor)
    }

    /// Replace the live tail page.
    ///
    /// When `tail` starts a new cleared session (`has_clear_divider`) or its
    /// range ends before existing older pages (history shrank or reset), stale
    /// older pages are dropped.
    pub fn replace_tail(&mut self, mut tail: HistoryPage) -> bool {
        tail.mark_as_tail();
        let tail_shrank = self
            .tail
            .as_ref()
            .is_some_and(|prev| tail.range.end_line < prev.range.end_line);
        let older_past_tail = self
            .older_pages
            .back()
            .is_some_and(|last_older| tail.range.end_line < last_older.range.end_line);
        if tail.has_clear_divider() || tail_shrank || older_past_tail {
            if self.older_pages.is_empty()
                && self.tail.as_ref() == Some(&tail)
                && self.clear_floor_line == tail.clear_divider_line()
            {
                return false;
            }
            self.reset_for_history_shrink(tail);
            return true;
        }
        if let Some(last_older) = self.older_pages.back()
            && tail.range.start_line < last_older.range.end_line
        {
            tail.trim_blocks_before(last_older.range.end_line);
        }
        let next_clear_floor = if self.older_pages.is_empty()
            && self
                .clear_floor_line
                .is_some_and(|floor| tail.range.start_line <= floor && tail.range.end_line > floor)
        {
            None
        } else {
            self.clear_floor_line
        };
        if self.tail.as_ref() == Some(&tail) && self.clear_floor_line == next_clear_floor {
            return false;
        }
        if let Some(prev) = self.tail.take() {
            self.total_blocks = self.total_blocks.saturating_sub(prev.blocks().len());
        }
        self.total_blocks = self.total_blocks.saturating_add(tail.blocks().len());
        self.clear_floor_line = next_clear_floor;
        self.tail = Some(tail);
        self.revision = self.revision.saturating_add(1);
        true
    }

    /// Reset all loaded older pages after a `/clear` or scrollback shrink and
    /// install `new_tail` as the live tail page.
    pub fn reset_for_history_shrink(&mut self, mut new_tail: HistoryPage) {
        new_tail.mark_as_tail();
        self.older_pages.clear();
        self.total_blocks = new_tail.blocks().len();
        self.clear_floor_line = new_tail.clear_divider_line();
        self.tail = Some(new_tail);
        self.cross_edge_reparses = 0;
        self.revision = self.revision.saturating_add(1);
    }

    /// Enforce the page-window memory bound using [`select_pages_to_release`].
    ///
    /// Releases far older pages outside `keep_range` (on either side) until at
    /// most `max_older_pages` older pages remain or no releasable pages exist.
    /// Never releases a page overlapping `keep_range` and never releases the
    /// live tail page. Returns the released [`LineRange`]s in ascending order.
    pub fn enforce_window(&mut self, keep_range: LineRange, max_older_pages: usize) -> Vec<LineRange> {
        let entries = self.page_ranges();
        let release_indices = select_pages_to_release(&entries, keep_range, max_older_pages);
        if release_indices.is_empty() {
            return Vec::new();
        }
        let mut released = Vec::with_capacity(release_indices.len());
        for &idx in release_indices.iter().rev() {
            if idx < self.older_pages.len()
                && let Some(removed) = self.older_pages.remove(idx)
            {
                self.total_blocks = self.total_blocks.saturating_sub(removed.blocks().len());
                released.push(removed.range);
            }
        }
        released.reverse();
        if !released.is_empty() {
            self.revision = self.revision.saturating_add(1);
        }
        released
    }

    /// Evict pages or blocks whose starting line is strictly older than
    /// `min_surviving_line` (for example at the terminal scrollback cap).
    pub fn evict_before_line(&mut self, min_surviving_line: u64) -> bool {
        let mut changed = false;
        while let Some(front) = self.older_pages.front() {
            if front.range.end_line <= min_surviving_line {
                if let Some(dropped) = self.older_pages.pop_front() {
                    self.total_blocks = self.total_blocks.saturating_sub(dropped.blocks().len());
                    changed = true;
                }
            } else {
                break;
            }
        }
        if let Some(front) = self.older_pages.front_mut() {
            let before = front.blocks().len();
            if front.trim_blocks_before(min_surviving_line) {
                self.total_blocks = self.total_blocks.saturating_sub(before - front.blocks().len());
                changed = true;
            }
        } else if let Some(tail) = self.tail.as_mut() {
            let before = tail.blocks().len();
            if tail.trim_blocks_before(min_surviving_line) {
                self.total_blocks = self.total_blocks.saturating_sub(before - tail.blocks().len());
                changed = true;
            }
        }
        if changed {
            self.revision = self.revision.saturating_add(1);
        }
        changed
    }

    /// Materialize a flat [`ConversationDocument`] across all loaded pages.
    ///
    /// Blocks keep their exact [`BlockId`]s in strictly ascending order with no
    /// duplicates and no front-draining above a block cap. For histories within
    /// [`ReaderLimits::MAX_PARSED_LINES`], the result satisfies
    /// [`ConversationDocument::validate`] and matches one-shot [`super::build`]
    /// identically; multi-page histories beyond that bound retain all loaded
    /// pages and rely on [`Self::enforce_window`] rather than front-draining.
    #[must_use]
    pub fn to_document(&self) -> ConversationDocument {
        let mut blocks = Vec::with_capacity(self.total_blocks);
        let mut last_id: Option<BlockId> = None;
        for block in self.blocks_iter() {
            if last_id.is_none_or(|prev| block.id > prev) {
                last_id = Some(block.id);
                blocks.push(block.clone());
            }
        }

        let agent_sent_files = self.collect_merged_sent_files();
        let (tail_form, status, permission_prompt, queued_previews) = match &self.tail {
            Some(tail) => (
                tail.doc.has_conversation_form,
                tail.doc.status.clone(),
                tail.doc.permission_prompt.clone(),
                tail.doc.queued_previews.clone(),
            ),
            None => (false, None, None, Vec::new()),
        };

        ConversationDocument {
            has_conversation_form: tail_form || !blocks.is_empty(),
            blocks,
            status,
            revision: self.revision.max(1),
            agent_sent_files,
            queued_previews,
            permission_prompt,
        }
    }

    fn collect_merged_sent_files(&self) -> Vec<AssetRef> {
        let mut seen: HashSet<&str> = HashSet::new();
        let mut out = Vec::new();
        let all_files = self
            .older_pages
            .iter()
            .flat_map(|page| page.doc.agent_sent_files.iter())
            .chain(self.tail.iter().flat_map(|tail| tail.doc.agent_sent_files.iter()));
        for asset in all_files {
            if out.len() >= DocumentLimits::MAX_EMBEDS_PER_DOCUMENT {
                break;
            }
            if seen.insert(asset.as_str()) {
                out.push(asset.clone());
            }
        }
        out
    }
}
