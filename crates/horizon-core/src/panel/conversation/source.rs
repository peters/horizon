//! Per-panel [`ConversationSource`] state and worker rebuild coordination.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use horizon_conversation::reader::input_field::{AgentControls, AgentModeLabel};
use horizon_conversation::{
    AgentInputField, AgentKind, ConversationDocument, InterruptMarker, LineRange, ModelInfo, WhySummary,
};

use super::super::{PanelId, PanelKind};
use super::grid_copy::passed_rows_near_budget;
use super::paging::{HistoryGenerationChange, HistoryView, HistoryViewKey, PageRequestStatus, SourcePagingState};
use super::reading_position::ReadingState;
use super::retention::HistoryRetention;
use super::screen_read::ScreenRead;
use super::worker::{PagedTailRequest, SourceWorkerOutcome};
use super::{
    ConversationScrollTracker, ConversationWorker, GridSnapshot, RepaintHook, StopGuard, active_permission,
    active_question,
};
use crate::terminal::Terminal;

/// Minimum interval between conversation rebuilds for a single panel while
/// terminal output is streaming.
pub const CONVERSATION_MIN_BUILD_INTERVAL: Duration = Duration::from_millis(50);

/// Maximum number of person-attached file paths retained per panel for
/// conversation asset resolution.
pub const MAX_PANEL_ATTACHED_FILES: usize = 128;

/// Observed lifecycle of an agent panel's underlying program.
///
/// Decided from positive observation of a terminal or remote stream, never
/// from an absent terminal or an un-updated conversation source.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AgentProcessLife {
    /// No agent program has been observed yet (starting, restoring,
    /// restarting, connecting, or waiting for a home's first state).
    #[default]
    NotStarted,
    /// A live agent program has been observed and has not exited.
    Alive,
    /// A program was observed and exited, or its start failed with a known
    /// error.
    Ended,
}

impl AgentProcessLife {
    /// Observe the lifecycle of `terminal`.
    #[must_use]
    pub fn from_terminal(terminal: &Terminal) -> Self {
        if terminal.is_starting_placeholder() {
            Self::NotStarted
        } else if terminal.child_exited() {
            Self::Ended
        } else {
            Self::Alive
        }
    }
}

/// Reason why a panel has no active [`ConversationDocument`] and must show the
/// terminal fallback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConversationFallback {
    /// The panel is not one of the seven supported agent kinds.
    NotAnAgent,
    /// A full-screen program is using the terminal's alternate screen buffer.
    AlternateScreen,
    /// The reader examined the terminal and found no recognizable conversation.
    NoConversationForm,
    /// No conversation build has finished for this panel yet.
    NotBuiltYet,
    /// The home cannot send a document. Only the terminal mirror is available.
    Unavailable,
    /// The home confirmed that the agent of a mirrored panel exited.
    AgentExited,
    /// The agent of a mirrored panel asks for an approval, and the home does not send that
    /// request to the away device. The person answers in the terminal.
    ApprovalOpen,
}

/// Map a [`PanelKind`] to its [`horizon_conversation::AgentKind`], if any.
#[must_use]
pub const fn agent_kind_for_panel(kind: PanelKind) -> Option<AgentKind> {
    match kind {
        PanelKind::Claude => Some(AgentKind::Claude),
        PanelKind::Codex => Some(AgentKind::Codex),
        PanelKind::OpenCode => Some(AgentKind::OpenCode),
        PanelKind::Agy => Some(AgentKind::Agy),
        PanelKind::KiloCode => Some(AgentKind::KiloCode),
        PanelKind::Pi => Some(AgentKind::Pi),
        PanelKind::Grok => Some(AgentKind::Grok),
        PanelKind::Shell | PanelKind::Ssh | PanelKind::Command | PanelKind::Browser | PanelKind::Device => None,
    }
}

/// Per-panel conversation state that coordinates non-blocking rebuilds with
/// [`ConversationWorker`].
pub struct ConversationSource {
    panel_id: PanelId,
    agent_kind: Option<AgentKind>,
    alternate_screen: bool,
    continuity_epoch: u64,
    pub(super) process_life: AgentProcessLife,
    pub(super) scroll_tracker: ConversationScrollTracker,
    current_doc: Option<Arc<ConversationDocument>>,
    why_summary: Option<Arc<WhySummary>>,
    model_info: Option<ModelInfo>,
    last_known_model_info: Option<ModelInfo>,
    interrupt_marker: Option<InterruptMarker>,
    pub(super) controls: AgentControls,
    pub(super) screen_read: Option<ScreenRead>,
    last_submitted_terminal: Option<u64>,
    last_submitted_generation: Option<u64>,
    pending_generation: Option<u64>,
    last_submitted_at: Option<Instant>,
    next_request_seq: u64,
    last_applied_seq: u64,
    /// Reading position of the Conversation view, live and saved.
    pub(in crate::panel) reading: ReadingState,
    reply_tx: Option<Sender<SourceWorkerOutcome>>,
    reply_rx: Option<Receiver<SourceWorkerOutcome>>,
    repaint: Option<RepaintHook>,
    repaint_unchanged: Arc<AtomicBool>,
    attached_files: Vec<PathBuf>,
    attached_files_version: u64,
    stop_guard: StopGuard,
    paging: SourcePagingState,
    retention: HistoryRetention,
}

impl std::fmt::Debug for ConversationSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConversationSource")
            .field("panel_id", &self.panel_id)
            .field("agent_kind", &self.agent_kind)
            .field("alternate_screen", &self.alternate_screen)
            .field("process_life", &self.process_life)
            .field("revision", &self.revision())
            .field("fallback_reason", &self.fallback_reason())
            .finish_non_exhaustive()
    }
}

impl ConversationSource {
    /// Create a conversation source for `panel_id` of `panel_kind`.
    ///
    /// Starts no threads.
    #[must_use]
    pub fn new(panel_id: PanelId, panel_kind: PanelKind) -> Self {
        Self {
            panel_id,
            agent_kind: agent_kind_for_panel(panel_kind),
            alternate_screen: false,
            continuity_epoch: 0,
            process_life: AgentProcessLife::NotStarted,
            scroll_tracker: ConversationScrollTracker::default(),
            current_doc: None,
            why_summary: None,
            model_info: None,
            last_known_model_info: None,
            interrupt_marker: None,
            controls: AgentControls::default(),
            last_submitted_terminal: None,
            last_submitted_generation: None,
            pending_generation: None,
            last_submitted_at: None,
            screen_read: None,
            next_request_seq: 0,
            last_applied_seq: 0,
            reading: ReadingState::default(),
            reply_tx: None,
            reply_rx: None,
            repaint: None,
            repaint_unchanged: Arc::default(),
            attached_files: Vec::new(),
            attached_files_version: 0,
            stop_guard: StopGuard::new(),
            paging: SourcePagingState::new(),
            retention: HistoryRetention::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn set_test_paging_limits(
        &mut self,
        tail_window_lines: usize,
        page_lines: usize,
        max_older_pages: usize,
    ) {
        self.scroll_tracker.set_parse_window_override(tail_window_lines);
        self.paging.set_test_limits(page_lines, max_older_pages);
    }

    pub(crate) const fn next_request_seq(&self) -> u64 {
        self.next_request_seq
    }

    pub(crate) const fn last_applied_seq(&self) -> u64 {
        self.last_applied_seq
    }

    /// Whether the terminal dropped rows above its first retained row.
    #[cfg(test)]
    pub(crate) fn has_dropped_rows(&self) -> bool {
        self.scroll_tracker.min_surviving_hrow() > 0
    }

    #[cfg(test)]
    pub(crate) const fn has_merged_tail_prefix(&self) -> bool {
        self.paging.has_merged_tail_prefix()
    }

    /// Per-panel record of the last Stop, for the Stop window.
    #[must_use]
    pub const fn stop_guard(&self) -> &StopGuard {
        &self.stop_guard
    }

    /// Mutable accessor for this panel's Stop guard.
    pub fn stop_guard_mut(&mut self) -> &mut StopGuard {
        &mut self.stop_guard
    }

    /// Whether the latest conversation document has an active permission
    /// prompt, question card, or agent overlay open.
    #[must_use]
    pub fn has_active_card_or_overlay(&self) -> bool {
        let doc = self.current();
        active_permission(doc.as_deref()).is_some() || active_question(doc.as_deref()).is_some()
    }

    /// Record a file path dropped or pasted by the person in this panel.
    pub fn record_attached_file(&mut self, path: PathBuf) {
        if path.as_os_str().is_empty() {
            return;
        }
        if let Some(pos) = self.attached_files.iter().position(|existing| existing == &path) {
            if pos + 1 == self.attached_files.len() {
                return;
            }
            self.attached_files.remove(pos);
        } else if self.attached_files.len() >= MAX_PANEL_ATTACHED_FILES {
            self.attached_files.remove(0);
        }
        self.attached_files.push(path);
        self.attached_files_version = self.attached_files_version.saturating_add(1);
    }

    /// Local file paths attached by the person in this panel.
    #[must_use]
    pub fn attached_files(&self) -> &[PathBuf] {
        &self.attached_files
    }

    /// Monotonic counter incremented when [`Self::attached_files`] changes.
    #[must_use]
    pub const fn attached_files_version(&self) -> u64 {
        self.attached_files_version
    }

    /// Attach a repaint hook invoked by the worker thread only when a new
    /// document arrives for this panel.
    #[must_use]
    pub fn with_repaint_hook(mut self, hook: RepaintHook) -> Self {
        self.repaint = Some(hook);
        self
    }

    /// Set or clear the repaint hook for this panel.
    pub fn set_repaint_hook(&mut self, hook: Option<RepaintHook>) {
        self.repaint = hook;
    }

    /// Makes the next read that ends call the repaint hook, also when it did not change the document. For a caller
    /// that needs a settled document. Call it before the poll, so that a read cannot end in between.
    pub fn repaint_when_read(&self) {
        self.repaint_unchanged.store(true, Ordering::Release);
    }

    /// Whether a repaint hook is currently attached to this panel.
    #[must_use]
    pub const fn has_repaint_hook(&self) -> bool {
        self.repaint.is_some()
    }

    /// Agent kind recognized for this panel, or `None` for non-agent panels.
    #[must_use]
    pub const fn agent_kind(&self) -> Option<AgentKind> {
        self.agent_kind
    }

    /// Whether the panel's terminal was in alternate-screen mode on its last check.
    #[must_use]
    pub const fn is_alternate_screen(&self) -> bool {
        self.alternate_screen
    }

    /// Observed lifecycle of the panel's agent process.
    #[must_use]
    pub const fn process_life(&self) -> AgentProcessLife {
        self.process_life
    }

    /// Current model and effort level read from the agent's status or banner.
    #[must_use]
    pub const fn model_info(&self) -> Option<&ModelInfo> {
        self.model_info.as_ref()
    }

    /// Last known model and effort level observed on this panel in the current
    /// session, used as a display fallback when the startup banner scrolls out
    /// of the reader window and no transcript model is available yet.
    #[must_use]
    pub const fn last_known_model_info(&self) -> Option<&ModelInfo> {
        self.last_known_model_info.as_ref()
    }

    /// Trailing user-interrupt marker positively observed on the latest built
    /// snapshot, if any.
    #[must_use]
    pub const fn interrupt_marker(&self) -> Option<InterruptMarker> {
        self.interrupt_marker
    }

    /// Observed state of the agent's own terminal input field from the latest
    /// reader pass.
    #[must_use]
    pub const fn input_field(&self) -> &AgentInputField {
        &self.controls.input_field
    }

    /// The mode label drawn by this agent on the current terminal screen.
    /// No label survives a stale frame, a missing screen or a restart.
    /// This display hint grants no access and cannot confirm a change.
    #[must_use]
    pub fn observed_mode_label(&self, terminal: &Terminal) -> Option<AgentModeLabel> {
        if !self.has_settled_live_screen(terminal) {
            return None;
        }
        self.controls.mode_label
    }

    /// Untrusted dim prompt suggestion visible inside this agent's empty input
    /// box on the current terminal screen, if any.
    ///
    /// No suggestion survives a stale frame, a missing screen, an exited
    /// process, a fallback view, or a restart. Accept only this value; draw
    /// [`Self::last_prompt_suggestion`].
    #[must_use]
    pub fn observed_prompt_suggestion(&self, terminal: &Terminal) -> Option<&str> {
        if !self.has_settled_live_screen(terminal) {
            return None;
        }
        self.controls.prompt_suggestion.as_deref()
    }

    /// The prompt suggestion of the last completed read, for display only. It
    /// stays while a newer read or an older page is pending.
    #[must_use]
    pub fn last_prompt_suggestion(&self, terminal: &Terminal) -> Option<&str> {
        if !self.has_live_screen(terminal) {
            return None;
        }
        self.controls.prompt_suggestion.as_deref()
    }

    fn has_settled_live_screen(&self, terminal: &Terminal) -> bool {
        self.has_live_screen(terminal) && self.is_settled(terminal)
    }

    fn has_live_screen(&self, terminal: &Terminal) -> bool {
        self.last_submitted_terminal == Some(terminal.instance_id())
            && self.reply_rx.is_some()
            && self.process_life == AgentProcessLife::Alive
            && AgentProcessLife::from_terminal(terminal) == AgentProcessLife::Alive
            && self.fallback_reason().is_none()
    }

    /// Latest built live-tail conversation document when the panel is eligible
    /// to display conversation view (i.e. [`Self::fallback_reason`] is `None`).
    ///
    /// Always returns the live tail document only, never older loaded pages, so
    /// Device Sync publishing, composer cards, and working state remain isolated
    /// from scrollback paging (I4). Find counts the document that the view draws,
    /// on the find worker, and writes nothing to the source, the worker state or
    /// the paging state; its one effect on paging is holding older pages at the
    /// live bottom while the find bar is open with a non-empty query.
    #[must_use]
    pub fn current(&self) -> Option<Arc<ConversationDocument>> {
        if self.fallback_reason().is_some() {
            return None;
        }
        self.current_doc.as_ref().map(Arc::clone)
    }

    /// Cached session why summary computed on the conversation worker for the
    /// same revision as [`Self::current`].
    #[must_use]
    pub fn why_summary(&self) -> Option<Arc<WhySummary>> {
        if self.fallback_reason().is_some() {
            return None;
        }
        self.why_summary.as_ref().map(Arc::clone)
    }

    /// Composed conversation history view (loaded older pages plus the live
    /// tail) alongside its composite [`HistoryViewKey`] (`(tail_revision,
    /// history_generation)`), or `None` when [`Self::fallback_reason`] is set.
    ///
    /// Returns a worker-built `Arc<ConversationDocument>` in O(1) without
    /// running parsing, joining, or composition on the calling thread (I1–I3).
    #[must_use]
    pub fn history_view(&self) -> Option<HistoryView> {
        if self.fallback_reason().is_some() {
            return None;
        }
        let document = self.paging.history_doc()?;
        Some(HistoryView {
            key: self.history_view_key(),
            document,
        })
    }

    /// Composite key `(tail_revision, history_generation)` of the current
    /// history view (I3).
    #[must_use]
    pub fn history_view_key(&self) -> HistoryViewKey {
        HistoryViewKey {
            tail_revision: self.revision(),
            history_generation: self.paging.history_generation(),
        }
    }

    /// Monotonic generation bumped on every older-page load, release, cap
    /// eviction, width reflow, monotonic restart, or reset.
    #[must_use]
    pub const fn history_generation(&self) -> u64 {
        self.paging.history_generation()
    }

    /// Structured report of the latest `history_generation` change, including
    /// whether `BlockId`s stayed in the same coordinate space (U8).
    #[must_use]
    pub const fn last_history_generation_change(&self) -> Option<HistoryGenerationChange> {
        self.paging.last_generation_change()
    }

    /// Whether surviving scrollback exists above the oldest loaded line. A
    /// `/clear` is no limit: the older session can load as pages.
    #[must_use]
    pub fn has_more_history_above(&self) -> bool {
        self.fallback_reason().is_none() && self.paging.has_more_history_above()
    }

    /// Whether the first block continues an agent reply whose start is above
    /// the lines that the reader parses. No older history loads in this
    /// state: the Terminal view shows the lines above.
    #[must_use]
    pub fn reply_continues_from_above(&self) -> bool {
        self.fallback_reason().is_none() && self.paging.reply_continues_from_above()
    }

    /// Record the screen of a new snapshot. A visit to the alternate screen
    /// ends the proof that the next lines continue the last parsed lines.
    const fn note_screen(&mut self, alternate_screen: bool) {
        if alternate_screen && !self.alternate_screen {
            self.continuity_epoch = self.continuity_epoch.saturating_add(1);
        }
        self.alternate_screen = alternate_screen;
    }

    /// Whether the terminal still keeps each row since the conversation
    /// started, so the first line that can load is the true start.
    ///
    /// `false` after the scrollback dropped rows or became full. The value
    /// stays `false` until the terminal restarts.
    #[must_use]
    pub const fn history_start_is_kept(&self) -> bool {
        !self.retention.rows_dropped() && !self.retention.uncertain()
    }

    /// A width change or an exhausted row budget left the start unverified.
    #[must_use]
    pub const fn history_start_is_uncertain(&self) -> bool {
        self.retention.uncertain()
    }

    /// First line after a verified screen remnant, once the matching
    /// document reaches the start of the terminal grid.
    #[must_use]
    pub fn first_line_after_screen_clear(&self) -> Option<u64> {
        let lines = self.retention.retained_screen_lines(self.last_applied_seq)?;
        self.paging.loaded_grid_top_line()?.checked_add(lines)
    }

    /// Whether an older-page load or window-release job is currently queued or
    /// running on [`ConversationWorker`] for this panel.
    #[must_use]
    pub const fn is_page_job_in_flight(&self) -> bool {
        self.paging.is_page_job_in_flight()
    }

    /// Number of resident older history pages (excluding the live tail page).
    #[must_use]
    pub const fn older_page_count(&self) -> usize {
        self.paging.older_page_count()
    }

    /// Whether any older history beyond the raw live tail is currently loaded
    /// (either resident older pages or a merged tail prefix).
    #[must_use]
    pub fn has_older_history_loaded(&self) -> bool {
        self.fallback_reason().is_none() && self.paging.has_older_history_loaded()
    }

    /// Physical scrollback and live-screen rows covered by the currently loaded
    /// history view, in the same row units as [`Self::unloaded_older_rows`].
    #[must_use]
    pub fn loaded_history_rows(&self) -> usize {
        if self.fallback_reason().is_some() {
            return 0;
        }
        self.paging.loaded_history_rows()
    }

    /// Physical scrollback rows remaining unloaded above the oldest loaded
    /// page (`0` when the top of scrollback is loaded).
    #[must_use]
    pub fn unloaded_older_rows(&self) -> usize {
        if self.fallback_reason().is_some() {
            return 0;
        }
        self.paging.unloaded_older_rows()
    }

    /// Whether the source is waiting for the post-reflow or post-reset tail
    /// document from the worker before new page requests can be scheduled.
    #[must_use]
    pub const fn is_awaiting_post_reset_tail(&self) -> bool {
        self.paging.is_awaiting_post_reset_tail()
    }

    /// Starting absolute logical line of the oldest loaded page (or tail).
    #[must_use]
    pub const fn oldest_loaded_line(&self) -> Option<u64> {
        self.paging.oldest_loaded_line()
    }

    /// Loaded absolute line ranges in ascending order (older pages plus tail).
    #[must_use]
    pub fn loaded_page_ranges(&self) -> &[LineRange] {
        self.paging.loaded_page_ranges()
    }

    /// Command starts from the same worker snapshot as the loaded history.
    pub(crate) fn loaded_tool_lines(&self) -> &[u64] {
        self.paging.loaded_tool_lines()
    }

    /// Exact grid rows read under the terminal lock during the latest tail
    /// snapshot update.
    #[must_use]
    pub const fn last_tail_lock_rows_read(&self) -> usize {
        self.scroll_tracker.last_lock_rows_read()
    }

    /// Exact grid rows read under the terminal lock during the latest older
    /// page copy request.
    #[must_use]
    pub const fn last_page_lock_rows_read(&self) -> usize {
        self.paging.last_page_lock_rows_read()
    }

    /// Copy one bounded older scrollback page under the terminal lock and
    /// schedule parsing, joining, and composition on `worker`.
    pub fn request_older_page(&mut self, terminal: &Terminal, worker: &ConversationWorker) -> PageRequestStatus {
        if self.fallback_reason().is_some() || self.agent_kind.is_none() {
            return PageRequestStatus::NoMoreHistory;
        }
        let reply_tx = self.ensure_channel();
        self.paging.request_older_page(
            self.panel_id,
            super::paging::CopySource::Terminal(terminal),
            &self.scroll_tracker,
            self.last_submitted_generation,
            worker,
            reply_tx,
            self.repaint.clone(),
        )
    }

    /// Request loading the history page containing absolute `line`.
    ///
    /// Returns [`PageRequestStatus::AlreadyLoaded`] when `line` is already
    /// loaded, [`PageRequestStatus::Scheduled`] after scheduling one bounded
    /// worker job stepping toward `line` (either above the oldest loaded page
    /// or across a previously released gap), [`PageRequestStatus::InFlight`]
    /// when a page job is already running, or [`PageRequestStatus::NotLoaded`]
    /// when `line` is unreachable or cannot be scheduled yet.
    pub fn request_page_containing(
        &mut self,
        line: u64,
        terminal: &Terminal,
        worker: &ConversationWorker,
    ) -> PageRequestStatus {
        if self.fallback_reason().is_some() || self.agent_kind.is_none() {
            return PageRequestStatus::NotLoaded;
        }
        let reply_tx = self.ensure_channel();
        self.paging.request_page_containing(
            line,
            self.panel_id,
            super::paging::CopySource::Terminal(terminal),
            &self.scroll_tracker,
            self.last_submitted_generation,
            worker,
            reply_tx,
            self.repaint.clone(),
        )
    }

    /// Schedule a worker job to release all loaded older pages that do not
    /// overlap `keep_range` (never releasing pages overlapping `keep_range` or
    /// the live tail page) and recompose the history view off the UI thread
    /// (I2, I5).
    pub fn release_outside(&mut self, keep_range: LineRange, worker: &ConversationWorker) -> bool {
        if self.agent_kind.is_none() {
            return false;
        }
        let reply_tx = self.ensure_channel();
        self.paging
            .schedule_release(self.panel_id, keep_range, 0, worker, reply_tx, self.repaint.clone())
    }

    /// Schedule a worker job to enforce the page-window memory bound around
    /// `keep_range`, retaining at most `max_older_pages` older pages (capped
    /// at the source's configured window limit) and never releasing `keep_range`
    /// or the live tail page (I2, I5).
    pub fn enforce_history_window(
        &mut self,
        keep_range: LineRange,
        max_older_pages: usize,
        worker: &ConversationWorker,
    ) -> bool {
        if self.agent_kind.is_none() {
            return false;
        }
        let reply_tx = self.ensure_channel();
        self.paging.schedule_release(
            self.panel_id,
            keep_range,
            max_older_pages,
            worker,
            reply_tx,
            self.repaint.clone(),
        )
    }

    /// Monotonic revision of the latest built document, or `0` if none has been
    /// built yet.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.current_doc.as_ref().map_or(0, |doc| doc.revision)
    }

    /// Why this panel currently cannot display a conversation, or `None` when
    /// [`Self::current`] holds a valid conversation document.
    #[must_use]
    pub fn fallback_reason(&self) -> Option<ConversationFallback> {
        if self.agent_kind.is_none() {
            return Some(ConversationFallback::NotAnAgent);
        }
        if self.alternate_screen {
            return Some(ConversationFallback::AlternateScreen);
        }
        match &self.current_doc {
            None => Some(ConversationFallback::NotBuiltYet),
            Some(doc) if doc.has_conversation_form || self.shows_start_page() => None,
            Some(_) => Some(ConversationFallback::NoConversationForm),
        }
    }

    /// Drain any finished documents and page results from the worker without
    /// blocking.
    ///
    /// Returns `true` if a new or updated tail or history view document was
    /// applied.
    pub fn poll(&mut self) -> bool {
        let Some(rx) = &self.reply_rx else {
            return false;
        };
        let mut applied_change = false;
        let mut disconnected = false;
        loop {
            match rx.try_recv() {
                Ok(SourceWorkerOutcome::Tail { outcome, paged, read }) => {
                    if paged.reset_epoch == self.paging.reset_epoch() && outcome.request_seq >= self.last_applied_seq {
                        self.last_applied_seq = outcome.request_seq;
                        self.screen_read = read;
                        let is_first = self.current_doc.is_none();
                        self.current_doc = Some(outcome.document);
                        self.why_summary = Some(outcome.why_summary);
                        if let Some(info) = &outcome.model_info {
                            self.last_known_model_info = Some(info.clone());
                        }
                        self.model_info = outcome.model_info;
                        self.interrupt_marker = outcome.interrupt_marker;
                        self.controls = outcome.controls;
                        let history_changed = self.paging.apply_tail_outcome(*paged);
                        if is_first || outcome.changed || history_changed {
                            applied_change = true;
                        }
                    }
                }
                Ok(SourceWorkerOutcome::Page(page_outcome)) => {
                    if self.paging.apply_page_outcome(page_outcome) {
                        applied_change = true;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
        if disconnected {
            self.reply_rx = None;
            self.reply_tx = None;
            self.paging.close(self.panel_id, None);
        }
        applied_change
    }

    /// Poll finished documents and, if this panel is visible in conversation
    /// view and its terminal generation changed, submit a coalesced rebuild.
    pub fn update(
        &mut self,
        terminal: &Terminal,
        worker: &ConversationWorker,
        visible: bool,
        in_conversation_view: bool,
    ) {
        self.update_at(terminal, worker, visible, in_conversation_view, Instant::now());
    }

    /// Deterministic variant of [`Self::update`] using an explicit `now` clock.
    pub fn update_at(
        &mut self,
        terminal: &Terminal,
        worker: &ConversationWorker,
        visible: bool,
        in_conversation_view: bool,
        now: Instant,
    ) {
        let _ = self.poll();
        self.process_life = AgentProcessLife::from_terminal(terminal);

        let Some(agent_kind) = self.agent_kind else {
            return;
        };
        let generation = terminal.content_generation();
        let is_new = self.last_submitted_generation != Some(generation) || self.scroll_tracker.has_new_sent_pictures();
        let needs_tail = visible && in_conversation_view && is_new;
        let throttled = self
            .last_submitted_at
            .is_some_and(|last_at| now.saturating_duration_since(last_at) < CONVERSATION_MIN_BUILD_INTERVAL);
        if !needs_tail || throttled {
            self.retention.observe(terminal, self.next_request_seq);
            if needs_tail {
                self.pending_generation = Some(generation);
            }
            return;
        }

        let read = Some(ScreenRead::start(terminal, now));
        let snapshot = self
            .retention
            .snapshot(terminal, generation, self.next_request_seq, &mut self.scroll_tracker);
        self.retention
            .record_min_surviving_hrow(self.scroll_tracker.min_surviving_hrow());
        self.note_screen(snapshot.is_alternate_screen());
        self.last_submitted_terminal = Some(terminal.instance_id());
        self.last_submitted_generation = Some(generation);
        self.pending_generation = None;

        if self.alternate_screen {
            return;
        }

        self.paging
            .handle_tracker_transition(self.panel_id, snapshot.transition(), worker);

        let reply_tx = self.ensure_channel();
        self.next_request_seq = self.next_request_seq.saturating_add(1);
        let req = PagedTailRequest {
            panel_id: self.panel_id,
            request_seq: self.next_request_seq,
            reset_epoch: self.paging.reset_epoch(),
            continuity_epoch: self.continuity_epoch,
            max_older_pages: self.paging.max_older_pages(),
            agent_kind,
            snapshot,
            read,
            reply_tx,
            repaint: self.repaint.clone(),
            repaint_unchanged: Arc::clone(&self.repaint_unchanged),
        };

        if worker.submit_paged_tail(req) {
            self.last_submitted_at = Some(now);
        } else {
            // Queue was full; retry on a later frame.
            self.last_submitted_generation = None;
            self.pending_generation = Some(generation);
        }
    }

    /// Sync-publisher adapter: copy one bounded scrollback page from a
    /// [`crate::terminal::SyncTerminalHandle`] toward the page that contains
    /// `line`, and schedule parsing on `worker`. The page is above the oldest
    /// loaded page or inside a gap between two loaded pages.
    ///
    /// `tracker` and `tracked_generation` belong to the caller, which made
    /// every snapshot that [`Self::submit_tracked_snapshot`] received. The
    /// page then gets its line numbers from the tracker that numbers the live
    /// tail. Returns [`PageRequestStatus::NoMoreHistory`] only when paging is
    /// not available for this panel.
    pub(crate) fn request_page_containing_with_tracker(
        &mut self,
        line: u64,
        handle: &crate::terminal::SyncTerminalHandle,
        tracker: &ConversationScrollTracker,
        tracked_generation: Option<u64>,
        worker: &ConversationWorker,
    ) -> PageRequestStatus {
        if self.fallback_reason().is_some() || self.agent_kind.is_none() {
            return PageRequestStatus::NoMoreHistory;
        }
        let reply_tx = self.ensure_channel();
        self.paging.request_page_containing(
            line,
            self.panel_id,
            super::paging::CopySource::SyncHandle(handle),
            tracker,
            tracked_generation,
            worker,
            reply_tx,
            self.repaint.clone(),
        )
    }

    /// Sync-publisher adapter: take one live-tail snapshot that the caller
    /// extracted with its own [`ConversationScrollTracker`], so older pages
    /// are served off the UI thread with the same invariants as local panels.
    ///
    /// This source never extracts in this mode. The caller must pass every
    /// snapshot of its tracker in order, because each one carries a tracker
    /// transition. Returns `false` when the worker did not take the snapshot;
    /// the caller must then call [`Self::reset`] before the next snapshot.
    pub(crate) fn submit_tracked_snapshot(
        &mut self,
        snapshot: GridSnapshot,
        process_life: AgentProcessLife,
        worker: &ConversationWorker,
        now: Instant,
    ) -> bool {
        let _ = self.poll();
        self.process_life = process_life;
        self.last_submitted_terminal = None;
        let Some(agent_kind) = self.agent_kind else {
            return true;
        };
        self.note_screen(snapshot.is_alternate_screen());
        if self.alternate_screen {
            return true;
        }
        self.paging
            .handle_tracker_transition(self.panel_id, snapshot.transition(), worker);
        let reply_tx = self.ensure_channel();
        self.next_request_seq = self.next_request_seq.saturating_add(1);
        let req = PagedTailRequest {
            panel_id: self.panel_id,
            request_seq: self.next_request_seq,
            reset_epoch: self.paging.reset_epoch(),
            continuity_epoch: self.continuity_epoch,
            max_older_pages: self.paging.max_older_pages(),
            agent_kind,
            snapshot,
            read: None,
            reply_tx,
            repaint: self.repaint.clone(),
            repaint_unchanged: Arc::clone(&self.repaint_unchanged),
        };
        let submitted = worker.submit_paged_tail(req);
        if submitted {
            self.last_submitted_at = Some(now);
        }
        submitted
    }

    /// Clear generation tracking after the panel swaps in a fresh [`Terminal`]
    /// (for example when an asynchronous panel start attaches its live PTY),
    /// because the new terminal's generation counter starts at zero and can
    /// collide with the placeholder terminal's last submitted generation.
    pub(in crate::panel) fn reset_generation_tracking(&mut self) {
        self.last_submitted_terminal = None;
        self.last_submitted_generation = None;
        self.pending_generation = None;
    }

    /// Let the next visible update submit an outstanding redraw without
    /// waiting for the normal streaming interval. This does not mark the
    /// screen as read. Input still requires a settled worker result.
    pub fn prioritize_pending_read(&mut self) {
        if self.pending_generation.is_some() {
            self.last_submitted_at = None;
        }
    }

    /// Remaining delay before a throttled terminal change should trigger the
    /// next [`Self::update`] call, or `None` when nothing is throttled.
    #[must_use]
    pub fn next_rebuild_delay(&self, now: Instant) -> Option<Duration> {
        self.pending_generation?;
        let elapsed = self.last_submitted_at.map_or(CONVERSATION_MIN_BUILD_INTERVAL, |last| {
            now.saturating_duration_since(last)
        });
        Some(CONVERSATION_MIN_BUILD_INTERVAL.saturating_sub(elapsed))
    }

    /// Whether the conversation document reflects `terminal`'s current
    /// generation with no throttled or in-flight worker rebuilds or page jobs
    /// remaining.
    #[must_use]
    pub fn is_settled(&self, terminal: &Terminal) -> bool {
        self.pending_generation.is_none()
            && self.last_applied_seq == self.next_request_seq
            && self.last_submitted_generation == Some(terminal.content_generation())
            && !self.paging.is_page_job_in_flight()
    }

    /// Whether so many rows passed since the last read that a later read can miss some. Never waits for the
    /// terminal lock: a busy lock also gives `true`, because output runs at this moment and one skipped check can lose
    /// the rows.
    pub(super) fn read_falls_behind(&self, terminal: &Terminal) -> bool {
        terminal
            .try_with_term_lock(|term| passed_rows_near_budget(term, &self.scroll_tracker))
            .unwrap_or(true)
    }

    /// Reset conversation state for a restarted terminal on this panel.
    pub fn reset(&mut self, worker: Option<&ConversationWorker>) {
        self.alternate_screen = false;
        self.process_life = AgentProcessLife::NotStarted;
        self.scroll_tracker.reset();
        self.retention.reset();
        self.current_doc = None;
        self.screen_read = None;
        self.why_summary = None;
        self.interrupt_marker = None;
        self.controls = AgentControls::default();
        self.reset_generation_tracking();
        self.last_submitted_at = None;
        self.reply_tx = None;
        self.reply_rx = None;
        self.stop_guard.reset();
        self.paging.reset_for_terminal_restart(self.panel_id, worker);
        if let Some(worker) = worker {
            worker.cancel_panel(self.panel_id);
        }
    }

    /// Cancel any queued build or page job for this panel and drop its result
    /// channel.
    pub fn close(&mut self, worker: &ConversationWorker) {
        self.last_submitted_terminal = None;
        self.reply_tx = None;
        self.reply_rx = None;
        self.paging.close(self.panel_id, Some(worker));
        worker.cancel_panel(self.panel_id);
    }

    fn ensure_channel(&mut self) -> Sender<SourceWorkerOutcome> {
        if let Some(tx) = &self.reply_tx {
            return tx.clone();
        }
        let (tx, rx) = mpsc::channel();
        self.reply_tx = Some(tx.clone());
        self.reply_rx = Some(rx);
        tx
    }
}
