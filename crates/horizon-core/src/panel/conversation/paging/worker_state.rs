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
use super::seam_join::{IncomingOlderSlice, PlannedJoin};
pub(super) use super::store_ops::StoredOlderPage;
use super::{HistoryGenerationChangeReason, HistorySnapshot, PagingStatusSnapshot};

const CONVERSATION_CLEARED_LABEL: &str = "Conversation cleared";

#[cfg(test)]
pub(crate) type WorkerThreadOpHook = Arc<dyn Fn(&'static str, std::thread::ThreadId) + Send + Sync>;

/// Worker-produced summary attached to every paged tail outcome delivered to
/// [`super::super::ConversationSource`].
///
/// Both `snapshot` and `tail_only_snapshot` pair a worker-composed document
/// with its exact matching [`PagingStatusSnapshot`] built in one place (R-b).
pub(crate) struct PagedTailOutcome {
    pub(crate) reset_epoch: u64,
    pub(crate) snapshot: HistorySnapshot,
    pub(crate) tail_only_snapshot: HistorySnapshot,
    pub(crate) history_changed: bool,
    pub(crate) change_reason: Option<HistoryGenerationChangeReason>,
    pub(crate) coordinates_preserved: bool,
}

/// Atomic history state update delivered by a page job that changed the UI's
/// visible history state (R-b: impossible to carry status without matching doc).
pub(crate) struct PageSnapshotUpdate {
    pub(crate) snapshot: HistorySnapshot,
    pub(crate) change_reason: Option<HistoryGenerationChangeReason>,
}

/// Worker-produced result of one page-load or window-release job.
///
/// If the job changed nothing relative to the UI, `update` is `None`.
pub(crate) struct PageJobOutcome {
    pub(crate) job_id: u64,
    pub(crate) reset_epoch: u64,
    pub(crate) page_load_epoch: u64,
    pub(crate) update: Option<PageSnapshotUpdate>,
}

/// Payload for an older-page load job processed on the worker thread.
pub(crate) struct LoadOlderPagePayload {
    pub(crate) target_end_line: u64,
    pub(crate) target_end_hrow: u64,
    pub(crate) after_tail_seq: u64,
    pub(crate) keep_hint: Option<LineRange>,
    pub(crate) raw_copy: OlderPageRawCopy,
}

/// The tail document of one build and what its builder knows about it.
pub(crate) struct TailBuild {
    pub(crate) document: Arc<ConversationDocument>,
    /// The first block continues an agent reply from above the parse window.
    pub(crate) reply_cut: bool,
}

/// Per-panel paged history state owned exclusively by the conversation worker
/// thread.
pub(crate) struct PanelPagedState {
    pub(super) agent_kind: AgentKind,
    reset_epoch: u64,
    page_load_epoch: u64,
    pub(super) max_older_pages: usize,
    pub(super) paged_doc: PagedDocument,
    pub(super) older_store: VecDeque<StoredOlderPage>,
    pub(super) raw_tail_lines: TerminalLines,
    pub(super) raw_tail_hrows: Vec<Option<u64>>,
    pub(super) raw_tail_hist_start_hrow: u64,
    pub(super) merged_tail_prefix: Vec<TerminalLine>,
    pub(super) merged_tail_prefix_hrows: Vec<u64>,
    pub(super) merged_tail_prefix_base: u64,
    pub(super) recent_slid_lines: VecDeque<(u64, TerminalLine, u64)>,
    pub(super) min_surviving_hrow: u64,
    pub(super) total_hist_rows_pushed: u64,
    pub(super) reached_grid_top: bool,
    tail_revision: u64,
    pub(super) last_tail_doc: Option<Arc<ConversationDocument>>,
    snapshot_seq: u64,
    last_snapshot: Option<HistorySnapshot>,
    last_change_reason: Option<HistoryGenerationChangeReason>,
    last_clear_tail_seq: u64,
    pub(super) observed_clear_floor: Option<u64>,
    pub(super) last_keep_range: Option<LineRange>,
    pub(super) reply_cut: bool,
    #[cfg(test)]
    op_hook: Option<WorkerThreadOpHook>,
}

struct PlannedOlderLoad {
    new_start: u64,
    target_end_line: u64,
    fresh_tail: Option<HistoryPage>,
    planned: PlannedJoin,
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
            page_load_epoch: 0,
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
            snapshot_seq: 0,
            last_snapshot: None,
            last_change_reason: None,
            last_clear_tail_seq: 0,
            observed_clear_floor: None,
            last_keep_range: None,
            reply_cut: false,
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

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn on_tail_build(
        &mut self,
        agent_kind: AgentKind,
        reset_epoch: u64,
        request_seq: u64,
        max_older_pages: usize,
        extracted: ExtractedTerminalLines,
        tail: TailBuild,
    ) -> Option<PagedTailOutcome> {
        let tail_doc = tail.document;
        // R-a: never mutate worker state with a stale reset_epoch.
        if reset_epoch < self.reset_epoch {
            return None;
        }
        self.max_older_pages = max_older_pages.clamp(1, MAX_LOADED_HISTORY_PAGES);
        if self.agent_kind != agent_kind || reset_epoch > self.reset_epoch {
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
        let prev_history_doc = self.last_snapshot.as_ref().map(|s| Arc::clone(&s.document));
        let prev_tail_revision = self.tail_revision;

        let raw_tail_has_clear = find_clear_divider_line(&tail_doc).is_some();
        self.raw_tail_hist_start_hrow = extracted.tail_hist_start_hrow;
        self.min_surviving_hrow = extracted.min_surviving_hrow;
        self.total_hist_rows_pushed = extracted.total_hist_rows_pushed;
        self.tail_revision = tail_doc.revision;
        self.last_tail_doc = Some(Arc::clone(&tail_doc));
        self.record_recent_slid_lines(&prev_raw_tail, &prev_raw_hrows);
        self.hold_reply_cut(tail.reply_cut);

        if self.older_store.is_empty() && self.merged_tail_prefix.is_empty() {
            return Some(self.finish_tail_only_update(request_seq, tail_doc));
        }

        Some(self.update_active_paged_tail(ActiveTailContext {
            request_seq,
            raw_tail_has_clear,
            prev_raw_tail: &prev_raw_tail,
            prev_raw_hrows: &prev_raw_hrows,
            prev_eff_start,
            prev_eff_end,
            prev_tail_revision,
            prev_history_doc: prev_history_doc.as_deref(),
        }))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn on_load_older_page(
        &mut self,
        job_id: u64,
        reset_epoch: u64,
        page_load_epoch: u64,
        ui_snapshot_seq: u64,
        payload: LoadOlderPagePayload,
        is_stale: &dyn Fn() -> bool,
    ) -> PageJobOutcome {
        // R-a gate 1: refuse stale or unseeded jobs before doing any work or mutation.
        if reset_epoch != self.reset_epoch
            || page_load_epoch < self.page_load_epoch
            || self.last_tail_doc.is_none()
            || payload.after_tail_seq < self.last_clear_tail_seq
            || self.reply_cut_blocks_older_history()
            || is_stale()
        {
            return empty_page_outcome(job_id, reset_epoch, page_load_epoch);
        }

        let live_min = payload.raw_copy.live_min_surviving_hrow;
        let live_total = payload.raw_copy.live_total_hist_pushed;
        let keep_hint = payload.keep_hint;
        let planned_step = self.plan_older_page_load(payload);

        // R-a gate 2: re-verify epoch immediately BEFORE mutating `self`.
        if is_stale() {
            return empty_page_outcome(job_id, reset_epoch, page_load_epoch);
        }

        self.page_load_epoch = self.page_load_epoch.max(page_load_epoch);
        self.min_surviving_hrow = self.min_surviving_hrow.max(live_min);
        self.total_hist_rows_pushed = self.total_hist_rows_pushed.max(live_total);

        let (changed, reason) = self.commit_older_page_load(planned_step, keep_hint);
        self.finish_page_outcome(job_id, reset_epoch, page_load_epoch, ui_snapshot_seq, changed, reason)
    }

    fn plan_older_page_load(&self, payload: LoadOlderPagePayload) -> Option<PlannedOlderLoad> {
        let (mut new_lines, mut new_hrows, mut end_hrow) = payload.raw_copy.into_lines_and_hrows();
        if new_lines.is_empty() {
            return None;
        }
        let mut target_end_line = payload.target_end_line;
        let right_idx = self.resolve_right_neighbor_and_bridge(
            &mut new_lines,
            &mut new_hrows,
            &mut end_hrow,
            &mut target_end_line,
            payload.target_end_hrow,
        )?;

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
                return None;
            }
        }

        let fresh_tail =
            if self.paged_doc.tail().is_none() || (self.older_store.is_empty() && self.merged_tail_prefix.is_empty()) {
                self.record_op("tail_parse");
                Some(parse_tail_history_page(self.agent_kind, &self.effective_tail_lines()))
            } else {
                None
            };
        if self.is_blocked_by_clear_with_tail(right_idx, target_end_line, fresh_tail.as_ref()) {
            return None;
        }

        let planned = self.plan_join_slice_before_right(
            IncomingOlderSlice {
                right_idx,
                new_start,
                target_end_line,
                new_lines,
                new_hrows,
                end_hrow,
            },
            fresh_tail.as_ref(),
        );
        Some(PlannedOlderLoad {
            new_start,
            target_end_line,
            fresh_tail,
            planned,
        })
    }

    fn commit_older_page_load(
        &mut self,
        planned_step: Option<PlannedOlderLoad>,
        keep_hint: Option<LineRange>,
    ) -> (bool, Option<HistoryGenerationChangeReason>) {
        let mut join_changed = false;
        let mut join_reason = None;
        let mut enforce_keep = None;
        if let Some(PlannedOlderLoad {
            new_start,
            target_end_line,
            fresh_tail,
            planned,
        }) = planned_step
            && !matches!(planned, PlannedJoin::Unchanged)
        {
            if let Some(tail_page) = fresh_tail {
                let tail_clear = find_clear_divider_line(tail_page.document());
                if self.paged_doc.tail().is_none() {
                    self.paged_doc = PagedDocument::from_tail(tail_page);
                } else {
                    self.replace_paged_tail(tail_page);
                }
                self.sync_observed_clear_floor(tail_clear);
            }
            let join_result = self.commit_planned_join(planned);
            join_changed = join_result.changed;
            join_reason = join_result.reason;
            enforce_keep = Some(keep_hint.unwrap_or_else(|| LineRange::new(new_start, target_end_line)));
        }

        let evicted = self.evict_before_hrow(self.min_surviving_hrow);
        let evicted_reason = evicted.then_some(HistoryGenerationChangeReason::EvictedAtCap);

        let mut window_released = false;
        if self.older_store.len() > self.max_older_pages
            && let Some(keep) = enforce_keep
        {
            window_released = self.enforce_window_internal(keep, self.max_older_pages);
        }

        // Recompute top-reached strictly AFTER eviction and window enforcement.
        self.reached_grid_top = self.oldest_loaded_hrow().is_some_and(|h| h <= self.min_surviving_hrow);

        let changed = evicted || join_changed || window_released;
        let reason = join_reason
            .or(evicted_reason)
            .or_else(|| window_released.then_some(HistoryGenerationChangeReason::PagesReleased));
        (changed, reason)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn on_release_outside(
        &mut self,
        job_id: u64,
        reset_epoch: u64,
        page_load_epoch: u64,
        ui_snapshot_seq: u64,
        keep_range: LineRange,
        max_older_pages: usize,
        is_stale: &dyn Fn() -> bool,
    ) -> PageJobOutcome {
        // R-a: refuse stale or unseeded jobs before mutating `self`.
        if reset_epoch != self.reset_epoch
            || page_load_epoch < self.page_load_epoch
            || self.last_tail_doc.is_none()
            || is_stale()
        {
            return empty_page_outcome(job_id, reset_epoch, page_load_epoch);
        }
        self.page_load_epoch = self.page_load_epoch.max(page_load_epoch);
        self.last_keep_range = Some(keep_range);
        let cap = max_older_pages.min(self.max_older_pages);
        let mut changed = self.enforce_window_internal(keep_range, cap);

        let mut prefix_cleared = false;
        if !self.merged_tail_prefix.is_empty() {
            let prefix_range = LineRange::new(self.merged_tail_prefix_base, self.raw_tail_lines.base_line);
            if !prefix_range.overlaps(keep_range) && cap == 0 {
                self.merged_tail_prefix.clear();
                self.merged_tail_prefix_hrows.clear();
                self.merged_tail_prefix_base = self.raw_tail_lines.base_line;
                prefix_cleared = true;
                changed = true;
            }
        }

        if prefix_cleared {
            if self.older_store.is_empty() {
                self.seed_tail_page();
            } else {
                self.record_op("tail_parse");
                let tail_page = parse_tail_history_page(self.agent_kind, &self.effective_tail_lines());
                self.rebuild_paged_doc_with_tail(tail_page);
            }
        } else if changed && self.older_store.is_empty() && self.merged_tail_prefix.is_empty() {
            self.seed_tail_page();
        }

        // Recompute top-reached strictly from the surviving oldest loaded row.
        self.reached_grid_top = self.oldest_loaded_hrow().is_some_and(|h| h <= self.min_surviving_hrow);

        self.finish_page_outcome(
            job_id,
            reset_epoch,
            page_load_epoch,
            ui_snapshot_seq,
            changed,
            changed.then_some(HistoryGenerationChangeReason::PagesReleased),
        )
    }

    fn finish_tail_only_update(&mut self, request_seq: u64, tail_doc: Arc<ConversationDocument>) -> PagedTailOutcome {
        let prev_clear_floor = self.observed_clear_floor;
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
        let clear_changed = self.observed_clear_floor != prev_clear_floor && self.observed_clear_floor.is_some();
        let status = self.status_snapshot();
        let snapshot = self.build_history_snapshot(tail_doc, status);
        let tail_only_snapshot = snapshot.clone();
        if clear_changed {
            self.last_change_reason = Some(HistoryGenerationChangeReason::SessionCleared);
        }
        PagedTailOutcome {
            reset_epoch: self.reset_epoch,
            snapshot,
            tail_only_snapshot,
            history_changed: clear_changed,
            change_reason: clear_changed.then_some(HistoryGenerationChangeReason::SessionCleared),
            coordinates_preserved: !clear_changed,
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

        let (reconcile_changed, reconcile_reason) =
            self.reconcile_older_store_with_tail(ctx, new_tail_page, eff_tail.lines.len());
        let pages_changed = evicted || reconcile_changed;
        let change_reason = reconcile_reason.or_else(|| evicted.then_some(HistoryGenerationChangeReason::EvictedAtCap));

        let tail_clear = self
            .paged_doc
            .tail()
            .and_then(|t| find_clear_divider_line(t.document()));
        self.sync_observed_clear_floor(tail_clear);
        self.reached_grid_top = self.oldest_loaded_hrow().is_some_and(|h| h <= self.min_surviving_hrow);

        let history_doc = self.compose_history_doc();
        let content_changed_without_tail_bump = self.tail_revision == ctx.prev_tail_revision
            && ctx.prev_history_doc.is_none_or(|prev| prev != &*history_doc);
        let history_changed = pages_changed || content_changed_without_tail_bump;
        let final_reason = if history_changed {
            change_reason.or(Some(HistoryGenerationChangeReason::PageLoaded))
        } else {
            None
        };
        let status = self.status_snapshot();
        let snapshot = self.build_history_snapshot(history_doc, status);
        let tail_only_snapshot = self.build_tail_only_snapshot(snapshot.snapshot_seq);
        if final_reason.is_some() {
            self.last_change_reason = final_reason;
        }

        PagedTailOutcome {
            reset_epoch: self.reset_epoch,
            snapshot,
            tail_only_snapshot,
            history_changed,
            change_reason: final_reason,
            coordinates_preserved: true,
        }
    }

    fn reconcile_older_store_with_tail(
        &mut self,
        ctx: ActiveTailContext<'_>,
        new_tail_page: HistoryPage,
        eff_tail_len: usize,
    ) -> (bool, Option<HistoryGenerationChangeReason>) {
        let Some(last_older_end) = self.older_store.back().map(|p| p.range().end_line) else {
            self.replace_paged_tail(new_tail_page);
            return (false, None);
        };
        let eff_tail_start = self.effective_tail_start_line();
        let was_contiguous = last_older_end >= ctx.prev_eff_start;
        if !was_contiguous {
            self.replace_paged_tail(new_tail_page);
            return (false, None);
        }
        if eff_tail_start <= last_older_end {
            let clear_tail_join_stable = self.older_store.back().is_some_and(|last| {
                last.page.has_clear_divider()
                    && last.page.sentinel_matched_person()
                    && page_has_person_at(&new_tail_page, last_older_end)
                    && !new_tail_page.has_clear_divider()
                    && last.lines.len() + eff_tail_len > ReaderLimits::MAX_PARSED_LINES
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
            return (false, None);
        }
        if eff_tail_start > ctx.prev_eff_end {
            self.older_store.clear();
            self.merged_tail_prefix.clear();
            self.merged_tail_prefix_hrows.clear();
            self.last_keep_range = None;
            self.paged_doc.reset_for_history_shrink(new_tail_page);
            return (true, Some(HistoryGenerationChangeReason::PagesReleased));
        }
        let (released_any, saw_clear) =
            self.bridge_slid_tail_lines(ctx.prev_raw_tail, ctx.prev_raw_hrows, new_tail_page);
        if saw_clear {
            self.last_clear_tail_seq = ctx.request_seq;
            (true, Some(HistoryGenerationChangeReason::SessionCleared))
        } else if released_any {
            (true, Some(HistoryGenerationChangeReason::PagesReleased))
        } else {
            (false, None)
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
        let status = self.status_snapshot();
        let snapshot = self.build_history_snapshot(history_doc, status);
        let tail_only_snapshot = snapshot.clone();
        let reason = if is_clear {
            HistoryGenerationChangeReason::SessionCleared
        } else {
            HistoryGenerationChangeReason::MonotonicRestart
        };
        self.last_change_reason = Some(reason);
        PagedTailOutcome {
            reset_epoch: self.reset_epoch,
            snapshot,
            tail_only_snapshot,
            history_changed: true,
            change_reason: Some(reason),
            coordinates_preserved,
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

    fn is_blocked_by_clear_with_tail(
        &self,
        right_idx: usize,
        target_end_line: u64,
        fresh_tail: Option<&HistoryPage>,
    ) -> bool {
        let tail_has_clear = fresh_tail
            .or_else(|| self.paged_doc.tail())
            .is_some_and(HistoryPage::has_clear_divider);
        if tail_has_clear {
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
        let Some(floor) = self.observed_clear_floor else {
            return false;
        };
        if self.has_loaded_clear_divider() {
            return target_end_line <= floor;
        }
        // Allow loading the page immediately above `right_idx` when a previous
        // page boundary landed on `❯ /clear` without its preceding startup
        // banner; block only strictly pre-clear slices ending at or before floor.
        let right_end = self.older_store.get(right_idx).map_or_else(
            || {
                self.raw_tail_lines
                    .base_line
                    .saturating_add(self.raw_tail_lines.lines.len() as u64)
            },
            |p| p.range().end_line,
        );
        right_end <= floor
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

    /// Single constructor pairing `document` and `status` into one atomic
    /// [`HistorySnapshot`] (R-b).
    fn build_history_snapshot(
        &mut self,
        document: Arc<ConversationDocument>,
        status: PagingStatusSnapshot,
    ) -> HistorySnapshot {
        self.snapshot_seq = self.snapshot_seq.saturating_add(1);
        let snapshot = HistorySnapshot {
            document,
            status,
            snapshot_seq: self.snapshot_seq,
        };
        self.last_snapshot = Some(snapshot.clone());
        snapshot
    }

    fn build_tail_only_snapshot(&self, snapshot_seq: u64) -> HistorySnapshot {
        let document = self
            .last_tail_doc
            .as_ref()
            .map_or_else(|| Arc::new(ConversationDocument::default()), Arc::clone);
        let status = self.tail_only_status_snapshot();
        HistorySnapshot {
            document,
            status,
            snapshot_seq,
        }
    }

    fn finish_page_outcome(
        &mut self,
        job_id: u64,
        reset_epoch: u64,
        page_load_epoch: u64,
        ui_snapshot_seq: u64,
        pages_changed: bool,
        reason: Option<HistoryGenerationChangeReason>,
    ) -> PageJobOutcome {
        let new_status = self.status_snapshot();
        let status_changed = self.last_snapshot.as_ref().is_none_or(|prev| prev.status != new_status);

        if pages_changed {
            let doc = self.compose_history_doc();
            let snapshot = self.build_history_snapshot(doc, new_status);
            self.last_change_reason = reason;
            return PageJobOutcome {
                job_id,
                reset_epoch,
                page_load_epoch,
                update: Some(PageSnapshotUpdate {
                    snapshot,
                    change_reason: reason,
                }),
            };
        }

        if status_changed {
            let doc = self
                .last_snapshot
                .as_ref()
                .map_or_else(|| self.compose_history_doc(), |prev| Arc::clone(&prev.document));
            let snapshot = self.build_history_snapshot(doc, new_status);
            return PageJobOutcome {
                job_id,
                reset_epoch,
                page_load_epoch,
                update: Some(PageSnapshotUpdate {
                    snapshot,
                    change_reason: None,
                }),
            };
        }

        if let Some(last) = &self.last_snapshot
            && last.snapshot_seq != ui_snapshot_seq
        {
            return PageJobOutcome {
                job_id,
                reset_epoch,
                page_load_epoch,
                update: Some(PageSnapshotUpdate {
                    snapshot: last.clone(),
                    change_reason: self.last_change_reason,
                }),
            };
        }

        empty_page_outcome(job_id, reset_epoch, page_load_epoch)
    }
}

pub(crate) const fn empty_page_outcome(job_id: u64, reset_epoch: u64, page_load_epoch: u64) -> PageJobOutcome {
    PageJobOutcome {
        job_id,
        reset_epoch,
        page_load_epoch,
        update: None,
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
