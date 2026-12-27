//! egui conversation composer widget.
//!
//! Renders the multi-line prompt field, attachment tiles, action row (attach,
//! commands, model chip, Send/Stop), and optional question card above it.
//!
//! ## Focus contract
//! - When [`ComposerProps::active`] is true and [`ComposerProps::process_life`] is [`AgentProcessLife::Alive`],
//!   the composer claims keyboard focus on first activation (or after
//!   [`ComposerWidgetState::request_focus`]).
//! - Pressing `Ctrl+Escape` while the composer is focused surrenders keyboard
//!   focus and sets [`ComposerOutput::focus_released`] to `true`, so the host
//!   panel can hand focus back to the terminal. Callers may also invoke
//!   [`ComposerWidgetState::release_focus`] directly (for example on view toggle).
//!
//! ## File drops and clipboard paste
//! - The widget does not read dropped files or drop positions from egui input
//!   (external X11/Wayland/macOS drags do not update egui's pointer reliably).
//!   Instead, the host's drop router (`app/file_drop.rs` in the panel
//!   integration task) hit-tests [`ComposerWidgetState::last_drop_rect`] with
//!   its resolved drop position, drives drag-over feedback via
//!   [`ComposerProps::file_drop_hovered`], and delivers drops through
//!   [`ComposerWidgetState::offer_dropped_files`].
//! - Clipboard image paste stays in the widget and targets the focused composer
//!   only.
//!
//! ## Side-effect boundary
//! The widget performs no file I/O and writes nothing to a PTY. All outputs are
//! returned as [`ComposerAction`] values in [`ComposerOutput::actions`] or from
//! [`ComposerWidgetState::offer_dropped_files`].

mod attachments;
pub(crate) mod card_space;
mod card_text;
mod caret_rows;
mod choice_confirm;
mod clear_button;
mod clear_context;
pub(crate) mod delivery;
mod drops;
pub(crate) mod enter_order;
mod fallback_dock;
mod focus_height;
mod frame;
mod input;
mod key_dispatch;
mod model_picker;
mod paint;
pub(crate) mod popup_place;
mod prompt_card;
mod prompt_plan;
mod prompt_reason;
mod question_card;
mod queued_open;
mod recovery;
mod short_panel;
mod slash_popup;
mod space_order;
mod submit;
#[cfg(test)]
mod tests;
mod tray_line;
mod tray_popup;
mod unsent;

use egui::{Id, Margin, Rect, Ui};
use horizon_conversation::{
    AgentKind, AgentState, ComposerAction, ComposerAttachment, ComposerDraft, ImageAttachmentData, PermissionPrompt,
    PromptHistory, Question,
};
use horizon_core::sync::SyncAgentModelCatalog;
use horizon_core::{
    ComposerLastSendResult, ModelSwitchRefusal, PanelAgentState, model_switch_state_refusal, plan_composer_messages,
};
pub use horizon_core::{ModelChipState, ModelSelection};

pub use self::attachments::AttachmentTileCacheState;
#[cfg(test)]
pub(crate) use self::attachments::{AttachmentTileVisual, attachment_remove_rect, cover_uv, tile_visual_for};
pub use self::clear_context::ClearFacts;
use self::drops::validate_dropped_files;
pub use self::drops::{ComposerDropRefusal, DroppedFileOffer};
use self::fallback_dock::FallbackDock;
#[cfg(test)]
pub(crate) use self::focus_height::composer_field_layout;
pub use self::focus_height::{ComposerFrameLayout, ComposerLayoutInput, composer_text_edit_id};
use self::focus_height::{
    ComposerHeightState, settle_composer_height_after_frame, short_panel_composer_height as focus_short_panel_height,
};
use self::frame::{
    CardInput, ComposerFrameFlags, dispatch_composer_frame_keys, finalize_composer_frame, hide_composer_frame,
    process_open_model_picker_keys, resolve_show_frame_layout, show_active_card, show_composer_frame,
    show_floating_popups,
};
pub use self::input::PromptSuggestion;
#[cfg(test)]
pub(crate) use self::input::copy_event_forwards_ctrl_c;
use self::input::{lock_composer_focus, panel_agent_state, resolve_placeholder};
use self::model_picker::ModelPickerState;
pub use self::paint::FieldText;
use self::paint::{COMPOSER_MARGIN, SECTION_GAP};
use self::prompt_reason::ComposerInlineRefusal;
pub use self::recovery::RecoveryStash;
use self::recovery::{RecoveryEvent, RecoveryState, transition_recovery};
use self::slash_popup::{SlashPopupState, slash_popup_blocked};
use self::submit::clear_error_if_valid;
#[cfg(test)]
pub(crate) use self::submit::commit_submit;
#[derive(Clone, Copy, Debug)]
enum FocusIntent {
    RequestField,
    Default,
    Terminal,
}

/// Persistent per-panel UI state for the conversation composer widget.
#[derive(Clone, Debug)]
pub struct ComposerWidgetState {
    /// Draft text and staged attachments.
    pub draft: ComposerDraft,
    /// Bounded prompt history for Up/Down navigation.
    pub history: PromptHistory,
    /// Snapshot of this panel's delayed writes before the field handles input.
    pub(crate) submit_pending: bool,
    /// Refuse a send before taking text or attachments out of the draft.
    submit_hold: Option<input::SubmitHold>,
    pending_attachments: Vec<input::PendingAttachment>,
    /// Active inline refusal or validation error displayed by the widget, if any.
    submit_error: Option<ComposerInlineRefusal>,
    /// A state transition clears stale refusals.
    last_panel_state: Option<PanelAgentState>,
    /// The app put a draft back. The editor has the caret of the empty field.
    caret_to_end: bool,
    /// Another draft came into the field, so the undo steps are not its own.
    draft_replaced: bool,
    /// Clear stale send refusals when a model switch ends.
    last_model_change_pending: bool,
    /// Text and attachments to restore if a submit aborts before all writes finish.
    last_submitted_draft: Option<ComposerDraft>,
    /// Stopped prompt or swapped-out draft held aside for Stop recovery (`recovery.rs`).
    recovery_stash: RecoveryStash,
    unsent: unsent::UnsentDrafts,
    pub(crate) deliveries: delivery::Deliveries,
    ime_composing: bool,
    focus_intent: FocusIntent,
    /// Keeps the order of Enter and the edits of one frame (`enter_order.rs`).
    pub(crate) enter: enter_order::EnterOrder,
    /// The transfer completed before the field received this frame's key events.
    pub(crate) received_native_paste: bool,
    last_text_edit_id: Option<Id>,
    last_drop_rect: Option<Rect>,
    /// What the open card measured in the last frame, `None` without a card.
    card_measure: Option<card_space::CardMeasure>,
    /// Live block of the current question, never a scrolled history block.
    question_block: Option<card_space::QuestionBlock>,
    /// Only one operation can own the next key for this group.
    last_queued_write: Option<card_space::QueuedWrite>,
    /// The open card had the panel body alone in the last frame: the
    /// composer was not shown.
    card_owned_body: bool,
    /// The choice that waits for the second press of its option key.
    marked_choice: Option<choice_confirm::MarkedChoice>,
    /// Height of the stopped-draft banner and the inline refusal when the
    /// composer was last shown.
    composer_extras: f32,
    /// The person asked to open the tiles from the tray line or the count.
    tray_open_request: bool,
    /// Form of the tray in the last plan.
    tray_mode: space_order::TrayMode,
    /// The tray line or the count: the control that the popup opens from.
    tray_anchor_rect: Option<Rect>,
    #[cfg(test)]
    last_tray_popup_screen_rect: Option<Rect>,
    #[cfg(test)]
    last_tray_count_screen_rect: Option<Rect>,
    last_action_row_rect: Option<Rect>,
    last_stop_button_rect: Option<Rect>,
    last_send_button_rect: Option<Rect>,
    #[cfg(test)]
    last_stop_button_screen_rect: Option<Rect>,
    #[cfg(test)]
    last_send_button_screen_rect: Option<Rect>,
    #[cfg(test)]
    last_model_chip_screen_rect: Option<Rect>,
    #[cfg(test)]
    last_field_screen_rect: Option<Rect>,
    #[cfg(test)]
    last_attachment_tile_screen_rects: Vec<Rect>,
    #[cfg(test)]
    last_attachment_remove_screen_rects: Vec<Option<Rect>>,
    accepts_input: bool,
    last_caret_activity: Option<f64>,
    height: ComposerHeightState,
    slash: SlashPopupState,
    model_picker: ModelPickerState,
    clear_context: clear_context::ClearContextState,
    last_model_chip_rect: Option<Rect>,
    fallback_dock: FallbackDock,
}

impl Default for ComposerWidgetState {
    fn default() -> Self {
        Self::new()
    }
}

impl ComposerWidgetState {
    /// Create a fresh composer state that will claim focus when first activated.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            draft: ComposerDraft::new(),
            history: PromptHistory::new(),
            submit_pending: false,
            submit_hold: None,
            pending_attachments: Vec::new(),
            submit_error: None,
            last_panel_state: None,
            caret_to_end: false,
            draft_replaced: false,
            last_model_change_pending: false,
            last_submitted_draft: None,
            deliveries: delivery::Deliveries::new(),
            recovery_stash: RecoveryStash::Empty,
            unsent: unsent::UnsentDrafts::new(),
            ime_composing: false,
            focus_intent: FocusIntent::RequestField,
            enter: enter_order::EnterOrder::new(),
            received_native_paste: false,
            last_text_edit_id: None,
            last_drop_rect: None,
            card_measure: None,
            question_block: None,
            last_queued_write: None,
            card_owned_body: false,
            marked_choice: None,
            composer_extras: 0.0,
            tray_open_request: false,
            tray_mode: space_order::TrayMode::Empty,
            tray_anchor_rect: None,
            #[cfg(test)]
            last_tray_popup_screen_rect: None,
            #[cfg(test)]
            last_tray_count_screen_rect: None,
            last_action_row_rect: None,
            last_stop_button_rect: None,
            last_send_button_rect: None,
            #[cfg(test)]
            last_stop_button_screen_rect: None,
            #[cfg(test)]
            last_send_button_screen_rect: None,
            #[cfg(test)]
            last_model_chip_screen_rect: None,
            #[cfg(test)]
            last_field_screen_rect: None,
            #[cfg(test)]
            last_attachment_tile_screen_rects: Vec::new(),
            #[cfg(test)]
            last_attachment_remove_screen_rects: Vec::new(),
            accepts_input: true,
            last_caret_activity: None,
            height: ComposerHeightState::new(),
            slash: SlashPopupState::new(),
            model_picker: ModelPickerState::new(),
            clear_context: clear_context::ClearContextState::new(),
            last_model_chip_rect: None,
            fallback_dock: FallbackDock::new(),
        }
    }

    /// The line under the draft and its colour: an error of the composer, or the sign of a mirrored answer.
    fn inline_notice(&self) -> Option<(&str, egui::Color32)> {
        self.submit_error
            .as_ref()
            .map(|err| (err.message.as_str(), crate::theme::PALETTE_RED()))
            .or_else(|| self.deliveries.card_answers.field_line())
    }

    /// Current validation or submit error message shown by the widget, if any.
    #[must_use]
    pub fn submit_error(&self) -> Option<&str> {
        self.inline_notice().map(|(message, _)| message)
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn last_tray_popup_screen_rect(&self) -> Option<Rect> {
        self.last_tray_popup_screen_rect
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn last_tray_count_screen_rect(&self) -> Option<Rect> {
        self.last_tray_count_screen_rect
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn last_attachment_tile_screen_rects(&self) -> &[Rect] {
        &self.last_attachment_tile_screen_rects
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn last_attachment_remove_screen_rects(&self) -> &[Option<Rect>] {
        &self.last_attachment_remove_screen_rects
    }

    /// Classification of the active inline refusal, if any.
    #[must_use]
    pub fn last_send_result(&self) -> ComposerLastSendResult {
        self.submit_error
            .as_ref()
            .map(|err| err.kind)
            .or_else(|| {
                self.deliveries
                    .card_answers
                    .field_line()
                    .map(|_| ComposerLastSendResult::RefusedAction)
            })
            .unwrap_or(ComposerLastSendResult::None)
    }

    /// Record an inline refusal or validation error for an explicit composer action.
    pub fn set_submit_error(&mut self, message: impl Into<String>) {
        self.submit_error = Some(ComposerInlineRefusal {
            message: message.into(),
            kind: ComposerLastSendResult::RefusedAction,
            recorded_in_state: None,
            prompt_seen: false,
        });
    }

    /// Record a send refusal bound to `panel_state`.
    ///
    /// A send refusal is never recorded for an empty draft and clears
    /// automatically when the panel state changes, the draft changes, or a
    /// send succeeds.
    pub fn set_send_refusal(&mut self, message: impl Into<String>, panel_state: PanelAgentState) {
        if self.draft.is_empty_or_whitespace() {
            self.clear_submit_error();
            return;
        }
        self.submit_error = Some(ComposerInlineRefusal {
            message: message.into(),
            kind: ComposerLastSendResult::RefusedSend,
            recorded_in_state: Some(panel_state),
            prompt_seen: false,
        });
    }

    /// Show a refusal, such as a blocked model switch, until the panel leaves `panel_state`.
    pub fn set_state_submit_error(&mut self, message: impl Into<String>, panel_state: PanelAgentState) {
        self.submit_error = Some(ComposerInlineRefusal {
            message: message.into(),
            kind: ComposerLastSendResult::RefusedAction,
            recorded_in_state: Some(panel_state),
            prompt_seen: false,
        });
    }

    /// Clear any displayed inline refusal or submit error message.
    pub fn clear_submit_error(&mut self) {
        self.submit_error = None;
    }

    /// Clear a refusal when the agent goes to another state.
    ///
    /// While the home is offline, the state comes from the terminal of the mirror. Another source is not another state
    /// of the agent, so the first state of the next connection is compared with the last state of the one before.
    fn sync_panel_state_transition(&mut self, panel_state: PanelAgentState, model_change_pending: bool) {
        if self.last_model_change_pending
            && !model_change_pending
            && self
                .submit_error
                .as_ref()
                .is_some_and(|err| err.kind == ComposerLastSendResult::RefusedSend)
        {
            self.submit_error = None;
        }
        self.last_model_change_pending = model_change_pending;
        let draft_is_empty = self.draft.is_empty_or_whitespace();
        self.submit_error
            .take_if(|err| err.kind == ComposerLastSendResult::RefusedSend && draft_is_empty);
        if self.home_offline() && self.last_panel_state.is_some() {
            return;
        }
        if let Some(err) = self.submit_error.as_mut() {
            let bound_state_changed = err.recorded_in_state.is_some_and(|s| s != panel_state);
            let unbound_state_changed =
                err.recorded_in_state.is_none() && self.last_panel_state.is_some_and(|prev| prev != panel_state);
            if bound_state_changed {
                self.submit_error = None;
            } else if unbound_state_changed {
                let entering_blocked_with_draft = self.last_panel_state == Some(PanelAgentState::WaitingForInput)
                    && !panel_state.accepts_free_text()
                    && !draft_is_empty;
                if entering_blocked_with_draft {
                    err.recorded_in_state = Some(panel_state);
                } else {
                    self.submit_error = None;
                }
            }
        }
        self.last_panel_state = Some(panel_state);
    }

    /// Take the full [`ComposerDraft`] snapshot from the most recent
    /// [`ComposerAction::Submit`] emitted by this widget so the host can
    /// restore both text and attachments if execution aborts.
    pub fn take_last_submitted_draft(&mut self) -> Option<ComposerDraft> {
        self.last_submitted_draft.take()
    }

    /// Recover a prompt that the agent restored into its own terminal input
    /// field after Stop.
    ///
    /// Delegates to [`transition_recovery`] so a swapped-out person draft in
    /// the stash is never overwritten or silently discarded by an automatic
    /// recovery event.
    pub fn recover_stopped_prompt(&mut self, text: String, draft: Option<ComposerDraft>) {
        let recovered = draft.unwrap_or_else(|| {
            let mut d = ComposerDraft::new();
            let _ = d.set_text(text.clone());
            d
        });
        let event = if self.draft.is_empty() {
            RecoveryEvent::RecoverCaseA { text, draft: recovered }
        } else {
            RecoveryEvent::RecoverCaseD { text, draft: recovered }
        };
        self.apply_recovery_event(event);
    }

    /// Stopped prompt or swapped-out person draft currently held aside in the
    /// recovery banner, if any.
    #[must_use]
    pub const fn stashed_stopped_draft(&self) -> Option<&ComposerDraft> {
        self.recovery_stash.draft()
    }

    /// Current recovery stash state (`Empty`, `RestoredPrompt`, or `SwappedDraft`).
    #[must_use]
    pub const fn recovery_stash(&self) -> &RecoveryStash {
        &self.recovery_stash
    }

    /// Swap the stashed draft with the current composer draft so neither text
    /// is lost.
    pub fn swap_stashed_stopped_draft(&mut self) {
        self.apply_recovery_event(RecoveryEvent::Swap);
    }

    /// Dismiss the recovery banner. Any stashed text (including a swapped-out
    /// person draft) is moved into prompt history so it is never silently
    /// dropped.
    pub fn dismiss_stashed_stopped_draft(&mut self) {
        self.apply_recovery_event(RecoveryEvent::Dismiss);
    }

    fn apply_recovery_event(&mut self, event: RecoveryEvent) {
        let replaces = self.draft.is_empty() || matches!(event, RecoveryEvent::Swap);
        let draft = std::mem::take(&mut self.draft);
        let stash = std::mem::take(&mut self.recovery_stash);
        let outcome = transition_recovery(RecoveryState { draft, stash }, event);
        self.draft = outcome.state.draft;
        self.draft_replaced |= replaces && !self.draft.is_empty();
        self.recovery_stash = outcome.state.stash;
        for entry in outcome.push_history {
            self.history.push(entry);
        }
        if outcome.clear_submit_error {
            self.clear_submit_error();
        }
    }

    /// Whether this composer's text field currently holds egui keyboard focus.
    #[must_use]
    pub fn has_focus(&self, ctx: &egui::Context) -> bool {
        self.last_text_edit_id
            .is_some_and(|id| ctx.memory(|mem| mem.has_focus(id)))
    }

    /// Last rendered composer drop target rectangle in viewport-local egui
    /// points, matching the coordinate space of `app/file_drop.rs`
    /// (`panel_screen_rects`, `terminal_body_screen_rects`, and resolved
    /// X11/Wayland/macOS drop positions).
    ///
    /// Returns `None` before the composer has been laid out.
    #[must_use]
    pub const fn last_drop_rect(&self) -> Option<Rect> {
        self.last_drop_rect
    }

    /// Last rendered Stop button rectangle in viewport-local egui points when
    /// the Stop button was visible, or `None` otherwise.
    #[must_use]
    pub const fn last_stop_button_rect(&self) -> Option<Rect> {
        self.last_stop_button_rect
    }

    /// Last rendered Send button rectangle in viewport-local egui points when
    /// the Send button was visible, or `None` otherwise.
    #[must_use]
    pub const fn last_send_button_rect(&self) -> Option<Rect> {
        self.last_send_button_rect
    }

    /// Last model chip rectangle in viewport-local egui points, or `None` if the chip was hidden.
    #[must_use]
    pub const fn last_model_chip_rect(&self) -> Option<Rect> {
        self.last_model_chip_rect
    }

    /// Last rendered action row rectangle in viewport-local egui points, or
    /// `None` before the first frame.
    #[must_use]
    pub const fn last_action_row_rect(&self) -> Option<Rect> {
        self.last_action_row_rect
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) const fn last_stop_button_screen_rect(&self) -> Option<Rect> {
        self.last_stop_button_screen_rect
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) const fn last_send_button_screen_rect(&self) -> Option<Rect> {
        self.last_send_button_screen_rect
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) const fn last_model_chip_screen_rect(&self) -> Option<Rect> {
        self.last_model_chip_screen_rect
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) const fn last_field_screen_rect(&self) -> Option<Rect> {
        self.last_field_screen_rect
    }

    /// Deliver external file drops resolved by the host's drop router (such as
    /// `app/file_drop.rs`) to this composer.
    ///
    /// The composer never reads `dropped_files` or drop positions from egui
    /// input. Instead, the host hit-tests [`Self::last_drop_rect`] with its
    /// resolved position and offers the dropped files here.
    ///
    /// Applies [`ComposerLimits::MAX_ATTACHMENTS`],
    /// [`ComposerLimits::MAX_ATTACHMENT_BYTES`] (when `byte_size` is provided),
    /// and [`DocumentLimits::MAX_ASSET_REF_BYTES`] atomically with no file I/O.
    /// On refusal, records the error reason for inline display via
    /// [`Self::submit_error`] and leaves `self.draft` untouched.
    ///
    /// # Errors
    ///
    /// Returns [`ComposerDropRefusal`] when the composer is disabled or any
    /// offered file violates the attachment limits.
    pub fn offer_dropped_files(
        &mut self,
        files: &[DroppedFileOffer],
    ) -> Result<Vec<ComposerAction>, ComposerDropRefusal> {
        match validate_dropped_files(self.accepts_input, self.draft.attachments.len(), files) {
            Ok(actions) => {
                if !actions.is_empty() {
                    clear_error_if_valid(self);
                }
                Ok(actions)
            }
            Err(err) => {
                self.set_submit_error(err.to_string());
                Err(err)
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn slash_rebuild_count(&self) -> usize {
        self.slash.rebuild_count
    }

    /// Whether the slash-command completion popup is currently open.
    #[must_use]
    pub fn slash_popup_open(&self) -> bool {
        !self.slash.commands().is_empty()
    }

    /// Whether the composer has a pending focus request for the next active frame.
    #[must_use]
    pub const fn wants_focus(&self) -> bool {
        matches!(self.focus_intent, FocusIntent::RequestField)
    }

    /// Only a deliberate keyboard handoff selects the hidden terminal.
    pub(crate) const fn wants_terminal_keys(&self) -> bool {
        matches!(self.focus_intent, FocusIntent::Terminal)
    }

    /// Ask the composer to claim keyboard focus on the next active frame.
    pub fn request_focus(&mut self) {
        self.focus_intent = FocusIntent::RequestField;
    }

    /// Surrender focus without choosing a new keyboard destination.
    pub fn release_focus(&mut self, ctx: &egui::Context) {
        self.focus_intent = FocusIntent::Default;
        if let Some(id) = self.last_text_edit_id {
            ctx.memory_mut(|mem| mem.surrender_focus(id));
        }
    }

    /// Keep a private draft while the prompt bar owns the keyboard.
    pub(crate) fn yield_to_prompt(&mut self, ctx: &egui::Context) {
        self.release_focus(ctx);
        self.clear_marked_choice();
        self.close_popups();
        self.accepts_input = false;
        self.last_drop_rect = None;
    }

    /// Whether the anchored model picker popup is currently open.
    #[must_use]
    pub const fn model_picker_open(&self) -> bool {
        self.model_picker.is_open()
    }

    /// Close the anchored model picker popup and release its focus-height lock.
    pub fn close_model_picker(&mut self) {
        self.model_picker.close();
        self.height.clear_picker_lock();
    }

    #[cfg(test)]
    pub(crate) fn open_model_picker_for_test(&mut self) {
        if !self.model_picker.is_open() {
            let _ = self.model_picker.toggle();
        }
    }

    #[cfg(test)]
    pub(crate) fn close_model_picker_for_test(&mut self) {
        self.close_model_picker();
    }

    #[cfg(test)]
    pub(crate) const fn model_picker_rect(&self) -> Option<Rect> {
        self.model_picker.last_popup_rect()
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) const fn line_measure_count(&self) -> usize {
        self.height.line_measure_count()
    }
}

/// Frame inputs for [`show`].
pub struct ComposerProps<'a> {
    /// Stable per-panel salt used to derive egui widget IDs.
    pub id_salt: &'a str,
    /// Agent kind for static slash-command lookup and model-picker support.
    pub agent_kind: Option<AgentKind>,
    /// Current agent activity state (`Idle`, `Working`, or `Asking`).
    pub agent_state: AgentState,
    /// The agent works behind the card of waiting questions: Stop shows beside Send.
    pub stop_behind_card: bool,
    /// Whether text of a transcript is selected and thus owns the copy shortcut.
    pub transcript_selected: bool,
    /// Whether the panel's write rule allows the slash-command popup to open.
    pub slash_popup_allowed: bool,
    /// Observed lifecycle of the underlying agent program.
    pub process_life: horizon_core::AgentProcessLife,
    /// Home fallback shown above the docked draft, if any.
    pub remote_fallback: Option<horizon_core::ConversationFallback>,
    /// Whether a full-screen program is using the terminal's alternate screen buffer.
    pub alternate_screen: bool,
    /// Whether the conversation view is currently active and eligible for focus.
    pub active: bool,
    /// Pending delivery in a full transcript. Use the field hint, or the Send hint while typing.
    pub placeholder: Option<&'a str>,
    /// Untrusted dim prompt suggestion of the agent, accepted on empty `Tab`/`Space`.
    pub prompt_suggestion: Option<PromptSuggestion<'a>>,
    /// Optional model and effort chip label (for example `"Opus 5.5 · high"`).
    pub model_label: Option<&'a str>,
    /// Optional structured model chip state from the home-driven catalog.
    pub model_chip: Option<&'a ModelChipState>,
    /// Untrusted mode label from the current local terminal, if available.
    pub terminal_mode: Option<horizon_conversation::reader::input_field::AgentModeLabel>,
    /// Optional home-driven model catalog for the anchored model picker popup.
    pub model_catalog: Option<&'a SyncAgentModelCatalog>,
    /// Optional effective model and effort selection for the picker popup.
    pub model_selection: Option<&'a ModelSelection>,
    /// Whether a model change is currently in flight for this panel.
    pub model_change_pending: bool,
    /// Whether this panel is a read-only away mirror that cannot change models.
    pub model_read_only: bool,
    /// What the button **Clear context** needs to know of the agent.
    pub clear_facts: ClearFacts,
    /// Active question card shown above the composer when [`Self::agent_state`] is [`AgentState::Asking`].
    pub question: Option<&'a Question>,
    /// Active permission or approval prompt shown above the composer when present.
    pub permission_prompt: Option<&'a PermissionPrompt>,
    /// Optional clipboard image supplied by the host for this frame (no clipboard I/O in widget).
    pub pasted_image: Option<ImageAttachmentData>,
    /// Whether the host's file-drop router is hovering an external file drag over
    /// this composer (driven by the host's resolved cursor position, never by
    /// egui pointer state).
    pub file_drop_hovered: bool,
    /// Whether the Send button is temporarily disabled during the post-Stop
    /// cooldown window so a trailing pointer click at the Stop coordinate
    /// cannot fire Send after Stop flips to Send.
    pub send_click_blocked: bool,
    /// Whether `Enter` submission is blocked for a moment after a Stop that
    /// restored the stopped prompt into the composer.
    pub enter_submit_blocked: bool,
    /// Height of the enclosing panel body in logical points, used to clamp the
    /// text field to [`MAX_PANEL_HEIGHT_SHARE`] of the panel. When `None`,
    /// defaults to the available height of the current `Ui`.
    pub panel_height: Option<f32>,
    /// Pre-planned single-source frame layout computed before the parent panel
    /// reserves space for the composer. When `Some`, [`show`] reuses this exact
    /// layout so reservation and field rendering cannot disagree; when `None`,
    /// [`show`] computes it once via [`ComposerWidgetState::plan_frame_layout`].
    pub frame_layout: Option<ComposerFrameLayout>,
    /// Font size and line height of the composer text field when `frame_layout`
    /// is `None`. When `frame_layout` is `Some`, its `field_text` wins.
    pub field_text: FieldText,
    /// Per-attachment thumbnail cache states supplied by the host, aligned by
    /// index with [`ComposerDraft::attachments`].
    pub attachment_thumbs: &'a [AttachmentTileCacheState],
}

impl<'a> ComposerProps<'a> {
    /// Construct default live, active props for `id_salt`.
    #[must_use]
    pub const fn new(id_salt: &'a str) -> Self {
        Self {
            id_salt,
            agent_kind: None,
            agent_state: AgentState::Idle,
            stop_behind_card: false,
            transcript_selected: false,
            slash_popup_allowed: true,
            process_life: horizon_core::AgentProcessLife::Alive,
            remote_fallback: None,
            alternate_screen: false,
            active: true,
            placeholder: None,
            prompt_suggestion: None,
            model_label: None,
            model_chip: None,
            terminal_mode: None,
            model_catalog: None,
            model_selection: None,
            model_change_pending: false,
            model_read_only: false,
            clear_facts: ClearFacts::NONE,
            question: None,
            permission_prompt: None,
            pasted_image: None,
            file_drop_hovered: false,
            send_click_blocked: false,
            enter_submit_blocked: false,
            panel_height: None,
            frame_layout: None,
            field_text: FieldText::DEFAULT,
            attachment_thumbs: &[],
        }
    }

    /// Only the kept field accepts text until the home supplies a new live conversation.
    pub(crate) fn editing_local_draft(&self) -> bool {
        use horizon_core::{AgentProcessLife, ConversationFallback};

        matches!(
            (self.process_life, self.remote_fallback),
            (AgentProcessLife::Ended, Some(ConversationFallback::AgentExited))
                | (
                    AgentProcessLife::NotStarted,
                    Some(ConversationFallback::NotBuiltYet | ConversationFallback::Unavailable)
                )
        )
    }

    pub(crate) fn plain_editor(&self, state: &ComposerWidgetState) -> bool {
        !self.card_open() && !state.recovery_stash.is_some()
    }

    /// Whether a permission card or a question card is open.
    #[must_use]
    pub fn card_open(&self) -> bool {
        self.permission_prompt.is_some() || (self.agent_state == AgentState::Asking && self.question.is_some())
    }
}

/// Result of one composer frame.
#[derive(Clone, Debug, Default)]
pub struct ComposerOutput {
    /// Actions emitted during this frame.
    pub actions: Vec<ComposerAction>,
    /// Whether the composer text field currently holds keyboard focus.
    pub has_focus: bool,
    /// `true` while the anchored model picker popup was open during this frame
    /// (including the frame it opens or closes), so the host keeps keyboard
    /// input out of the underlying terminal.
    pub model_picker_active: bool,
    /// `true` on the frame the user pressed `Ctrl+Escape` to return focus to the terminal.
    pub focus_released: bool,
    /// Rendered height of the text field (clamped at 8 lines).
    pub field_height: f32,
    /// Whether the text field content exceeds the 8-line height cap and scrolls.
    pub is_scrolling: bool,
    /// Whether the primary action button was rendered as the Stop button.
    pub stop_button_visible: bool,
    /// `true` when the person edited the draft text on this frame (typed,
    /// inserted a newline, stepped history, or clicked the `/` button).
    pub user_edited_text: bool,
    /// Validation or submit error currently shown in the widget, if any.
    pub submit_error: Option<String>,
    /// Rendered composer drop target rectangle in viewport-local egui points
    /// (same value stored in [`ComposerWidgetState::last_drop_rect`]).
    pub drop_rect: Option<Rect>,
    /// Staged image attachment whose tile was clicked to open the full picture
    /// preview modal, if any.
    pub preview_attachment: Option<ComposerAttachment>,
    /// Screen rectangle of the primary Send/Stop button, used in UI tests.
    #[cfg(test)]
    pub(crate) primary_button_rect: Option<Rect>,
    /// Screen rectangle of the model control chip, used in UI tests.
    #[cfg(test)]
    pub(crate) model_chip_rect: Option<Rect>,
    /// Screen rectangle of the `/` commands button, used in UI tests.
    #[cfg(test)]
    pub(crate) slash_button_rect: Option<Rect>,
    /// Visible viewport rectangle of the multiline text field, used in UI tests.
    #[cfg(test)]
    pub(crate) field_rect: Option<Rect>,
    /// Vertical scroll offset of the multiline text field, used in UI tests.
    #[cfg(test)]
    pub(crate) scroll_offset_y: f32,
    /// Rendered attachment tile rectangles, aligned with [`ComposerDraft::attachments`].
    #[cfg(test)]
    pub(crate) attachment_tile_rects: Vec<Rect>,
    /// Rendered attachment remove-button rectangles, aligned with [`ComposerDraft::attachments`].
    #[cfg(test)]
    pub(crate) attachment_remove_rects: Vec<Option<Rect>>,
}

/// Render the conversation composer and collect [`ComposerAction`]s.
pub fn show(ui: &mut Ui, state: &mut ComposerWidgetState, props: &ComposerProps<'_>) -> ComposerOutput {
    let enabled = props.process_life == horizon_core::AgentProcessLife::Alive && !state.opening_questions();
    state.accepts_input = enabled;
    let text_edit_id = composer_text_edit_id(props.id_salt);
    state.last_text_edit_id = Some(text_edit_id);

    let frame_layout = resolve_show_frame_layout(ui, state, props, enabled);
    state.card_owned_body = frame_layout.card_owns_body || frame_layout.reply_in_bar;
    if frame_layout.reply_in_bar {
        let mut output = ComposerOutput::default();
        state.yield_to_prompt(ui.ctx());
        hide_composer_frame(ui, state, text_edit_id);
        let card = CardInput {
            enabled: false,
            option_keys_disabled: false,
            notice: None,
        };
        let _ = show_active_card(ui, state, props, card, &frame_layout, &mut output.actions);
        return output;
    }
    show_with_editor(ui, state, props, text_edit_id, &frame_layout, enabled)
}

fn show_with_editor(
    ui: &mut Ui,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
    text_edit_id: Id,
    frame_layout: &ComposerFrameLayout,
    enabled: bool,
) -> ComposerOutput {
    let mut output = ComposerOutput::default();
    let field_enabled = enabled || props.editing_local_draft();
    if field_enabled && props.active && state.wants_focus() && !state.popup_has_keys() {
        ui.memory_mut(|mem| mem.request_focus(text_edit_id));
        lock_composer_focus(ui, text_edit_id);
    }

    let panel_state = panel_agent_state(props);
    let card_open = props.card_open();
    let block_notice = model_switch_state_refusal(panel_state, card_open).map(ModelSwitchRefusal::message);
    state.sync_panel_state_transition(panel_state, props.model_change_pending);
    let default_selection = ModelSelection::default();
    let effective_selection = props.model_selection.unwrap_or(&default_selection);
    let picker_was_open = process_open_model_picker_keys(
        ui.ctx(),
        state,
        props,
        text_edit_id,
        enabled,
        effective_selection,
        &mut output.actions,
    );
    let slash_blocked = slash_popup_blocked(state, props, panel_state);
    state
        .slash
        .sync_commands(props.agent_kind, &state.draft.text, slash_blocked);

    let tray_keys = tray_popup::tray_popup_keys(ui.ctx(), text_edit_id, props.active && !picker_was_open, enabled);
    tray_popup::close_tray_popup_on_escape(ui.ctx(), state, text_edit_id, tray_keys);
    let was_focused = ui.memory(|mem| mem.has_focus(text_edit_id));
    if was_focused {
        state.focus_intent = FocusIntent::Default;
    }
    dispatch_composer_frame_keys(
        ui,
        state,
        props,
        text_edit_id,
        enabled,
        was_focused,
        picker_was_open,
        frame_layout,
        &mut output,
    );

    state
        .slash
        .sync_commands(props.agent_kind, &state.draft.text, slash_blocked);
    let has_text = !state.draft.is_empty_or_whitespace();
    let messages = plan_composer_messages(panel_state, props.agent_kind, has_text, state.last_send_result());
    let placeholder = resolve_placeholder(props, panel_state, messages.placeholder);
    let option_keys_disabled = panel_state.has_option_keys() && has_text;
    let vertical_resp = ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = SECTION_GAP;
        let card = CardInput {
            enabled,
            option_keys_disabled,
            notice: messages.card_notice,
        };
        let card_acted = show_active_card(ui, state, props, card, frame_layout, &mut output.actions);
        if frame_layout.card_owns_body {
            return hide_composer_frame(ui, state, text_edit_id);
        }
        show_composer_frame(
            ui,
            state,
            props,
            text_edit_id,
            placeholder,
            ComposerFrameFlags {
                show_refusal: messages.show_inline_refusal,
                enabled,
                was_focused,
                card_acted,
            },
            *frame_layout,
            &mut output,
        )
    });
    let composer_frame_rect = vertical_resp.inner;
    let composer_rect = vertical_resp.response.rect;
    let slash_accepted = show_floating_popups(
        ui,
        state,
        props,
        text_edit_id,
        composer_rect,
        composer_frame_rect,
        effective_selection,
        block_notice,
        props.agent_state == AgentState::Asking && props.question.is_some(),
        enabled,
        &mut output.actions,
    );
    tray_popup::show_tray_popup(ui, state, props, text_edit_id, enabled, &mut output);
    let input_mutated =
        output.user_edited_text || output.focus_released || slash_accepted || !output.actions.is_empty();
    settle_composer_height_after_frame(ui, state, text_edit_id, frame_layout, input_mutated);
    state.last_drop_rect = Some(composer_rect);
    output.drop_rect = Some(composer_rect);
    output.model_picker_active = picker_was_open || state.popup_has_keys();
    finalize_composer_frame(ui, state, props, text_edit_id, enabled, &mut output);
    output
}

/// Minimum composer reservation needed on a short panel so the action row is not clipped.
#[must_use]
pub fn short_panel_composer_height(panel_height: f32, line_height: f32) -> f32 {
    focus_short_panel_height(panel_height, line_height)
}

/// Expose the composer margin for callers aligning surrounding elements.
#[must_use]
pub const fn composer_margin() -> Margin {
    COMPOSER_MARGIN
}
