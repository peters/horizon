//! Per-panel conversation source backed by a single application-wide worker
//! thread.
//!
//! The UI thread only checks the terminal's atomic content generation, enforces
//! a per-panel minimum rebuild interval, copies a compact cell snapshot under a
//! short lock, and polls finished [`horizon_conversation::ConversationDocument`]s through a
//! non-blocking channel.

mod anchors;
mod clear_context;
pub(crate) mod command_menu;
pub mod composer;
pub mod composer_keys;
pub mod composer_messages;
mod copy_text;
mod covered_rows;
mod extract;
mod find;
mod find_worker;
mod free_field;
mod grid_copy;
mod live_line;
mod live_menu;
pub mod message_queue;
pub mod model_picker;
mod model_switch_gate;
mod model_switch_wait;
pub(crate) mod paging;
pub(crate) mod permission_decision;
pub mod question_plan;
mod reading_position;
mod retention;
mod screen_read;
mod scroll_tracker;
mod sent_cards;
mod source;
mod source_queue;
mod start_page;
pub mod stop_guard;
pub mod stop_recovery;
pub(crate) mod take_back;
mod text_size;
mod transcript_view;
mod waiting_dialog;
mod why_summaries;
mod worker;
pub mod write_machine;

#[cfg(test)]
mod tests;

pub(crate) use self::grid_copy::row_is_wrapped;
pub(crate) use self::scroll_tracker::row_content_hash;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use horizon_conversation::{AgentKind, LineRange, SentPictures};
use serde::{Deserialize, Serialize};

use super::{Panel, PanelKind};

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

    /// Per-panel Conversation view text size (defaults to [`ConversationTextSize::AUTO`]).
    #[must_use]
    pub const fn conversation_text_size(&self) -> ConversationTextSize {
        match self.conversation_text_size {
            Some(size) => size,
            None => ConversationTextSize::AUTO,
        }
    }

    /// Explicit per-panel Conversation text size override for persistence, if not Auto.
    #[must_use]
    pub const fn conversation_text_size_override(&self) -> Option<ConversationTextSize> {
        self.conversation_text_size
    }

    /// Set the per-panel Conversation view text size for an agent panel.
    ///
    /// Stores `None` for Auto (100 %). Returns `true` if the value changed.
    pub fn set_conversation_text_size(&mut self, size: ConversationTextSize) -> bool {
        if self.kind.conversation_agent_kind().is_none() {
            return false;
        }
        let next = (!size.is_auto()).then_some(size);
        if self.conversation_text_size == next {
            return false;
        }
        self.conversation_text_size = next;
        true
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

    /// Request the next older scrollback page above the currently loaded
    /// conversation history window, if this panel owns a live terminal.
    pub fn request_older_conversation_page(&mut self, worker: &ConversationWorker) -> PageRequestStatus {
        let Some(terminal) = self.content.terminal() else {
            return PageRequestStatus::NoMoreHistory;
        };
        self.conversation.request_older_page(terminal, worker)
    }

    /// Whether this panel's conversation view has built and applied the latest
    /// terminal generation with no throttled or in-flight worker rebuilds.
    #[must_use]
    pub fn conversation_is_settled(&self) -> bool {
        self.content
            .terminal()
            .is_some_and(|terminal| self.conversation.is_settled(terminal))
    }

    /// Whether so many rows passed since the last read of this panel that a later read can miss some. Never waits for the
    /// terminal lock: `true` when it is busy, because output runs at this moment. Holds the lock for a short search, so
    /// do not call it for each output event or frame.
    #[must_use]
    pub fn conversation_read_falls_behind(&self) -> bool {
        self.content
            .terminal()
            .is_some_and(|terminal| self.conversation.read_falls_behind(terminal))
    }

    /// Request loading the history page containing absolute `line` for this panel.
    pub fn request_conversation_page_containing(
        &mut self,
        line: u64,
        worker: &ConversationWorker,
    ) -> PageRequestStatus {
        match self.content.terminal() {
            Some(terminal) => self.conversation.request_page_containing(line, terminal, worker),
            None => PageRequestStatus::NotLoaded,
        }
    }

    /// Schedule releasing all loaded older pages outside `keep_range` for this panel.
    pub fn release_conversation_pages_outside(&mut self, keep_range: LineRange, worker: &ConversationWorker) -> bool {
        self.conversation.release_outside(keep_range, worker)
    }

    /// Schedule enforcing the resident older-page window around `keep_range` for this panel.
    pub fn enforce_conversation_history_window(
        &mut self,
        keep_range: LineRange,
        max_older_pages: usize,
        worker: &ConversationWorker,
    ) -> bool {
        self.conversation
            .enforce_history_window(keep_range, max_older_pages, worker)
    }

    /// Record a local file path that the person dropped or pasted into this panel.
    ///
    /// Bounded by [`source::MAX_PANEL_ATTACHED_FILES`]; older entries drop off the front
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

    /// Set the messages with pictures that the session log of the agent holds. Returns `true` if they changed.
    pub fn set_sent_pictures(&mut self, sent: Option<&Arc<SentPictures>>) -> bool {
        self.conversation.set_sent_pictures(sent)
    }

    /// The messages of [`Self::set_sent_pictures`].
    #[must_use]
    pub const fn sent_pictures(&self) -> Option<&Arc<SentPictures>> {
        self.conversation.sent_pictures()
    }

    /// Shared home message queue bound to this panel's current terminal, if any.
    #[must_use]
    pub fn message_queue(&self) -> Option<&PanelMessageQueueHandle> {
        self.content.terminal().map(crate::terminal::Terminal::message_queue)
    }

    /// Refresh [`ConversationSource`] with the latest previews from [`Self::message_queue`].
    pub fn sync_home_message_queue(&mut self) -> bool {
        let Some(queue) = self.message_queue().cloned() else {
            return false;
        };
        self.conversation.sync_home_queue(&queue)
    }

    /// Enqueue an ordinary message in this panel's shared home queue and immediately
    /// refresh [`ConversationSource`] so `queued_previews` updates on the next paint.
    ///
    /// # Errors
    ///
    /// Returns [`QueueEnqueueError`] if the panel has no terminal or the message cannot be queued.
    pub fn enqueue_home_message(
        &mut self,
        text: String,
        attachments: Vec<horizon_conversation::AssetRef>,
        local_draft: Option<horizon_conversation::ComposerDraft>,
    ) -> Result<u64, QueueEnqueueError> {
        let queue = self.message_queue().cloned().ok_or(QueueEnqueueError::InvalidMessage)?;
        let id = queue.enqueue(text, attachments, local_draft)?;
        let _ = self.conversation.sync_home_queue(&queue);
        Ok(id)
    }

    /// Pop the oldest queued message if its `id` matches `expected_id`, refreshing `queued_previews`.
    pub fn pop_queued_message_if(&mut self, expected_id: u64) -> Option<QueuedPanelMessage> {
        let queue = self.message_queue()?.clone();
        let popped = queue.pop_front_if(expected_id);
        if popped.is_some() {
            let _ = self.conversation.sync_home_queue(&queue);
        }
        popped
    }

    /// Remove the queued message at zero-based `index`, refreshing `queued_previews`.
    pub fn remove_queued_message_at(&mut self, index: usize) -> Option<QueuedPanelMessage> {
        let queue = self.message_queue()?.clone();
        let removed = queue.remove_at(index);
        if removed.is_some() {
            let _ = self.conversation.sync_home_queue(&queue);
        }
        removed
    }

    /// Remove the queued message matching `expected_id`, refreshing `queued_previews`.
    pub fn remove_queued_message_by_id(&mut self, expected_id: u64) -> Option<QueuedPanelMessage> {
        let queue = self.message_queue()?.clone();
        let removed = queue.remove_by_id(expected_id);
        if removed.is_some() {
            let _ = self.conversation.sync_home_queue(&queue);
        }
        removed
    }

    /// Drain and return all queued messages (for example on Stop), refreshing `queued_previews`.
    pub fn take_queued_messages(&mut self) -> Vec<QueuedPanelMessage> {
        let Some(queue) = self.message_queue().cloned() else {
            return Vec::new();
        };
        let drained = queue.take_all();
        if !drained.is_empty() {
            let _ = self.conversation.sync_home_queue(&queue);
        }
        drained
    }
}

pub use clear_context::{
    ClearContextEnd, ClearContextJob, ClearContextRefusal, ClearContextUnsent, clear_context_state_refusal,
};
pub use composer::{
    CardNoticeTone, CheckedWriteSequence, CheckedWriteStep, ComposerKeyClass, ComposerKeyRule, ComposerKeyWrite,
    ComposerLastSendResult, ComposerVisibleMessages, ComposerWriteOutcome, DelayedTerminalWrites, DelayedWriteDecision,
    DueDelayedWrite, ExpectedPanelStates, MAX_CLEAR_PRESSES_PER_ROUND, MAX_CLEAR_ROUNDS, PanelAgentState,
    RemoteTerminalInputKind, STOP_CLEAR_BYTE, STOP_CLEAR_OBSERVE_STEP, STOP_RESTORE_OBSERVE_WINDOW, StepAdvanceOutcome,
    StopPromptRecovery, StopRecoveryStep, active_permission, active_question, answers_card, answers_question,
    check_input_field_for_composer_send, clear_bytes_for_lines, clear_presses_for_lines, completes_card,
    derive_agent_state, derive_agent_state_with_status, field_text_is_sent_prefix, field_text_matches_sent,
    follow_up_steps, interrupt_bytes_for_agent, plan_composer_action, plan_composer_action_with_context,
    plan_composer_action_with_gate, plan_composer_action_with_prompt, plan_composer_key_rule, plan_composer_messages,
    plan_composer_submit_rule, plan_forwarded_key, plan_message_submit, plan_panel_submit,
    plan_panel_submit_with_input_field, plan_permission_option_bytes, plan_question_option_bytes,
    plan_question_skip_bytes, plan_question_submit_bytes, plan_question_tab_switch_bytes, question_skip_refusal,
    question_submit_refusal, strip_bracketed_paste, validate_delayed_submit_write, validate_remote_raw_bytes,
    validate_remote_raw_bytes_with_input_field, validate_step,
};
pub use copy_text::{TextPoint, TextRun, block_text_runs, copied_text};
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
pub use live_line::{LiveInputLine, LiveLineVerdict};
pub use live_menu::state_on_live_screen;
pub use message_queue::{
    HomeQueueDrainer, MAX_QUEUED_PANEL_MESSAGES, PanelMessageQueueHandle, QueueEnqueueError, QueueGateVerdict,
    QueuedPanelMessage, document_with_home_queue, merge_queued_previews,
};
pub use model_picker::{
    EffortChoice, MAX_CATALOG_LABEL_CHARS, MAX_MODEL_LABEL_MATCH_CHARS, MODEL_CATALOG_UNAVAILABLE_REASON,
    MODEL_CHANGE_FAILURE_WINDOW, MODEL_CHANGE_SETTLE_WINDOW, MODEL_READ_ONLY_REASON, MODEL_UNSUPPORTED_REASON,
    ModelChangeState, ModelChipClickState, ModelChipState, ModelPickerRequest, ModelRowAction, ModelSelection,
    ModelSwitchComposerGate, ModelSwitchDecision, ModelSwitchInput, ModelSwitchRefusal,
    agent_kind_supports_model_picker, chip_state, current_label, decide_model_switch, effective_selection,
    effort_choices, effort_for_model_change, effort_name, main_models, match_current_label, model_chip_click_state,
    model_switch_state_refusal, model_switch_step_state_allowed, more_models, option_name, plain_effort_name,
    row_action,
};
pub use model_switch_wait::{
    AgentTurn, MODEL_WAIT_MAX_TRIES, MODEL_WAIT_QUIET_TIME, MODEL_WAIT_RETRY_TIME, ModelSwitchEnd, ModelWaitPhase,
    WaitingModelChange,
};
pub use paging::{
    HistoryGenerationChange, HistoryGenerationChangeReason, HistoryView, HistoryViewKey, PageRequestStatus,
};
pub use permission_decision::{
    PermissionDecision, live_permission_key, live_reply_refusal, permission_keys_are_known, permission_menu,
};
pub use reading_position::{ReadingPosition, ReadingTarget};
pub use screen_read::ScreenRead;
pub use scroll_tracker::{ConversationScrollTracker, TrackerTransition};
#[cfg(test)]
pub use source::MAX_PANEL_ATTACHED_FILES;
pub use source::{
    AgentProcessLife, CONVERSATION_MIN_BUILD_INTERVAL, ConversationFallback, ConversationSource, agent_kind_for_panel,
};
pub use stop_guard::{
    InterruptDecision, InterruptPath, OutgoingPanelAction, STOP_FALLBACK_RELEASE_AFTER, STOP_POST_COOLDOWN, StopGuard,
    active_status_text, classify_interrupt_like_action, clear_holds_interrupt, decide_interrupt,
    is_interrupt_like_terminal_bytes,
};
pub use text_size::ConversationTextSize;
pub use worker::{CONVERSATION_WORKER_QUEUE_LIMIT, ConversationWorker, RepaintHook};

pub(crate) use worker::{BuildOutcome, BuildRequest};
