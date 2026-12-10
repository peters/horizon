//! Bounded worker-side older-history paging for [`super::ConversationSource`].
//!
//! # Invariants (enforced by construction)
//!
//! 1. **One-shot equivalence (I1):** The composed history document returned by
//!    [`super::ConversationSource::history_view`] equals the one-shot parse of
//!    the loaded lines `[oldest loaded line, live end]` (every block once, in
//!    strictly ascending unique [`horizon_conversation::BlockId`] order) across
//!    streaming tail slides (fault B3), scrollback eviction at the cap,
//!    `/clear` at any distance from the tail, and page release and reload.
//! 2. **Off-UI-thread work and bounded lock holds (I2):** Copying older rows
//!    under the terminal lock is strictly bounded by
//!    [`super::conversation_lock_row_budget`] rows per call. Unpacking rows,
//!    parsing, [`horizon_conversation::check_page_join`], cross-edge reparsing,
//!    window release, and `PagedDocument::to_document` composition all run on
//!    the background `"horizon-conversation"` worker thread (fault B1); the UI
//!    thread only swaps in a finished `Arc<ConversationDocument>`.
//! 3. **Composite view key (I3):** The view key is
//!    [`HistoryViewKey`] (`(tail_revision, history_generation)`). Paging never
//!    invents a synthetic `ConversationDocument::revision` number (fault B2),
//!    so a stale view can never collide with a newer tail revision.
//! 4. **Tail isolation for sync and cards (I4):**
//!    [`super::ConversationSource::current`] always returns the live tail
//!    document unchanged for Device Sync publishing, composer cards, working
//!    state, and conversation find (fault B5). Older pages are exposed only
//!    through [`super::ConversationSource::history_view`].
//! 5. **Window-bounded memory (I5):** Resident older pages are bounded by
//!    [`horizon_conversation::PagedDocument::enforce_window`] around a
//!    caller-provided keep-range (default cap
//!    [`horizon_conversation::MAX_LOADED_HISTORY_PAGES`]); the live tail page
//!    is never released, and the top of scrollback stays reachable page by page
//!    (fault B4).
//!
//! # PTY Width Reflow Policy (U8)
//!
//! Row-only PTY resizes (`cols == prev_cols`) and scrollback eviction at the
//! cap preserve loaded older pages and stable `BlockId`s. On a PTY column width
//! change (`cols != prev_cols`) or a monotonic scroll-tracker restart,
//! `history_generation` bumps, in-flight page jobs are cancelled, loaded older
//! pages are dropped, and the view returns to the post-resize tail. The
//! resulting [`HistoryGenerationChange`] records whether `BlockId`s stayed in
//! the same coordinate space (`coordinates_preserved == true` on a matched
//! reanchor, `false` on a monotonic restart) so a later UI caller can reload
//! back toward a saved anchor via bounded
//! [`super::ConversationSource::request_page_containing`] calls.

pub(crate) mod copy;
mod seam_join;
mod slide_bridge;
mod store_ops;
pub(crate) mod worker_state;

use std::sync::Arc;

use horizon_conversation::{
    CONVERSATION_HISTORY_PAGE_LINES, ConversationDocument, LineRange, MAX_LOADED_HISTORY_PAGES,
};

use self::copy::{OlderPageCopyParams, OlderPageCopyResult, extract_older_history_page_raw};
use self::worker_state::{LoadOlderPagePayload, PageJobOutcome, PagedTailOutcome};
use super::scroll_tracker::{ConversationScrollTracker, TrackerTransition};
use super::worker::{ConversationWorker, PageJob, PageJobKind, SourceWorkerOutcome};
use crate::panel::PanelId;
use crate::terminal::Terminal;

/// Composite view key identifying the exact composed history view (I3).
///
/// Combines the live tail document's monotonic revision with the source's
/// monotonic history generation so neither side invents a synthetic revision
/// number that could collide with a later tail revision.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct HistoryViewKey {
    /// Monotonic revision of the live tail document (`0` before the first build).
    pub tail_revision: u64,
    /// Monotonic generation bumped on every older-page load, release, cap
    /// eviction, `/clear`, width reflow, monotonic restart, or reset.
    pub history_generation: u64,
}

/// Composed conversation history view snapshot returned by
/// [`super::ConversationSource::history_view`].
#[derive(Clone, Debug)]
pub struct HistoryView {
    /// Stable composite key `(tail_revision, history_generation)` (I3).
    pub key: HistoryViewKey,
    /// Worker-composed immutable conversation document covering loaded older
    /// pages and the live tail.
    pub document: Arc<ConversationDocument>,
}

/// Reason why `history_generation` advanced on a [`super::ConversationSource`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryGenerationChangeReason {
    /// One or more older history pages finished loading on the worker.
    PageLoaded,
    /// Far older pages outside a keep-range were released on the worker.
    PagesReleased,
    /// Oldest loaded history lines were evicted at the terminal scrollback cap.
    EvictedAtCap,
    /// A `Conversation cleared` session boundary dropped pre-clear history.
    SessionCleared,
    /// A PTY column width change (reflow) dropped loaded older pages and
    /// returned the view to the post-resize tail.
    WidthReflow,
    /// A monotonic scroll-tracker restart (clear scrollback, reset, or burst
    /// eviction) dropped loaded older pages and renumbered `BlockId`s.
    MonotonicRestart,
    /// The conversation source was explicitly reset for a restarted terminal.
    TerminalReset,
}

/// Structured report of the latest `history_generation` advance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HistoryGenerationChange {
    /// The new `history_generation` value produced by this transition.
    pub generation: u64,
    /// What caused the generation to advance.
    pub reason: HistoryGenerationChangeReason,
    /// Whether existing `BlockId`s stayed in the same coordinate space across
    /// this transition (`true` on matched width-reflow reanchor, page load,
    /// release, or cap eviction; `false` on monotonic restart, `/clear`, or
    /// terminal reset).
    pub coordinates_preserved: bool,
}

/// Result of requesting an older page or a page containing a target line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageRequestStatus {
    /// A bounded worker job was scheduled.
    Scheduled,
    /// The requested line is already present in the loaded history view.
    AlreadyLoaded,
    /// A page job is already in flight for this panel.
    InFlight,
    /// No older history exists above the currently loaded range (reached top
    /// of scrollback or a `/clear` boundary), or paging is unavailable.
    NoMoreHistory,
    /// The requested line is not loaded and could not be scheduled now (for
    /// example, unreachable, before `/clear`, worker queue full, or terminal
    /// needs an `update()` sync after a resize or burst).
    NotLoaded,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PagingStatusSnapshot {
    pub(crate) loaded_ranges: Vec<LineRange>,
    pub(crate) loaded_start_hrows: Vec<u64>,
    pub(crate) older_end_hrows: Vec<u64>,
    pub(crate) older_page_count: usize,
    pub(crate) has_merged_tail_prefix: bool,
    pub(crate) oldest_loaded_line: Option<u64>,
    pub(crate) oldest_loaded_hrow: Option<u64>,
    pub(crate) live_end_line: u64,
    pub(crate) min_surviving_hrow: u64,
    pub(crate) clear_floor_line: Option<u64>,
    pub(crate) reached_grid_top: bool,
}

/// UI-thread-side O(1) paging metadata owned by [`super::ConversationSource`].
///
/// Holds no `PagedDocument`, no raw lines, and runs no parsing or joining.
pub(super) struct SourcePagingState {
    history_doc: Option<Arc<ConversationDocument>>,
    history_generation: u64,
    reset_epoch: u64,
    page_load_epoch: u64,
    next_page_job_id: u64,
    in_flight_page_job: Option<u64>,
    last_change: Option<HistoryGenerationChange>,
    last_page_lock_rows_read: usize,
    page_lines: usize,
    max_older_pages: usize,
    status: PagingStatusSnapshot,
}

impl SourcePagingState {
    #[must_use]
    pub(super) fn new() -> Self {
        Self {
            history_doc: None,
            history_generation: 0,
            reset_epoch: 0,
            page_load_epoch: 0,
            next_page_job_id: 0,
            in_flight_page_job: None,
            last_change: None,
            last_page_lock_rows_read: 0,
            page_lines: CONVERSATION_HISTORY_PAGE_LINES,
            max_older_pages: MAX_LOADED_HISTORY_PAGES,
            status: PagingStatusSnapshot::default(),
        }
    }

    #[cfg(test)]
    pub(super) fn set_test_limits(&mut self, page_lines: usize, max_older_pages: usize) {
        self.page_lines = page_lines.clamp(1, horizon_conversation::MAX_HISTORY_PAGE_LINES);
        self.max_older_pages = max_older_pages.clamp(1, MAX_LOADED_HISTORY_PAGES);
    }

    #[must_use]
    pub(super) const fn reset_epoch(&self) -> u64 {
        self.reset_epoch
    }

    #[must_use]
    pub(super) const fn max_older_pages(&self) -> usize {
        self.max_older_pages
    }

    #[must_use]
    pub(super) const fn history_generation(&self) -> u64 {
        self.history_generation
    }

    #[must_use]
    pub(super) const fn last_generation_change(&self) -> Option<HistoryGenerationChange> {
        self.last_change
    }

    #[must_use]
    pub(super) const fn is_page_job_in_flight(&self) -> bool {
        self.in_flight_page_job.is_some()
    }

    #[must_use]
    pub(super) const fn last_page_lock_rows_read(&self) -> usize {
        self.last_page_lock_rows_read
    }

    #[must_use]
    pub(super) const fn older_page_count(&self) -> usize {
        self.status.older_page_count
    }

    #[must_use]
    pub(super) const fn oldest_loaded_line(&self) -> Option<u64> {
        self.status.oldest_loaded_line
    }

    #[must_use]
    pub(super) fn loaded_page_ranges(&self) -> &[LineRange] {
        &self.status.loaded_ranges
    }

    #[must_use]
    pub(super) fn history_doc(&self) -> Option<Arc<ConversationDocument>> {
        self.history_doc.as_ref().map(Arc::clone)
    }

    #[must_use]
    pub(super) fn has_more_history_above(&self) -> bool {
        if self.status.reached_grid_top {
            return false;
        }
        let Some(oldest_hrow) = self.status.oldest_loaded_hrow else {
            return false;
        };
        if oldest_hrow <= self.status.min_surviving_hrow {
            return false;
        }
        if let Some(floor) = self.status.clear_floor_line
            && self.status.oldest_loaded_line.is_none_or(|oldest| oldest <= floor)
        {
            return false;
        }
        true
    }

    pub(super) fn handle_tracker_transition(
        &mut self,
        panel_id: PanelId,
        transition: TrackerTransition,
        current_tail: Option<&Arc<ConversationDocument>>,
        worker: &ConversationWorker,
    ) {
        let (reason, coordinates_preserved) = match transition {
            TrackerTransition::AlternateScreen | TrackerTransition::Continuous => return,
            TrackerTransition::Reflow { coordinates_preserved } => {
                (HistoryGenerationChangeReason::WidthReflow, coordinates_preserved)
            }
            TrackerTransition::MonotonicRestart => (HistoryGenerationChangeReason::MonotonicRestart, false),
        };
        self.invalidate_loaded_pages(
            panel_id,
            reason,
            coordinates_preserved,
            current_tail.cloned(),
            Some(worker),
        );
    }

    pub(super) fn reset_for_terminal_restart(&mut self, panel_id: PanelId, worker: Option<&ConversationWorker>) {
        self.invalidate_loaded_pages(
            panel_id,
            HistoryGenerationChangeReason::TerminalReset,
            false,
            None,
            worker,
        );
    }

    pub(super) fn close(&mut self) {
        self.in_flight_page_job = None;
        self.page_load_epoch = self.page_load_epoch.saturating_add(1);
    }

    fn invalidate_loaded_pages(
        &mut self,
        panel_id: PanelId,
        reason: HistoryGenerationChangeReason,
        coordinates_preserved: bool,
        fallback_doc: Option<Arc<ConversationDocument>>,
        worker: Option<&ConversationWorker>,
    ) {
        self.reset_epoch = self.reset_epoch.saturating_add(1);
        self.page_load_epoch = self.page_load_epoch.saturating_add(1);
        self.in_flight_page_job = None;
        self.history_doc = fallback_doc;
        self.status = PagingStatusSnapshot::default();
        self.bump_generation(reason, coordinates_preserved);
        if let Some(worker) = worker {
            worker.cancel_page_jobs(panel_id);
        }
    }

    fn bump_generation(&mut self, reason: HistoryGenerationChangeReason, coordinates_preserved: bool) {
        self.history_generation = self.history_generation.saturating_add(1);
        self.last_change = Some(HistoryGenerationChange {
            generation: self.history_generation,
            reason,
            coordinates_preserved,
        });
    }

    pub(super) fn apply_tail_outcome(&mut self, paged: PagedTailOutcome) -> bool {
        if paged.reset_epoch != self.reset_epoch {
            return false;
        }
        self.history_doc = Some(paged.history_doc);
        self.status = paged.status;
        if paged.history_changed {
            let reason = paged.change_reason.unwrap_or(HistoryGenerationChangeReason::PageLoaded);
            let coords = paged.coordinates_preserved
                && !matches!(
                    reason,
                    HistoryGenerationChangeReason::SessionCleared
                        | HistoryGenerationChangeReason::MonotonicRestart
                        | HistoryGenerationChangeReason::TerminalReset
                );
            self.bump_generation(reason, coords);
        }
        true
    }

    pub(super) fn apply_page_outcome(&mut self, outcome: PageJobOutcome) -> bool {
        if self.in_flight_page_job == Some(outcome.job_id) {
            self.in_flight_page_job = None;
        }
        if outcome.reset_epoch != self.reset_epoch || outcome.page_load_epoch != self.page_load_epoch {
            return false;
        }
        if let Some(status) = outcome.status {
            self.status = status;
        }
        if outcome.history_changed
            && let Some(doc) = outcome.history_doc
        {
            self.history_doc = Some(doc);
            let reason = outcome
                .change_reason
                .unwrap_or(HistoryGenerationChangeReason::PageLoaded);
            let coords = !matches!(
                reason,
                HistoryGenerationChangeReason::SessionCleared
                    | HistoryGenerationChangeReason::MonotonicRestart
                    | HistoryGenerationChangeReason::TerminalReset
            );
            self.bump_generation(reason, coords);
            return true;
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn request_older_page(
        &mut self,
        panel_id: PanelId,
        agent_kind: horizon_conversation::AgentKind,
        terminal: &Terminal,
        tracker: &ConversationScrollTracker,
        last_submitted_generation: Option<u64>,
        after_tail_seq: u64,
        worker: &ConversationWorker,
        reply_tx: std::sync::mpsc::Sender<SourceWorkerOutcome>,
        repaint: Option<super::RepaintHook>,
    ) -> PageRequestStatus {
        if self.is_page_job_in_flight() {
            return PageRequestStatus::InFlight;
        }
        if !self.has_more_history_above() {
            return PageRequestStatus::NoMoreHistory;
        }
        let (Some(target_end_line), Some(target_end_hrow)) =
            (self.status.oldest_loaded_line, self.status.oldest_loaded_hrow)
        else {
            return PageRequestStatus::NoMoreHistory;
        };

        self.schedule_copy_and_job(
            ScheduleCopyArgs {
                panel_id,
                agent_kind,
                terminal,
                tracker,
                last_submitted_generation,
                after_tail_seq,
                target_end_line,
                target_end_hrow,
                stop_at_hrow: None,
                keep_hint: None,
                worker,
                reply_tx,
                repaint,
            },
            PageRequestStatus::NoMoreHistory,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn request_page_containing(
        &mut self,
        line: u64,
        panel_id: PanelId,
        agent_kind: horizon_conversation::AgentKind,
        terminal: &Terminal,
        tracker: &ConversationScrollTracker,
        last_submitted_generation: Option<u64>,
        after_tail_seq: u64,
        worker: &ConversationWorker,
        reply_tx: std::sync::mpsc::Sender<SourceWorkerOutcome>,
        repaint: Option<super::RepaintHook>,
    ) -> PageRequestStatus {
        if self.status.loaded_ranges.is_empty() {
            return PageRequestStatus::NotLoaded;
        }
        if self.status.loaded_ranges.iter().any(|r| r.contains_line(line)) {
            return PageRequestStatus::AlreadyLoaded;
        }
        if line >= self.status.live_end_line {
            return PageRequestStatus::NotLoaded;
        }
        if self.status.clear_floor_line.is_some_and(|floor| line < floor) {
            return PageRequestStatus::NotLoaded;
        }
        if self.is_page_job_in_flight() {
            return PageRequestStatus::InFlight;
        }

        let keep_hint = Some(LineRange::new(line, line.saturating_add(1)));

        // Target is strictly older than all currently loaded pages: step upward
        // from the oldest loaded page with one bounded worker job.
        if let (Some(oldest_line), Some(oldest_hrow)) = (self.status.oldest_loaded_line, self.status.oldest_loaded_hrow)
            && line < oldest_line
        {
            if !self.has_more_history_above() {
                return PageRequestStatus::NotLoaded;
            }
            return self.schedule_copy_and_job(
                ScheduleCopyArgs {
                    panel_id,
                    agent_kind,
                    terminal,
                    tracker,
                    last_submitted_generation,
                    after_tail_seq,
                    target_end_line: oldest_line,
                    target_end_hrow: oldest_hrow,
                    stop_at_hrow: None,
                    keep_hint,
                    worker,
                    reply_tx,
                    repaint,
                },
                PageRequestStatus::NotLoaded,
            );
        }

        // Target sits inside a previously released gap between two loaded pages:
        // copy one bounded page backward from the right edge of that gap.
        let right_idx = self
            .status
            .loaded_ranges
            .partition_point(|range| range.end_line <= line);
        if right_idx == 0 || right_idx >= self.status.loaded_ranges.len() {
            return PageRequestStatus::NotLoaded;
        }
        let target_end_line = self.status.loaded_ranges[right_idx].start_line;
        let Some(&target_end_hrow) = self.status.loaded_start_hrows.get(right_idx) else {
            return PageRequestStatus::NotLoaded;
        };
        let stop_at_hrow = self.status.older_end_hrows.get(right_idx - 1).copied();

        self.schedule_copy_and_job(
            ScheduleCopyArgs {
                panel_id,
                agent_kind,
                terminal,
                tracker,
                last_submitted_generation,
                after_tail_seq,
                target_end_line,
                target_end_hrow,
                stop_at_hrow,
                keep_hint,
                worker,
                reply_tx,
                repaint,
            },
            PageRequestStatus::NotLoaded,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn schedule_release(
        &mut self,
        panel_id: PanelId,
        agent_kind: horizon_conversation::AgentKind,
        keep_range: LineRange,
        max_older_pages: usize,
        worker: &ConversationWorker,
        reply_tx: std::sync::mpsc::Sender<SourceWorkerOutcome>,
        repaint: Option<super::RepaintHook>,
    ) -> bool {
        let had_in_flight = self.in_flight_page_job.is_some();
        if self.status.older_page_count == 0 && !self.status.has_merged_tail_prefix && !had_in_flight {
            return false;
        }

        // Cancel any earlier in-flight page load so its stale result cannot
        // re-insert pages after this release request.
        self.page_load_epoch = self.page_load_epoch.saturating_add(1);
        self.next_page_job_id = self.next_page_job_id.saturating_add(1);
        let job_id = self.next_page_job_id;

        let job = PageJob {
            panel_id,
            job_id,
            reset_epoch: self.reset_epoch,
            page_load_epoch: self.page_load_epoch,
            agent_kind,
            max_older_pages: self.max_older_pages,
            kind: PageJobKind::ReleaseOutside {
                keep_range,
                max_older_pages: max_older_pages.min(self.max_older_pages),
            },
            reply_tx,
            repaint,
        };
        if worker.submit_page_job(job) {
            self.in_flight_page_job = Some(job_id);
            true
        } else {
            self.in_flight_page_job = None;
            false
        }
    }

    fn schedule_copy_and_job(
        &mut self,
        args: ScheduleCopyArgs<'_>,
        at_top_status: PageRequestStatus,
    ) -> PageRequestStatus {
        let params = OlderPageCopyParams {
            expected_cols: args.tracker.prev_cols(),
            tracker_prev_hist: args.tracker.prev_history_size(),
            tracker_total_hist_pushed: args.tracker.total_hist_rows_pushed(),
            tracker_row_anchor: args.tracker.row_anchor(),
            terminal_unchanged: args.last_submitted_generation == Some(args.terminal.content_generation()),
            target_end_hrow: args.target_end_hrow,
            stop_at_hrow: args.stop_at_hrow,
            max_logical_lines: self.page_lines,
        };

        let copy_result = extract_older_history_page_raw(args.terminal, params);
        self.last_page_lock_rows_read = copy_result.rows_read();

        let raw_copy = match copy_result {
            OlderPageCopyResult::AlternateScreen => return at_top_status,
            OlderPageCopyResult::NeedsSync { .. } => return PageRequestStatus::NotLoaded,
            OlderPageCopyResult::AtGridTop {
                live_min_surviving_hrow,
                ..
            } => {
                if args.stop_at_hrow.is_none() {
                    self.status.reached_grid_top = true;
                }
                self.status.min_surviving_hrow = self.status.min_surviving_hrow.max(live_min_surviving_hrow);
                return at_top_status;
            }
            OlderPageCopyResult::Copied(raw) => raw,
        };

        self.next_page_job_id = self.next_page_job_id.saturating_add(1);
        let job_id = self.next_page_job_id;
        let job = PageJob {
            panel_id: args.panel_id,
            job_id,
            reset_epoch: self.reset_epoch,
            page_load_epoch: self.page_load_epoch,
            agent_kind: args.agent_kind,
            max_older_pages: self.max_older_pages,
            kind: PageJobKind::LoadOlder(LoadOlderPagePayload {
                target_end_line: args.target_end_line,
                target_end_hrow: args.target_end_hrow,
                after_tail_seq: args.after_tail_seq,
                keep_hint: args.keep_hint,
                raw_copy,
            }),
            reply_tx: args.reply_tx,
            repaint: args.repaint,
        };

        if args.worker.submit_page_job(job) {
            self.in_flight_page_job = Some(job_id);
            PageRequestStatus::Scheduled
        } else {
            PageRequestStatus::NotLoaded
        }
    }
}

struct ScheduleCopyArgs<'a> {
    panel_id: PanelId,
    agent_kind: horizon_conversation::AgentKind,
    terminal: &'a Terminal,
    tracker: &'a ConversationScrollTracker,
    last_submitted_generation: Option<u64>,
    after_tail_seq: u64,
    target_end_line: u64,
    target_end_hrow: u64,
    stop_at_hrow: Option<u64>,
    keep_hint: Option<LineRange>,
    worker: &'a ConversationWorker,
    reply_tx: std::sync::mpsc::Sender<SourceWorkerOutcome>,
    repaint: Option<super::RepaintHook>,
}
