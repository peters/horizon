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
//!    document unchanged for Device Sync publishing, composer cards, and working
//!    state (fault B5). Older pages are exposed only through
//!    [`super::ConversationSource::history_view`]. Find counts the document that
//!    the view draws, on the find worker, and writes nothing to the source, the
//!    worker state or the paging state; its one effect on paging is holding older
//!    pages at the live bottom while the find bar is open with a non-empty query.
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
mod reply_cut;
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
use crate::terminal::{SyncTerminalHandle, Terminal};

#[derive(Clone, Copy)]
pub(super) enum CopySource<'a> {
    Terminal(&'a Terminal),
    SyncHandle(&'a SyncTerminalHandle),
}

impl CopySource<'_> {
    fn content_generation(self) -> u64 {
        match self {
            Self::Terminal(t) => t.content_generation(),
            Self::SyncHandle(h) => h.output_wake.generation(),
        }
    }

    fn copy_older_page(self, params: OlderPageCopyParams) -> OlderPageCopyResult {
        match self {
            Self::Terminal(t) => extract_older_history_page_raw(t, params),
            Self::SyncHandle(h) => h.copy_older_conversation_page(params),
        }
    }
}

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
    pub(crate) tool_lines: Arc<[u64]>,
    pub(crate) loaded_start_hrows: Vec<u64>,
    pub(crate) older_end_hrows: Vec<u64>,
    pub(crate) older_page_count: usize,
    pub(crate) loaded_history_rows: usize,
    pub(crate) has_merged_tail_prefix: bool,
    pub(crate) oldest_loaded_line: Option<u64>,
    pub(crate) oldest_loaded_hrow: Option<u64>,
    pub(crate) live_end_line: u64,
    pub(crate) min_surviving_hrow: u64,
    pub(crate) clear_floor_line: Option<u64>,
    pub(crate) clear_divider_loaded: bool,
    pub(crate) reached_grid_top: bool,
    /// The tail document continues an agent reply from above the parse
    /// window, so no older history can load.
    pub(crate) reply_cut: bool,
}

/// Atomic worker-produced history value pairing one composed document with the
/// exact status metadata describing the same set of pages (R-b).
///
/// Built in one place on `PanelPagedState` and swapped as a single unit on
/// [`SourcePagingState`], making a status without a matching document
/// unrepresentable.
#[derive(Clone, Debug)]
pub(crate) struct HistorySnapshot {
    pub(crate) document: Arc<ConversationDocument>,
    pub(crate) status: PagingStatusSnapshot,
    pub(crate) snapshot_seq: u64,
}

/// UI-thread-side O(1) paging metadata owned by [`super::ConversationSource`].
///
/// Holds no `PagedDocument`, no raw lines, and runs no parsing or joining.
/// History state (`document` + `status`) is stored as one atomic
/// [`HistorySnapshot`] value.
pub(super) struct SourcePagingState {
    current: Option<HistorySnapshot>,
    last_tail_snapshot: Option<HistorySnapshot>,
    history_generation: u64,
    reset_epoch: u64,
    page_load_epoch: u64,
    awaiting_post_reset_tail: bool,
    next_page_job_id: u64,
    in_flight_page_job: Option<u64>,
    last_change: Option<HistoryGenerationChange>,
    last_page_lock_rows_read: usize,
    page_lines: usize,
    max_older_pages: usize,
}

impl SourcePagingState {
    #[must_use]
    pub(super) const fn new() -> Self {
        Self {
            current: None,
            last_tail_snapshot: None,
            history_generation: 0,
            reset_epoch: 0,
            page_load_epoch: 0,
            awaiting_post_reset_tail: false,
            next_page_job_id: 0,
            in_flight_page_job: None,
            last_change: None,
            last_page_lock_rows_read: 0,
            page_lines: CONVERSATION_HISTORY_PAGE_LINES,
            max_older_pages: MAX_LOADED_HISTORY_PAGES,
        }
    }

    #[cfg(test)]
    pub(super) fn set_test_limits(&mut self, page_lines: usize, max_older_pages: usize) {
        self.page_lines = page_lines.clamp(1, horizon_conversation::MAX_HISTORY_PAGE_LINES);
        self.max_older_pages = max_older_pages.clamp(1, MAX_LOADED_HISTORY_PAGES);
    }

    #[must_use]
    const fn current_status(&self) -> Option<&PagingStatusSnapshot> {
        match &self.current {
            Some(snapshot) => Some(&snapshot.status),
            None => None,
        }
    }

    #[must_use]
    const fn applied_snapshot_seq(&self) -> u64 {
        match &self.current {
            Some(snapshot) => snapshot.snapshot_seq,
            None => 0,
        }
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
        match self.current_status() {
            Some(status) => status.older_page_count,
            None => 0,
        }
    }

    #[must_use]
    pub(super) const fn has_older_history_loaded(&self) -> bool {
        match self.current_status() {
            Some(status) => status.older_page_count > 0 || status.has_merged_tail_prefix,
            None => false,
        }
    }

    #[must_use]
    pub(super) const fn loaded_history_rows(&self) -> usize {
        match self.current_status() {
            Some(status) => status.loaded_history_rows,
            None => 0,
        }
    }

    #[must_use]
    pub(super) fn unloaded_older_rows(&self) -> usize {
        if !self.has_more_history_above() {
            return 0;
        }
        let Some(status) = self.current_status() else {
            return 0;
        };
        let Some(oldest_hrow) = status.oldest_loaded_hrow else {
            return 0;
        };
        usize::try_from(oldest_hrow.saturating_sub(status.min_surviving_hrow)).unwrap_or(usize::MAX)
    }

    #[must_use]
    pub(super) const fn is_awaiting_post_reset_tail(&self) -> bool {
        self.awaiting_post_reset_tail
    }

    #[cfg(test)]
    #[must_use]
    pub(super) const fn has_merged_tail_prefix(&self) -> bool {
        match self.current_status() {
            Some(status) => status.has_merged_tail_prefix,
            None => false,
        }
    }

    #[must_use]
    pub(super) const fn oldest_loaded_line(&self) -> Option<u64> {
        match self.current_status() {
            Some(status) => status.oldest_loaded_line,
            None => None,
        }
    }

    #[must_use]
    pub(super) fn loaded_grid_top_line(&self) -> Option<u64> {
        let status = self.current_status()?;
        if status.oldest_loaded_hrow != Some(0)
            || status.min_surviving_hrow != 0
            || status.clear_floor_line.is_some()
            || status.clear_divider_loaded
            || status.reply_cut
        {
            return None;
        }
        status.oldest_loaded_line
    }

    #[must_use]
    pub(super) fn loaded_page_ranges(&self) -> &[LineRange] {
        self.current_status().map_or(&[], |s| s.loaded_ranges.as_slice())
    }

    #[must_use]
    pub(super) fn loaded_tool_lines(&self) -> &[u64] {
        self.current_status().map_or(&[], |s| s.tool_lines.as_ref())
    }

    #[must_use]
    pub(super) fn history_doc(&self) -> Option<Arc<ConversationDocument>> {
        self.current.as_ref().map(|s| Arc::clone(&s.document))
    }

    /// Whether the document continues an agent reply from above the parse
    /// window.
    #[must_use]
    pub(super) fn reply_continues_from_above(&self) -> bool {
        self.current_status().is_some_and(|status| status.reply_cut)
    }

    #[must_use]
    pub(super) fn has_more_history_above(&self) -> bool {
        let Some(status) = self.current_status() else {
            return false;
        };
        if status.reached_grid_top || status.reply_cut {
            return false;
        }
        let Some(oldest_hrow) = status.oldest_loaded_hrow else {
            return false;
        };
        if oldest_hrow <= status.min_surviving_hrow {
            return false;
        }
        if status.clear_divider_loaded {
            return false;
        }
        true
    }

    pub(super) fn handle_tracker_transition(
        &mut self,
        panel_id: PanelId,
        transition: TrackerTransition,
        worker: &ConversationWorker,
    ) {
        let (reason, coordinates_preserved) = match transition {
            TrackerTransition::AlternateScreen | TrackerTransition::Continuous => return,
            TrackerTransition::Reflow { coordinates_preserved } => {
                (HistoryGenerationChangeReason::WidthReflow, coordinates_preserved)
            }
            TrackerTransition::MonotonicRestart => (HistoryGenerationChangeReason::MonotonicRestart, false),
        };
        self.invalidate_loaded_pages(panel_id, reason, coordinates_preserved, true, Some(worker));
    }

    pub(super) fn reset_for_terminal_restart(&mut self, panel_id: PanelId, worker: Option<&ConversationWorker>) {
        self.invalidate_loaded_pages(
            panel_id,
            HistoryGenerationChangeReason::TerminalReset,
            false,
            false,
            worker,
        );
    }

    pub(super) fn close(&mut self, panel_id: PanelId, worker: Option<&ConversationWorker>) {
        self.in_flight_page_job = None;
        self.reset_epoch = self.reset_epoch.saturating_add(1);
        self.page_load_epoch = self.page_load_epoch.saturating_add(1);
        if let Some(worker) = worker {
            worker.cancel_page_jobs(panel_id, self.reset_epoch, self.page_load_epoch);
        }
    }

    fn invalidate_loaded_pages(
        &mut self,
        panel_id: PanelId,
        reason: HistoryGenerationChangeReason,
        coordinates_preserved: bool,
        keep_tail_fallback: bool,
        worker: Option<&ConversationWorker>,
    ) {
        self.reset_epoch = self.reset_epoch.saturating_add(1);
        self.page_load_epoch = self.page_load_epoch.saturating_add(1);
        self.in_flight_page_job = None;
        self.awaiting_post_reset_tail = true;
        if keep_tail_fallback {
            self.current = self.last_tail_snapshot.clone();
        } else {
            self.current = None;
            self.last_tail_snapshot = None;
        }
        self.bump_generation(reason, coordinates_preserved);
        if let Some(worker) = worker {
            worker.cancel_page_jobs(panel_id, self.reset_epoch, self.page_load_epoch);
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

    fn install_snapshot(
        &mut self,
        snapshot: HistorySnapshot,
        explicit_change: bool,
        change_reason: Option<HistoryGenerationChangeReason>,
        coordinates_preserved: bool,
    ) -> bool {
        let prev_status = self.current_status();
        let set_changed = page_set_changed(prev_status, &snapshot.status);
        let clear_advanced = prev_status.is_some_and(|prev| {
            prev.clear_floor_line != snapshot.status.clear_floor_line && snapshot.status.clear_floor_line.is_some()
        });
        let should_bump = explicit_change || set_changed;
        let inferred_reason = if clear_advanced {
            HistoryGenerationChangeReason::SessionCleared
        } else if let Some(prev) = prev_status
            && snapshot.status.older_page_count < prev.older_page_count
        {
            HistoryGenerationChangeReason::PagesReleased
        } else {
            HistoryGenerationChangeReason::PageLoaded
        };

        self.current = Some(snapshot);

        if should_bump {
            let reason = change_reason.unwrap_or(inferred_reason);
            let coords = coordinates_preserved
                && !matches!(
                    reason,
                    HistoryGenerationChangeReason::SessionCleared
                        | HistoryGenerationChangeReason::MonotonicRestart
                        | HistoryGenerationChangeReason::TerminalReset
                );
            self.bump_generation(reason, coords);
        }
        should_bump
    }

    pub(super) fn apply_tail_outcome(&mut self, paged: PagedTailOutcome) -> bool {
        if paged.reset_epoch != self.reset_epoch {
            return false;
        }
        self.awaiting_post_reset_tail = false;
        self.last_tail_snapshot = Some(paged.tail_only_snapshot);
        self.install_snapshot(
            paged.snapshot,
            paged.history_changed,
            paged.change_reason,
            paged.coordinates_preserved,
        )
    }

    pub(super) fn apply_page_outcome(&mut self, outcome: PageJobOutcome) -> bool {
        if self.in_flight_page_job == Some(outcome.job_id) {
            self.in_flight_page_job = None;
        }
        if outcome.reset_epoch != self.reset_epoch || outcome.page_load_epoch != self.page_load_epoch {
            return false;
        }
        let Some(update) = outcome.update else {
            return false;
        };
        if self
            .current
            .as_ref()
            .is_some_and(|cur| update.snapshot.snapshot_seq <= cur.snapshot_seq)
        {
            return false;
        }
        let status_changed = self.current_status() != Some(&update.snapshot.status);
        let bumped = self.install_snapshot(update.snapshot, false, update.change_reason, true);
        bumped || status_changed
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn request_older_page(
        &mut self,
        panel_id: PanelId,
        source: CopySource<'_>,
        tracker: &ConversationScrollTracker,
        last_submitted_generation: Option<u64>,
        after_tail_seq: u64,
        worker: &ConversationWorker,
        reply_tx: std::sync::mpsc::Sender<SourceWorkerOutcome>,
        repaint: Option<super::RepaintHook>,
    ) -> PageRequestStatus {
        if self.awaiting_post_reset_tail || self.is_page_job_in_flight() {
            return PageRequestStatus::InFlight;
        }
        if !self.has_more_history_above() {
            return PageRequestStatus::NoMoreHistory;
        }
        let Some(status) = self.current_status() else {
            return PageRequestStatus::NoMoreHistory;
        };
        let (Some(target_end_line), Some(target_end_hrow)) = (status.oldest_loaded_line, status.oldest_loaded_hrow)
        else {
            return PageRequestStatus::NoMoreHistory;
        };

        self.schedule_copy_and_job(
            ScheduleCopyArgs {
                panel_id,
                source,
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
        source: CopySource<'_>,
        tracker: &ConversationScrollTracker,
        last_submitted_generation: Option<u64>,
        after_tail_seq: u64,
        worker: &ConversationWorker,
        reply_tx: std::sync::mpsc::Sender<SourceWorkerOutcome>,
        repaint: Option<super::RepaintHook>,
    ) -> PageRequestStatus {
        let Some(status) = self.current_status() else {
            return PageRequestStatus::NotLoaded;
        };
        if status.loaded_ranges.is_empty() {
            return PageRequestStatus::NotLoaded;
        }
        if status.clear_floor_line.is_some_and(|floor| line < floor) {
            return PageRequestStatus::NotLoaded;
        }
        if status.loaded_ranges.iter().any(|r| r.contains_line(line)) {
            return PageRequestStatus::AlreadyLoaded;
        }
        if line >= status.live_end_line {
            return PageRequestStatus::NotLoaded;
        }
        if self.awaiting_post_reset_tail {
            return PageRequestStatus::NotLoaded;
        }
        if self.is_page_job_in_flight() {
            return PageRequestStatus::InFlight;
        }

        let keep_hint = Some(LineRange::new(line, line.saturating_add(1)));

        // Target is strictly older than all currently loaded pages: step upward
        // from the oldest loaded page with one bounded worker job.
        if let (Some(oldest_line), Some(oldest_hrow)) = (status.oldest_loaded_line, status.oldest_loaded_hrow)
            && line < oldest_line
        {
            if !self.has_more_history_above() {
                return PageRequestStatus::NotLoaded;
            }
            return self.schedule_copy_and_job(
                ScheduleCopyArgs {
                    panel_id,
                    source,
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
        let right_idx = status.loaded_ranges.partition_point(|range| range.end_line <= line);
        if right_idx == 0 || right_idx >= status.loaded_ranges.len() {
            return PageRequestStatus::NotLoaded;
        }
        let target_end_line = status.loaded_ranges[right_idx].start_line;
        let Some(&target_end_hrow) = status.loaded_start_hrows.get(right_idx) else {
            return PageRequestStatus::NotLoaded;
        };
        let stop_at_hrow = status.older_end_hrows.get(right_idx - 1).copied();

        self.schedule_copy_and_job(
            ScheduleCopyArgs {
                panel_id,
                source,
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

    pub(super) fn schedule_release(
        &mut self,
        panel_id: PanelId,
        keep_range: LineRange,
        max_older_pages: usize,
        worker: &ConversationWorker,
        reply_tx: std::sync::mpsc::Sender<SourceWorkerOutcome>,
        repaint: Option<super::RepaintHook>,
    ) -> bool {
        let had_in_flight = self.in_flight_page_job.is_some();
        let has_loaded_older = self
            .current_status()
            .is_some_and(|s| s.older_page_count > 0 || s.has_merged_tail_prefix);
        if !has_loaded_older && !had_in_flight {
            return false;
        }

        // Advance candidate epoch and job id, committing them only if the
        // worker accepts the job so queue saturation cannot desync epochs.
        let next_page_load_epoch = self.page_load_epoch.saturating_add(1);
        let next_job_id = self.next_page_job_id.saturating_add(1);

        let job = PageJob {
            panel_id,
            job_id: next_job_id,
            reset_epoch: self.reset_epoch,
            page_load_epoch: next_page_load_epoch,
            ui_snapshot_seq: self.applied_snapshot_seq(),
            kind: PageJobKind::ReleaseOutside {
                keep_range,
                max_older_pages: max_older_pages.min(self.max_older_pages),
            },
            reply_tx,
            repaint,
        };
        if worker.submit_page_job(job) {
            self.page_load_epoch = next_page_load_epoch;
            self.next_page_job_id = next_job_id;
            self.in_flight_page_job = Some(next_job_id);
            true
        } else {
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
            terminal_unchanged: args.last_submitted_generation == Some(args.source.content_generation()),
            target_end_hrow: args.target_end_hrow,
            stop_at_hrow: args.stop_at_hrow,
            max_logical_lines: self.page_lines,
        };

        let copy_result = args.source.copy_older_page(params);
        self.last_page_lock_rows_read = copy_result.rows_read();

        let raw_copy = match copy_result {
            OlderPageCopyResult::AlternateScreen | OlderPageCopyResult::AtGridTop { .. } => return at_top_status,
            OlderPageCopyResult::NeedsSync { .. } => return PageRequestStatus::NotLoaded,
            OlderPageCopyResult::Copied(raw) => raw,
        };

        let next_job_id = self.next_page_job_id.saturating_add(1);
        let job = PageJob {
            panel_id: args.panel_id,
            job_id: next_job_id,
            reset_epoch: self.reset_epoch,
            page_load_epoch: self.page_load_epoch,
            ui_snapshot_seq: self.applied_snapshot_seq(),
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
            self.next_page_job_id = next_job_id;
            self.in_flight_page_job = Some(next_job_id);
            PageRequestStatus::Scheduled
        } else {
            PageRequestStatus::NotLoaded
        }
    }
}

fn page_set_changed(prev: Option<&PagingStatusSnapshot>, next: &PagingStatusSnapshot) -> bool {
    let Some(prev) = prev else {
        return next.older_page_count > 0 || next.has_merged_tail_prefix;
    };
    if prev.older_page_count != next.older_page_count || prev.has_merged_tail_prefix != next.has_merged_tail_prefix {
        return true;
    }
    let prev_older = &prev.loaded_ranges[..prev.older_page_count.min(prev.loaded_ranges.len())];
    let next_older = &next.loaded_ranges[..next.older_page_count.min(next.loaded_ranges.len())];
    if prev_older != next_older {
        return true;
    }
    if next.has_merged_tail_prefix
        && prev.loaded_ranges.last().map(|r| r.start_line) != next.loaded_ranges.last().map(|r| r.start_line)
    {
        return true;
    }
    prev.clear_floor_line != next.clear_floor_line && next.clear_floor_line.is_some()
}

struct ScheduleCopyArgs<'a> {
    panel_id: PanelId,
    source: CopySource<'a>,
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
