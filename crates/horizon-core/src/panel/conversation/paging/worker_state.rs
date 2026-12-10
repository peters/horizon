//! Worker-thread-only [`PagedDocument`] state, scrollback-cap eviction, and
//! window-bounded composition (I1, I2, I5).
//!
//! All parsing, [`horizon_conversation::check_page_join`] checks, bounded
//! cross-edge reparses, `PagedDocument` mutations, and `to_document`
//! compositions run exclusively on the background `"horizon-conversation"`
//! worker thread. The UI thread only swaps in the finished
//! `Arc<ConversationDocument>` and small O(1) metadata.

use std::collections::VecDeque;
use std::sync::Arc;

use horizon_conversation::reader::{ReaderLimits, TerminalLine, TerminalLines};
use horizon_conversation::{
    AgentKind, BlockBody, ConversationDocument, HistoryPage, LineRange, MAX_HISTORY_PAGE_LINES,
    MAX_LOADED_HISTORY_PAGES, PagedDocument, check_page_join, parse_tail_history_page,
};

use super::super::extract::ExtractedTerminalLines;
use super::copy::OlderPageRawCopy;
use super::seam_join::IncomingOlderSlice;
pub(super) use super::store_ops::StoredOlderPage;
use super::{HistoryGenerationChangeReason, PagingStatusSnapshot};

const CONVERSATION_CLEARED_LABEL: &str = "Conversation cleared";

#[cfg(test)]
pub(crate) type WorkerThreadOpHook = Arc<dyn Fn(&'static str, std::thread::ThreadId) + Send + Sync>;

/// Worker-produced summary attached to every paged tail outcome delivered to
/// [`super::super::ConversationSource`].
pub(crate) struct PagedTailOutcome {
    pub(crate) reset_epoch: u64,
    pub(crate) history_doc: Arc<ConversationDocument>,
    pub(crate) history_changed: bool,
    pub(crate) change_reason: Option<HistoryGenerationChangeReason>,
    pub(crate) coordinates_preserved: bool,
    pub(crate) status: PagingStatusSnapshot,
}

/// Worker-produced result of one page-load or window-release job.
pub(crate) struct PageJobOutcome {
    pub(crate) job_id: u64,
    pub(crate) reset_epoch: u64,
    pub(crate) page_load_epoch: u64,
    pub(crate) history_doc: Option<Arc<ConversationDocument>>,
    pub(crate) history_changed: bool,
    pub(crate) change_reason: Option<HistoryGenerationChangeReason>,
    pub(crate) status: Option<PagingStatusSnapshot>,
}

/// Payload for an older-page load job processed on the worker thread.
pub(crate) struct LoadOlderPagePayload {
    pub(crate) target_end_line: u64,
    pub(crate) target_end_hrow: u64,
    pub(crate) after_tail_seq: u64,
    pub(crate) keep_hint: Option<LineRange>,
    pub(crate) raw_copy: OlderPageRawCopy,
}

/// Per-panel paged history state owned exclusively by the conversation worker
/// thread.
pub(crate) struct PanelPagedState {
    pub(super) agent_kind: AgentKind,
    reset_epoch: u64,
    pub(super) max_older_pages: usize,
    pub(super) paged_doc: PagedDocument,
    pub(super) older_store: VecDeque<StoredOlderPage>,
    pub(super) raw_tail_lines: TerminalLines,
    pub(super) raw_tail_hrows: Vec<Option<u64>>,
    pub(super) raw_tail_hist_start_hrow: u64,
    pub(super) merged_tail_prefix: Vec<TerminalLine>,
    pub(super) merged_tail_prefix_hrows: Vec<u64>,
    pub(super) merged_tail_prefix_base: u64,
    recent_slid_lines: VecDeque<(u64, TerminalLine, u64)>,
    pub(super) min_surviving_hrow: u64,
    total_hist_rows_pushed: u64,
    pub(super) reached_grid_top: bool,
    tail_revision: u64,
    pub(super) last_tail_doc: Option<Arc<ConversationDocument>>,
    last_history_doc: Option<Arc<ConversationDocument>>,
    last_clear_tail_seq: u64,
    pub(super) observed_clear_floor: Option<u64>,
    pub(super) last_keep_range: Option<LineRange>,
    #[cfg(test)]
    op_hook: Option<WorkerThreadOpHook>,
}

#[derive(Clone, Copy)]
struct ActiveTailContext<'a> {
    request_seq: u64,
    raw_tail_has_clear: bool,
    prev_raw_tail: &'a TerminalLines,
    prev_raw_hrows: &'a [Option<u64>],
    prev_eff_start: u64,
    prev_eff_end: u64,
    prev_tail_revision: u64,
    prev_history_doc: Option<&'a ConversationDocument>,
}

impl PanelPagedState {
    #[must_use]
    pub(crate) fn new(agent_kind: AgentKind, reset_epoch: u64, max_older_pages: usize) -> Self {
        Self {
            agent_kind,
            reset_epoch,
            max_older_pages: max_older_pages.clamp(1, MAX_LOADED_HISTORY_PAGES),
            paged_doc: PagedDocument::new(),
            older_store: VecDeque::new(),
            raw_tail_lines: TerminalLines::default(),
            raw_tail_hrows: Vec::new(),
            raw_tail_hist_start_hrow: 0,
            merged_tail_prefix: Vec::new(),
            merged_tail_prefix_hrows: Vec::new(),
            merged_tail_prefix_base: 0,
            recent_slid_lines: VecDeque::new(),
            min_surviving_hrow: 0,
            total_hist_rows_pushed: 0,
            reached_grid_top: false,
            tail_revision: 0,
            last_tail_doc: None,
            last_history_doc: None,
            last_clear_tail_seq: 0,
            observed_clear_floor: None,
            last_keep_range: None,
            #[cfg(test)]
            op_hook: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn set_op_hook(&mut self, hook: Option<WorkerThreadOpHook>) {
        self.op_hook = hook;
    }

    #[cfg_attr(not(test), allow(clippy::unused_self))]
    pub(super) fn record_op(&self, #[cfg_attr(not(test), allow(unused_variables))] op: &'static str) {
        #[cfg(test)]
        if let Some(hook) = &self.op_hook {
            hook(op, std::thread::current().id());
        }
    }

    pub(crate) fn on_tail_build(
        &mut self,
        agent_kind: AgentKind,
        reset_epoch: u64,
        request_seq: u64,
        max_older_pages: usize,
        extracted: ExtractedTerminalLines,
        tail_doc: Arc<ConversationDocument>,
    ) -> PagedTailOutcome {
        self.max_older_pages = max_older_pages.clamp(1, MAX_LOADED_HISTORY_PAGES);
        if self.agent_kind != agent_kind || self.reset_epoch != reset_epoch {
            #[cfg(test)]
            let hook = self.op_hook.clone();
            *self = Self::new(agent_kind, reset_epoch, self.max_older_pages);
            #[cfg(test)]
            {
                self.op_hook = hook;
            }
        }

        let prev_raw_tail = std::mem::replace(&mut self.raw_tail_lines, extracted.lines);
        let prev_raw_hrows = std::mem::replace(&mut self.raw_tail_hrows, extracted.line_start_hrows);
        let prev_eff_start = self.effective_tail_start_line_for(&prev_raw_tail);
        let prev_eff_end = prev_raw_tail.base_line.saturating_add(prev_raw_tail.lines.len() as u64);
        let prev_history_doc = self.last_history_doc.clone();
        let prev_tail_revision = self.tail_revision;

        let raw_tail_has_clear = find_clear_divider_line(&tail_doc).is_some();
        self.raw_tail_hist_start_hrow = extracted.tail_hist_start_hrow;
        self.min_surviving_hrow = extracted.min_surviving_hrow;
        self.total_hist_rows_pushed = extracted.total_hist_rows_pushed;
        self.tail_revision = tail_doc.revision;
        self.last_tail_doc = Some(Arc::clone(&tail_doc));
        self.record_recent_slid_lines(&prev_raw_tail, &prev_raw_hrows);

        if self.older_store.is_empty() && self.merged_tail_prefix.is_empty() {
            return self.finish_tail_only_update(request_seq, tail_doc);
        }

        self.update_active_paged_tail(ActiveTailContext {
            request_seq,
            raw_tail_has_clear,
            prev_raw_tail: &prev_raw_tail,
            prev_raw_hrows: &prev_raw_hrows,
            prev_eff_start,
            prev_eff_end,
            prev_tail_revision,
            prev_history_doc: prev_history_doc.as_deref(),
        })
    }

    pub(crate) fn on_load_older_page(
        &mut self,
        job_id: u64,
        reset_epoch: u64,
        page_load_epoch: u64,
        payload: LoadOlderPagePayload,
    ) -> PageJobOutcome {
        if reset_epoch != self.reset_epoch || payload.after_tail_seq < self.last_clear_tail_seq {
            return dropped_page_outcome(job_id, reset_epoch, page_load_epoch);
        }

        let live_min = payload.raw_copy.live_min_surviving_hrow;
        let live_total = payload.raw_copy.live_total_hist_pushed;
        let reached_top = payload.raw_copy.reached_grid_top;
        self.min_surviving_hrow = self.min_surviving_hrow.max(live_min);
        self.total_hist_rows_pushed = self.total_hist_rows_pushed.max(live_total);

        let evicted = self.evict_before_hrow(self.min_surviving_hrow);
        let evicted_reason = evicted.then_some(HistoryGenerationChangeReason::EvictedAtCap);

        let (mut new_lines, mut new_hrows, mut end_hrow) = payload.raw_copy.into_lines_and_hrows();
        if new_lines.is_empty() {
            if reached_top {
                self.reached_grid_top = true;
            }
            return self.finish_page_outcome(job_id, reset_epoch, page_load_epoch, evicted, evicted_reason);
        }

        let mut target_end_line = payload.target_end_line;
        let Some(right_idx) = self.resolve_right_neighbor_and_bridge(
            &mut new_lines,
            &mut new_hrows,
            &mut end_hrow,
            &mut target_end_line,
            payload.target_end_hrow,
        ) else {
            return self.finish_page_outcome(job_id, reset_epoch, page_load_epoch, evicted, evicted_reason);
        };

        let mut new_start = target_end_line.saturating_sub(new_lines.len() as u64);
        if right_idx > 0
            && let Some(left) = self.older_store.get(right_idx - 1)
            && new_start < left.range().end_line
        {
            let drop_left = usize::try_from(left.range().end_line - new_start)
                .unwrap_or(new_lines.len())
                .min(new_lines.len());
            new_lines.drain(..drop_left);
            new_hrows.drain(..drop_left);
            new_start = left.range().end_line;
            if new_lines.is_empty() {
                return self.finish_page_outcome(job_id, reset_epoch, page_load_epoch, evicted, evicted_reason);
            }
        }

        if self.paged_doc.tail().is_none() || (self.older_store.is_empty() && self.merged_tail_prefix.is_empty()) {
            self.seed_tail_page();
        }
        if self.is_blocked_by_clear(right_idx, target_end_line) {
            return self.finish_page_outcome(job_id, reset_epoch, page_load_epoch, evicted, evicted_reason);
        }

        let join_result = self.join_slice_before_right(IncomingOlderSlice {
            right_idx,
            new_start,
            target_end_line,
            new_lines,
            new_hrows,
            end_hrow,
        });

        if reached_top && self.oldest_loaded_hrow() <= Some(self.min_surviving_hrow) {
            self.reached_grid_top = true;
        }
        if self.older_store.len() > self.max_older_pages {
            let keep = payload
                .keep_hint
                .unwrap_or_else(|| LineRange::new(new_start, target_end_line));
            let _ = self.enforce_window_internal(keep, self.max_older_pages);
        }

        let changed = evicted || join_result.changed;
        let reason = join_result.reason.or(evicted_reason);
        self.finish_page_outcome(job_id, reset_epoch, page_load_epoch, changed, reason)
    }

    pub(crate) fn on_release_outside(
        &mut self,
        job_id: u64,
        reset_epoch: u64,
        page_load_epoch: u64,
        keep_range: LineRange,
        max_older_pages: usize,
    ) -> PageJobOutcome {
        if reset_epoch != self.reset_epoch {
            return dropped_page_outcome(job_id, reset_epoch, page_load_epoch);
        }
        self.last_keep_range = Some(keep_range);
        let cap = max_older_pages.min(self.max_older_pages);
        let mut changed = self.enforce_window_internal(keep_range, cap);

        if !self.merged_tail_prefix.is_empty() {
            let prefix_range = LineRange::new(self.merged_tail_prefix_base, self.raw_tail_lines.base_line);
            if !prefix_range.overlaps(keep_range) && cap == 0 {
                self.merged_tail_prefix.clear();
                self.merged_tail_prefix_hrows.clear();
                self.merged_tail_prefix_base = self.raw_tail_lines.base_line;
                changed = true;
            }
        }

        if changed {
            self.reached_grid_top = false;
            if self.older_store.is_empty() && self.merged_tail_prefix.is_empty() {
                self.seed_tail_page();
            }
        }

        self.finish_page_outcome(
            job_id,
            reset_epoch,
            page_load_epoch,
            changed,
            changed.then_some(HistoryGenerationChangeReason::PagesReleased),
        )
    }

    fn finish_tail_only_update(&mut self, request_seq: u64, tail_doc: Arc<ConversationDocument>) -> PagedTailOutcome {
        let tail_clear = find_clear_divider_line(&tail_doc);
        if tail_clear.is_some() {
            self.last_clear_tail_seq = request_seq;
        }
        if tail_clear.is_some() || self.observed_clear_floor.is_some() {
            self.record_op("tail_parse");
            let tail_page = parse_tail_history_page(self.agent_kind, &self.raw_tail_lines);
            if self.paged_doc.tail().is_none() {
                self.paged_doc = PagedDocument::from_tail(tail_page);
            } else {
                let _ = self.paged_doc.replace_tail(tail_page);
            }
            self.sync_observed_clear_floor(tail_clear);
        }
        self.reached_grid_top = self.raw_tail_hist_start_hrow <= self.min_surviving_hrow;
        self.last_history_doc = Some(Arc::clone(&tail_doc));
        PagedTailOutcome {
            reset_epoch: self.reset_epoch,
            history_doc: tail_doc,
            history_changed: false,
            change_reason: None,
            coordinates_preserved: true,
            status: self.status_snapshot(),
        }
    }

    fn update_active_paged_tail(&mut self, ctx: ActiveTailContext<'_>) -> PagedTailOutcome {
        let evicted = self.evict_before_hrow(self.min_surviving_hrow);
        let burst_dropped = if self.merged_tail_prefix.is_empty() {
            false
        } else {
            self.advance_merged_tail_prefix(ctx.prev_raw_tail, ctx.prev_raw_hrows)
        };

        let eff_tail = self.effective_tail_lines();
        self.record_op("tail_parse");
        let new_tail_page = parse_tail_history_page(self.agent_kind, &eff_tail);
        let new_tail_end = new_tail_page.range().end_line;
        let older_past_tail = self
            .older_store
            .back()
            .is_some_and(|last| new_tail_end < last.range().end_line);
        let prefix_past_tail = !self.merged_tail_prefix.is_empty() && new_tail_end < self.merged_tail_prefix_base;
        let new_clear_line = find_clear_divider_line(new_tail_page.document());
        let is_new_clear = ctx.raw_tail_has_clear
            || new_clear_line.is_some_and(|line| self.observed_clear_floor.is_none_or(|floor| line > floor));

        if is_new_clear || older_past_tail || prefix_past_tail || burst_dropped {
            let coords = burst_dropped && !is_new_clear && !older_past_tail && !prefix_past_tail;
            return self.reset_on_tail_clear_or_shrink(ctx.request_seq, is_new_clear, coords);
        }

        let mut pages_changed = evicted;
        let mut change_reason = evicted.then_some(HistoryGenerationChangeReason::EvictedAtCap);

        if let Some(last_older_end) = self.older_store.back().map(|p| p.range().end_line) {
            let eff_tail_start = self.effective_tail_start_line();
            let was_contiguous = last_older_end >= ctx.prev_eff_start;
            if !was_contiguous {
                self.replace_paged_tail(new_tail_page);
            } else if eff_tail_start <= last_older_end {
                let clear_tail_join_stable = self.older_store.back().is_some_and(|last| {
                    last.page.has_clear_divider()
                        && last.page.sentinel_matched_person()
                        && page_has_person_at(&new_tail_page, last_older_end)
                        && !new_tail_page.has_clear_divider()
                        && last.lines.len() + eff_tail.lines.len() > ReaderLimits::MAX_PARSED_LINES
                });
                if clear_tail_join_stable {
                    self.replace_paged_tail(new_tail_page);
                } else {
                    self.record_op("check_page_join");
                    let seam_ok = self
                        .older_store
                        .back()
                        .is_some_and(|last| check_page_join(&last.page, &new_tail_page, last_older_end).is_ok());
                    if seam_ok {
                        self.replace_paged_tail(new_tail_page);
                    } else {
                        self.reconcile_tail_seam(new_tail_page);
                    }
                }
            } else if eff_tail_start > ctx.prev_eff_end {
                self.older_store.clear();
                self.merged_tail_prefix.clear();
                self.merged_tail_prefix_hrows.clear();
                self.last_keep_range = None;
                self.paged_doc.reset_for_history_shrink(new_tail_page);
                pages_changed = true;
                change_reason = Some(HistoryGenerationChangeReason::PagesReleased);
            } else {
                let (released_any, saw_clear) =
                    self.bridge_slid_tail_lines(ctx.prev_raw_tail, ctx.prev_raw_hrows, new_tail_page);
                if saw_clear {
                    self.last_clear_tail_seq = ctx.request_seq;
                    pages_changed = true;
                    change_reason = Some(HistoryGenerationChangeReason::SessionCleared);
                } else if released_any {
                    pages_changed = true;
                    change_reason = Some(HistoryGenerationChangeReason::PagesReleased);
                }
            }
        } else {
            self.replace_paged_tail(new_tail_page);
        }

        let tail_clear = self
            .paged_doc
            .tail()
            .and_then(|t| find_clear_divider_line(t.document()));
        self.sync_observed_clear_floor(tail_clear);
        self.reached_grid_top = self.oldest_loaded_hrow() <= Some(self.min_surviving_hrow);

        let history_doc = self.compose_history_doc();
        let content_changed_without_tail_bump = self.tail_revision == ctx.prev_tail_revision
            && ctx.prev_history_doc.is_none_or(|prev| prev != &*history_doc);
        let history_changed = pages_changed || content_changed_without_tail_bump;
        self.last_history_doc = Some(Arc::clone(&history_doc));

        PagedTailOutcome {
            reset_epoch: self.reset_epoch,
            history_doc,
            history_changed,
            change_reason: if history_changed {
                change_reason.or(Some(HistoryGenerationChangeReason::PageLoaded))
            } else {
                None
            },
            coordinates_preserved: true,
            status: self.status_snapshot(),
        }
    }

    fn reset_on_tail_clear_or_shrink(
        &mut self,
        request_seq: u64,
        is_clear: bool,
        coordinates_preserved: bool,
    ) -> PagedTailOutcome {
        if is_clear {
            self.last_clear_tail_seq = request_seq;
        }
        self.older_store.clear();
        self.merged_tail_prefix.clear();
        self.merged_tail_prefix_hrows.clear();
        self.recent_slid_lines.clear();
        self.last_keep_range = None;

        self.record_op("tail_parse");
        let raw_tail_page = parse_tail_history_page(self.agent_kind, &self.raw_tail_lines);
        let clear_line = find_clear_divider_line(raw_tail_page.document());
        self.paged_doc.reset_for_history_shrink(raw_tail_page);
        self.observed_clear_floor = clear_line;
        self.reached_grid_top = self.raw_tail_hist_start_hrow <= self.min_surviving_hrow;
        let history_doc = self.compose_history_doc();
        self.last_history_doc = Some(Arc::clone(&history_doc));
        let reason = if is_clear {
            HistoryGenerationChangeReason::SessionCleared
        } else {
            HistoryGenerationChangeReason::MonotonicRestart
        };
        PagedTailOutcome {
            reset_epoch: self.reset_epoch,
            history_doc,
            history_changed: true,
            change_reason: Some(reason),
            coordinates_preserved,
            status: self.status_snapshot(),
        }
    }

    fn resolve_right_neighbor_and_bridge(
        &self,
        new_lines: &mut Vec<TerminalLine>,
        new_hrows: &mut Vec<u64>,
        end_hrow: &mut u64,
        target_end_line: &mut u64,
        _target_end_hrow: u64,
    ) -> Option<usize> {
        if let Some(idx) = self
            .older_store
            .iter()
            .position(|page| page.range().start_line == *target_end_line)
        {
            return Some(idx);
        }

        let eff_tail_start = self.effective_tail_start_line();
        if *target_end_line == eff_tail_start {
            return Some(self.older_store.len());
        }

        if *target_end_line < eff_tail_start {
            let needed_len = usize::try_from(eff_tail_start - *target_end_line).ok()?;
            let start_pos = self
                .recent_slid_lines
                .iter()
                .position(|(line_no, _, _)| *line_no == *target_end_line)?;
            if start_pos + needed_len > self.recent_slid_lines.len() {
                return None;
            }
            for offset in 0..needed_len {
                let (line_no, line, hrow) = &self.recent_slid_lines[start_pos + offset];
                if *line_no != *target_end_line + offset as u64 {
                    return None;
                }
                new_lines.push(line.clone());
                new_hrows.push(*hrow);
            }
            if new_lines.len() > MAX_HISTORY_PAGE_LINES {
                let drop_left = new_lines.len() - MAX_HISTORY_PAGE_LINES;
                new_lines.drain(..drop_left);
                new_hrows.drain(..drop_left);
            }
            *target_end_line = eff_tail_start;
            *end_hrow = self.effective_tail_start_hrow();
            return Some(self.older_store.len());
        }

        None
    }

    pub(super) fn seed_tail_page(&mut self) {
        self.record_op("tail_parse");
        let tail_page = parse_tail_history_page(self.agent_kind, &self.effective_tail_lines());
        let tail_clear = find_clear_divider_line(tail_page.document());
        if self.paged_doc.tail().is_none() {
            self.paged_doc = PagedDocument::from_tail(tail_page);
        } else {
            self.replace_paged_tail(tail_page);
        }
        self.sync_observed_clear_floor(tail_clear);
    }

    fn sync_observed_clear_floor(&mut self, tail_clear: Option<u64>) {
        if let Some(line) = tail_clear {
            self.observed_clear_floor = Some(self.observed_clear_floor.map_or(line, |cur| cur.max(line)));
            return;
        }
        if self.older_store.is_empty()
            && let Some(floor) = self.observed_clear_floor
            && let Some(tail) = self.paged_doc.tail()
            && tail.range().start_line <= floor
            && tail.range().end_line > floor
        {
            self.observed_clear_floor = None;
        }
    }

    fn is_blocked_by_clear(&self, right_idx: usize, target_end_line: u64) -> bool {
        if self.paged_doc.tail().is_some_and(HistoryPage::has_clear_divider) {
            return true;
        }
        if self
            .older_store
            .iter()
            .skip(right_idx)
            .any(|p| p.page.has_clear_divider())
        {
            return true;
        }
        self.observed_clear_floor.is_some_and(|floor| target_end_line <= floor)
    }

    fn record_recent_slid_lines(&mut self, prev: &TerminalLines, prev_hrows: &[Option<u64>]) {
        let prev_base = prev.base_line;
        let prev_end = prev_base.saturating_add(prev.lines.len() as u64);
        let new_base = self.raw_tail_lines.base_line;
        if new_base < prev_base || new_base > prev_end {
            self.recent_slid_lines.clear();
            return;
        }
        if new_base == prev_base {
            return;
        }
        let slide = usize::try_from(new_base - prev_base).unwrap_or(0).min(prev.lines.len());
        for (i, line) in prev.lines.iter().enumerate().take(slide) {
            let line_no = prev_base.saturating_add(i as u64);
            let hrow = prev_hrows
                .get(i)
                .copied()
                .flatten()
                .unwrap_or(self.raw_tail_hist_start_hrow);
            if self
                .recent_slid_lines
                .back()
                .is_none_or(|(last_no, _, _)| line_no > *last_no)
            {
                self.recent_slid_lines.push_back((line_no, line.clone(), hrow));
            }
        }
        while self.recent_slid_lines.len() > MAX_HISTORY_PAGE_LINES {
            self.recent_slid_lines.pop_front();
        }
    }

    pub(super) fn effective_tail_start_line(&self) -> u64 {
        self.effective_tail_start_line_for(&self.raw_tail_lines)
    }

    fn effective_tail_start_line_for(&self, raw_tail: &TerminalLines) -> u64 {
        if self.merged_tail_prefix.is_empty() {
            raw_tail.base_line
        } else {
            self.merged_tail_prefix_base
        }
    }

    pub(super) fn effective_tail_start_hrow(&self) -> u64 {
        if let Some(&first_prefix_hrow) = self.merged_tail_prefix_hrows.first() {
            return first_prefix_hrow;
        }
        self.raw_tail_hrows
            .first()
            .copied()
            .flatten()
            .unwrap_or(self.raw_tail_hist_start_hrow)
    }

    pub(super) fn effective_tail_lines(&self) -> TerminalLines {
        if self.merged_tail_prefix.is_empty() {
            return self.raw_tail_lines.clone();
        }
        let mut lines = Vec::with_capacity(self.merged_tail_prefix.len() + self.raw_tail_lines.lines.len());
        lines.extend(self.merged_tail_prefix.iter().cloned());
        lines.extend(self.raw_tail_lines.lines.iter().cloned());
        TerminalLines {
            base_line: self.merged_tail_prefix_base,
            lines,
        }
    }

    pub(super) fn effective_tail_hrows(&self) -> Vec<Option<u64>> {
        if self.merged_tail_prefix_hrows.is_empty() {
            return self.raw_tail_hrows.clone();
        }
        let mut hrows = Vec::with_capacity(self.merged_tail_prefix_hrows.len() + self.raw_tail_hrows.len());
        hrows.extend(self.merged_tail_prefix_hrows.iter().copied().map(Some));
        hrows.extend(self.raw_tail_hrows.iter().copied());
        hrows
    }

    pub(super) fn effective_tail_line_at(&self, line: u64) -> Option<TerminalLine> {
        if !self.merged_tail_prefix.is_empty() && line >= self.merged_tail_prefix_base {
            let prefix_end = self
                .merged_tail_prefix_base
                .saturating_add(self.merged_tail_prefix.len() as u64);
            if line < prefix_end {
                let off = usize::try_from(line - self.merged_tail_prefix_base).ok()?;
                return self.merged_tail_prefix.get(off).cloned();
            }
        }
        if line >= self.raw_tail_lines.base_line {
            let off = usize::try_from(line - self.raw_tail_lines.base_line).ok()?;
            return self.raw_tail_lines.lines.get(off).cloned();
        }
        None
    }

    pub(super) fn sentinel_line_after(&self, right_idx: usize, end_line: u64) -> Option<TerminalLine> {
        if let Some(next) = self.older_store.get(right_idx + 1) {
            if next.range().start_line == end_line {
                return next.lines.first().cloned();
            }
            return None;
        }
        self.effective_tail_line_at(end_line)
    }

    fn oldest_loaded_hrow(&self) -> Option<u64> {
        if let Some(front) = self.older_store.front() {
            return Some(front.start_hrow());
        }
        self.last_tail_doc.as_ref().map(|_| self.effective_tail_start_hrow())
    }

    fn compose_history_doc(&self) -> Arc<ConversationDocument> {
        if self.older_store.is_empty() && self.merged_tail_prefix.is_empty() {
            return self
                .last_tail_doc
                .as_ref()
                .map_or_else(|| Arc::new(ConversationDocument::default()), Arc::clone);
        }
        self.record_op("compose_document");
        let mut composed = self.paged_doc.to_document();
        // I3: never invent a synthetic revision number; keep the live tail's revision.
        composed.revision = self.tail_revision.max(1);
        Arc::new(composed)
    }

    fn finish_page_outcome(
        &mut self,
        job_id: u64,
        reset_epoch: u64,
        page_load_epoch: u64,
        changed: bool,
        reason: Option<HistoryGenerationChangeReason>,
    ) -> PageJobOutcome {
        let history_doc = if changed {
            let composed = self.compose_history_doc();
            self.last_history_doc = Some(Arc::clone(&composed));
            Some(composed)
        } else {
            None
        };
        PageJobOutcome {
            job_id,
            reset_epoch,
            page_load_epoch,
            history_doc,
            history_changed: changed,
            change_reason: reason,
            status: Some(self.status_snapshot()),
        }
    }
}

fn dropped_page_outcome(job_id: u64, reset_epoch: u64, page_load_epoch: u64) -> PageJobOutcome {
    PageJobOutcome {
        job_id,
        reset_epoch,
        page_load_epoch,
        history_doc: None,
        history_changed: false,
        change_reason: None,
        status: None,
    }
}

pub(super) fn find_clear_divider_line(doc: &ConversationDocument) -> Option<u64> {
    doc.blocks
        .iter()
        .rev()
        .find(|block| matches!(&block.body, BlockBody::Divider(label) if label == CONVERSATION_CLEARED_LABEL))
        .map(|block| block.id.line())
}

fn page_has_person_at(page: &HistoryPage, line: u64) -> bool {
    page.blocks()
        .iter()
        .any(|block| block.id.line() == line && matches!(block.body, BlockBody::Person(_)))
}
