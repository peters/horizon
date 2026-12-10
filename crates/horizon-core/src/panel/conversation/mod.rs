//! Per-panel conversation source backed by a single application-wide worker
//! thread.
//!
//! The UI thread only checks the terminal's atomic content generation, enforces
//! a per-panel minimum rebuild interval, copies a compact cell snapshot under a
//! short lock, and polls finished [`ConversationDocument`]s through a
//! non-blocking channel.

mod anchors;
pub mod composer;
pub mod composer_keys;
pub mod composer_messages;
mod extract;
mod find;
mod find_worker;
mod grid_copy;
pub mod model_picker;
mod scroll_tracker;
pub mod stop_guard;
pub mod stop_recovery;
mod worker;
pub mod write_machine;

#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use horizon_conversation::{AgentInputField, AgentKind, ConversationDocument, InterruptMarker, ModelInfo};
use serde::{Deserialize, Serialize};

use super::{Panel, PanelId, PanelKind};
use crate::terminal::Terminal;

/// Presentation mode of an agent panel when `features.conversation_view` is on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelView {
    #[default]
    Terminal,
    Conversation,
}

impl PanelKind {
    /// Corresponding conversation-reader agent kind, or `None` for non-agent panels.
    #[must_use]
    pub const fn conversation_agent_kind(self) -> Option<AgentKind> {
        agent_kind_for_panel(self)
    }
}

impl Panel {
    /// Explicit per-panel view choice persisted across restarts, if set.
    #[must_use]
    pub const fn view_override(&self) -> Option<PanelView> {
        self.view_override
    }

    /// Active view for this panel given whether `features.conversation_view` is on.
    ///
    /// Returns [`PanelView::Terminal`] whenever the feature flag is off or the
    /// panel kind has no conversation reader.
    #[must_use]
    pub const fn effective_view(&self, conversation_view_enabled: bool) -> PanelView {
        if !conversation_view_enabled || self.kind.conversation_agent_kind().is_none() {
            return PanelView::Terminal;
        }
        match self.view_override {
            Some(view) => view,
            None => PanelView::Conversation,
        }
    }

    /// Record an explicit view choice for an agent panel.
    ///
    /// Returns `true` if the panel's active view changed. Non-agent panels and
    /// no-op requests that match the panel's current view return `false`.
    /// Latches Conversation view entry for both the view being left and the
    /// view being entered.
    pub fn set_view(&mut self, view: PanelView) -> bool {
        if self.kind.conversation_agent_kind().is_none() {
            return false;
        }
        let _ = self.latch_conversation_view_entry(true);
        if self.effective_view(true) == view {
            return false;
        }
        self.view_override = Some(view);
        let _ = self.latch_conversation_view_entry(true);
        true
    }

    /// Toggle between Conversation and Terminal views on an eligible agent panel.
    ///
    /// Returns the new view when toggled, or `None` when the flag is off or
    /// the panel is not an agent panel.
    pub fn toggle_view(&mut self, conversation_view_enabled: bool) -> Option<PanelView> {
        if !conversation_view_enabled || self.kind.conversation_agent_kind().is_none() {
            return None;
        }
        let next = match self.effective_view(conversation_view_enabled) {
            PanelView::Conversation => PanelView::Terminal,
            PanelView::Terminal => PanelView::Conversation,
        };
        let _ = self.set_view(next);
        Some(next)
    }

    /// Latch `conversation_view_entered` whenever this panel's effective view
    /// is [`PanelView::Conversation`].
    ///
    /// This is the sole writer of `conversation_view_entered`. Once latched,
    /// the flag never resets to `false` for the life of the panel.
    const fn latch_conversation_view_entry(&mut self, conversation_view_enabled: bool) -> bool {
        if matches!(self.effective_view(conversation_view_enabled), PanelView::Conversation) {
            self.conversation_view_entered = true;
        }
        self.has_opened_conversation(conversation_view_enabled)
    }

    /// Whether this panel is in or has entered Conversation view during this
    /// session, given whether `features.conversation_view` is enabled.
    #[must_use]
    pub const fn has_opened_conversation(&self, conversation_view_enabled: bool) -> bool {
        self.kind.conversation_agent_kind().is_some()
            && (self.conversation_view_entered
                || matches!(self.effective_view(conversation_view_enabled), PanelView::Conversation))
    }

    /// Build the PTY size policy inputs for this panel, latching Conversation
    /// view entry whenever the panel's effective view is Conversation.
    ///
    /// Populates `mirror_dimensions` for synced away panels and
    /// `locked_dimensions` when `resize_locked` is active (remote
    /// Fit-to-This-Device lease) so [`crate::terminal::resolve_pty_grid_size`]
    /// applies the full precedence order in one place.
    #[must_use]
    pub fn pty_size_policy(
        &mut self,
        conversation_view_enabled: bool,
        pty_width_mode: crate::config::ConversationPtyWidthMode,
        resize_locked: bool,
    ) -> crate::terminal::PtySizePolicy {
        let has_opened_conversation = self.latch_conversation_view_entry(conversation_view_enabled);
        let mirror_dimensions = self
            .terminal()
            .and_then(crate::terminal::Terminal::mirror_dimensions)
            .map(|(rows, cols)| crate::terminal::TerminalGridSize::new(rows, cols));
        let locked_dimensions = if resize_locked {
            self.terminal()
                .map(|terminal| crate::terminal::TerminalGridSize::new(terminal.rows(), terminal.cols()))
        } else {
            None
        };
        crate::terminal::PtySizePolicy {
            view: self.effective_view(conversation_view_enabled),
            conversation_view_enabled,
            pty_width_mode,
            has_conversation_reader: self.kind.conversation_agent_kind().is_some(),
            has_opened_conversation,
            mirror_dimensions,
            locked_dimensions,
        }
    }

    /// Conversation source for this panel.
    #[must_use]
    pub const fn conversation(&self) -> &ConversationSource {
        &self.conversation
    }

    /// Mutable accessor for this panel's conversation source.
    pub fn conversation_mut(&mut self) -> &mut ConversationSource {
        &mut self.conversation
    }

    /// Per-panel record of the last Stop, for the Stop window.
    #[must_use]
    pub const fn stop_guard(&self) -> &StopGuard {
        self.conversation.stop_guard()
    }

    /// Mutable accessor for this panel's Stop guard.
    pub fn stop_guard_mut(&mut self) -> &mut StopGuard {
        self.conversation.stop_guard_mut()
    }

    /// Update this panel's conversation source against its live terminal, if any.
    pub fn update_conversation(&mut self, worker: &ConversationWorker, visible: bool, in_conversation_view: bool) {
        if let Some(terminal) = self.content.terminal() {
            self.conversation
                .update(terminal, worker, visible, in_conversation_view);
        }
    }

    /// Deterministic variant of [`Self::update_conversation`] using an explicit `now` clock.
    pub fn update_conversation_at(
        &mut self,
        worker: &ConversationWorker,
        visible: bool,
        in_conversation_view: bool,
        now: Instant,
    ) {
        if let Some(terminal) = self.content.terminal() {
            self.conversation
                .update_at(terminal, worker, visible, in_conversation_view, now);
        }
    }

    /// Whether this panel's conversation view has built and applied the latest
    /// terminal generation with no throttled or in-flight worker rebuilds.
    #[must_use]
    pub fn conversation_is_settled(&self) -> bool {
        self.content
            .terminal()
            .is_some_and(|terminal| self.conversation.is_settled(terminal))
    }

    /// Record a local file path that the person dropped or pasted into this panel.
    ///
    /// Bounded by [`MAX_PANEL_ATTACHED_FILES`]; older entries drop off the front
    /// when the cap is reached.
    pub fn record_attached_file(&mut self, path: PathBuf) {
        self.conversation.record_attached_file(path);
    }

    /// Local file paths attached by the person in this panel (dropped or pasted).
    #[must_use]
    pub fn attached_files(&self) -> &[PathBuf] {
        self.conversation.attached_files()
    }

    /// Monotonic counter incremented whenever [`Self::attached_files`] changes.
    #[must_use]
    pub const fn attached_files_version(&self) -> u64 {
        self.conversation.attached_files_version()
    }
}

pub use composer::{
    CardNoticeTone, CheckedWriteSequence, CheckedWriteStep, ComposerKeyClass, ComposerKeyRule, ComposerKeyWrite,
    ComposerVisibleMessages, ComposerWriteOutcome, DelayedTerminalWrites, DelayedWriteDecision, DueDelayedWrite,
    ExpectedPanelStates, MAX_CLEAR_PRESSES_PER_ROUND, MAX_CLEAR_ROUNDS, PanelAgentState, RemoteTerminalInputKind,
    STOP_CLEAR_BYTE, STOP_CLEAR_OBSERVE_STEP, STOP_RESTORE_OBSERVE_WINDOW, StepAdvanceOutcome, StopPromptRecovery,
    StopRecoveryStep, active_permission, active_question, check_input_field_for_composer_send, clear_bytes_for_lines,
    clear_presses_for_lines, derive_agent_state, derive_agent_state_with_status, field_text_is_sent_prefix,
    field_text_matches_sent, interrupt_bytes_for_agent, plan_composer_action, plan_composer_action_with_context,
    plan_composer_action_with_prompt, plan_composer_key_rule, plan_composer_messages, plan_forwarded_key,
    plan_panel_submit, plan_panel_submit_with_input_field, plan_permission_option_bytes, plan_question_option_bytes,
    plan_question_skip_bytes, plan_question_submit_bytes, plan_question_tab_switch_bytes, strip_bracketed_paste,
    validate_delayed_submit_write, validate_remote_raw_bytes, validate_remote_raw_bytes_with_input_field,
    validate_step,
};
pub use extract::{
    CONVERSATION_MAX_CELLS_PER_LINE, CONVERSATION_MAX_COMBINING_SCALARS, CONVERSATION_MAX_LINK_BYTES,
    CONVERSATION_MAX_LINKS_PER_SNAPSHOT, CONVERSATION_MAX_LOCK_CELLS, CONVERSATION_MAX_SNAPSHOT_ROWS,
    CONVERSATION_PARSE_WINDOW, GridSnapshot, conversation_lock_row_budget, extract_grid_snapshot,
    extract_grid_snapshot_from_term, extract_terminal_lines,
};
pub use find::{
    BlockHits, BlockLines, FIND_QUERY_MAX_CHARS, FindCounts, FindQuery, FindQueryError, FindRole, block_lines,
    count_matches, text_matches,
};
pub use find_worker::{ConversationFindWorker, FindOutcome, FindRequest};
pub use model_picker::{
    EffortChoice, MAX_CATALOG_LABEL_CHARS, MAX_MODEL_LABEL_MATCH_CHARS, MODEL_CHANGE_FAILURE_WINDOW,
    MODEL_CHANGE_SETTLE_WINDOW, ModelChangeState, ModelChipState, ModelPickerRequest, ModelRowAction, ModelSelection,
    ModelSwitchDecision, ModelSwitchInput, ModelSwitchRefusal, chip_state, current_label, decide_model_switch,
    effective_selection, effort_choices, effort_for_model_change, effort_name, main_models, match_current_label,
    model_switch_state_refusal, model_switch_step_state_allowed, more_models, option_name, plain_effort_name,
    row_action,
};
pub use scroll_tracker::ConversationScrollTracker;
pub use stop_guard::{
    InterruptDecision, InterruptPath, OutgoingPanelAction, STOP_FALLBACK_RELEASE_AFTER, STOP_POST_COOLDOWN, StopGuard,
    active_status_text, classify_interrupt_like_action, decide_interrupt, is_interrupt_like_terminal_bytes,
};
pub use worker::{CONVERSATION_WORKER_QUEUE_LIMIT, ConversationWorker, RepaintHook};

pub(crate) use worker::{BuildOutcome, BuildRequest};

/// Minimum interval between conversation rebuilds for a single panel while
/// terminal output is streaming.
pub const CONVERSATION_MIN_BUILD_INTERVAL: Duration = Duration::from_millis(50);

/// Maximum number of person-attached file paths retained per panel for
/// conversation asset resolution.
pub const MAX_PANEL_ATTACHED_FILES: usize = 128;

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
    process_alive: bool,
    scroll_tracker: ConversationScrollTracker,
    current_doc: Option<Arc<ConversationDocument>>,
    model_info: Option<ModelInfo>,
    interrupt_marker: Option<InterruptMarker>,
    input_field: AgentInputField,
    last_submitted_generation: Option<u64>,
    pending_generation: Option<u64>,
    last_submitted_at: Option<Instant>,
    next_request_seq: u64,
    last_applied_seq: u64,
    reply_tx: Option<Sender<BuildOutcome>>,
    reply_rx: Option<Receiver<BuildOutcome>>,
    repaint: Option<RepaintHook>,
    attached_files: Vec<PathBuf>,
    attached_files_version: u64,
    stop_guard: StopGuard,
}

impl std::fmt::Debug for ConversationSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConversationSource")
            .field("panel_id", &self.panel_id)
            .field("agent_kind", &self.agent_kind)
            .field("alternate_screen", &self.alternate_screen)
            .field("process_alive", &self.process_alive)
            .field("revision", &self.revision())
            .field("fallback_reason", &self.fallback_reason())
            .finish_non_exhaustive()
    }
}

impl ConversationSource {
    /// Create a conversation source for `panel_id` of `panel_kind`.
    ///
    /// Performs no heap allocations and starts no threads.
    #[must_use]
    pub fn new(panel_id: PanelId, panel_kind: PanelKind) -> Self {
        Self {
            panel_id,
            agent_kind: agent_kind_for_panel(panel_kind),
            alternate_screen: false,
            process_alive: false,
            scroll_tracker: ConversationScrollTracker::default(),
            current_doc: None,
            model_info: None,
            interrupt_marker: None,
            input_field: AgentInputField::Unavailable,
            last_submitted_generation: None,
            pending_generation: None,
            last_submitted_at: None,
            next_request_seq: 0,
            last_applied_seq: 0,
            reply_tx: None,
            reply_rx: None,
            repaint: None,
            attached_files: Vec::new(),
            attached_files_version: 0,
            stop_guard: StopGuard::new(),
        }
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

    /// Whether the panel's agent process was alive on its last check.
    #[must_use]
    pub const fn is_process_alive(&self) -> bool {
        self.process_alive
    }

    /// Current model and effort level read from the agent's status or banner.
    #[must_use]
    pub const fn model_info(&self) -> Option<&ModelInfo> {
        self.model_info.as_ref()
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
        &self.input_field
    }

    /// Latest built conversation document when the panel is eligible to display
    /// conversation view (i.e. [`Self::fallback_reason`] is `None`).
    #[must_use]
    pub fn current(&self) -> Option<Arc<ConversationDocument>> {
        if self.fallback_reason().is_some() {
            return None;
        }
        self.current_doc.as_ref().map(Arc::clone)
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
            Some(doc) if !doc.has_conversation_form => Some(ConversationFallback::NoConversationForm),
            Some(_) => None,
        }
    }

    /// Drain any finished documents from the worker without blocking.
    ///
    /// Returns `true` if a new or updated document was applied.
    pub fn poll(&mut self) -> bool {
        let Some(rx) = &self.reply_rx else {
            return false;
        };
        let mut applied_change = false;
        let mut disconnected = false;
        loop {
            match rx.try_recv() {
                Ok(outcome) => {
                    if outcome.request_seq >= self.last_applied_seq {
                        self.last_applied_seq = outcome.request_seq;
                        let is_first = self.current_doc.is_none();
                        self.current_doc = Some(outcome.document);
                        self.model_info = outcome.model_info;
                        self.interrupt_marker = outcome.interrupt_marker;
                        self.input_field = outcome.input_field;
                        if is_first || outcome.changed {
                            applied_change = true;
                        }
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
        self.process_alive = !terminal.child_exited();

        let Some(agent_kind) = self.agent_kind else {
            return;
        };
        if !visible || !in_conversation_view {
            return;
        }

        let generation = terminal.content_generation();
        if self.last_submitted_generation == Some(generation) {
            return;
        }

        if let Some(last_at) = self.last_submitted_at
            && now.saturating_duration_since(last_at) < CONVERSATION_MIN_BUILD_INTERVAL
        {
            self.pending_generation = Some(generation);
            return;
        }

        let snapshot = extract_grid_snapshot(terminal, &mut self.scroll_tracker);
        self.alternate_screen = snapshot.is_alternate_screen();
        self.last_submitted_generation = Some(generation);
        self.pending_generation = None;

        if self.alternate_screen {
            return;
        }

        let reply_tx = self.ensure_channel();
        self.next_request_seq = self.next_request_seq.saturating_add(1);
        let req = BuildRequest {
            panel_id: self.panel_id,
            request_seq: self.next_request_seq,
            agent_kind,
            snapshot,
            reply_tx,
            repaint: self.repaint.clone(),
        };

        if worker.submit(req) {
            self.last_submitted_at = Some(now);
        } else {
            // Queue was full; retry on a later frame.
            self.last_submitted_generation = None;
            self.pending_generation = Some(generation);
        }
    }

    /// Clear generation tracking after the panel swaps in a fresh [`Terminal`]
    /// (for example when an asynchronous panel start attaches its live PTY),
    /// because the new terminal's generation counter starts at zero and can
    /// collide with the placeholder terminal's last submitted generation.
    pub(in crate::panel) fn reset_generation_tracking(&mut self) {
        self.last_submitted_generation = None;
        self.pending_generation = None;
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
    /// generation with no throttled or in-flight worker rebuilds remaining.
    #[must_use]
    pub fn is_settled(&self, terminal: &Terminal) -> bool {
        self.pending_generation.is_none()
            && self.last_applied_seq == self.next_request_seq
            && self.last_submitted_generation == Some(terminal.content_generation())
    }

    /// Reset conversation state for a restarted terminal on this panel.
    pub fn reset(&mut self, worker: Option<&ConversationWorker>) {
        self.alternate_screen = false;
        self.scroll_tracker.reset();
        self.current_doc = None;
        self.interrupt_marker = None;
        self.input_field = AgentInputField::Unavailable;
        self.last_submitted_generation = None;
        self.pending_generation = None;
        self.last_submitted_at = None;
        self.reply_tx = None;
        self.reply_rx = None;
        self.stop_guard.reset();
        if let Some(worker) = worker {
            worker.cancel_panel(self.panel_id);
        }
    }

    /// Cancel any queued build for this panel and drop its result channel.
    pub fn close(&mut self, worker: &ConversationWorker) {
        self.reply_tx = None;
        self.reply_rx = None;
        worker.cancel_panel(self.panel_id);
    }

    fn ensure_channel(&mut self) -> Sender<BuildOutcome> {
        if let Some(tx) = &self.reply_tx {
            return tx.clone();
        }
        let (tx, rx) = mpsc::channel();
        self.reply_tx = Some(tx.clone());
        self.reply_rx = Some(rx);
        tx
    }
}
