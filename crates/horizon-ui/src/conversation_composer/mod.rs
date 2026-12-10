//! egui conversation composer widget.
//!
//! Renders the multi-line prompt field, attachment tiles, action row (attach,
//! commands, model chip, Send/Stop), and optional question card above it.
//!
//! ## Focus contract
//! - When [`ComposerProps::active`] and [`ComposerProps::live_agent`] are true,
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

mod drops;
mod focus_height;
mod input;
mod key_dispatch;
mod paint;
mod prompt_card;
mod prompt_plan;
mod recovery;
mod slash_popup;
#[cfg(test)]
mod tests;

use std::time::Duration;

use egui::{CornerRadius, Event, FontId, Id, ImeEvent, Margin, Rect, ScrollArea, TextEdit, Ui};
use horizon_conversation::{
    AgentKind, AgentState, ComposerAction, ComposerDraft, ComposerError, ComposerLimits, ImageAttachmentData,
    PermissionPrompt, PermissionPromptForm, PermissionPromptKind, PromptHistory, Question, QuestionCardForm,
    model_command_for_agent,
};
use horizon_core::{PanelAgentState, plan_composer_messages};

use self::drops::validate_dropped_files;
pub use self::drops::{ComposerDropRefusal, DroppedFileOffer};
use self::focus_height::{
    FOCUSED_MIN_FIELD_HEIGHT, FOCUSED_MIN_FIELD_LINES, FocusHeightAnim, MAX_FIELD_LINES, REST_FIELD_HEIGHT,
    REST_FIELD_LINES,
};
#[cfg(test)]
pub(crate) use self::input::copy_event_forwards_ctrl_c;
pub use self::recovery::RecoveryStash;
use self::recovery::{RecoveryEvent, RecoveryState, transition_recovery};

use crate::theme;

use self::input::{ByteLimitedBuffer, COMPOSER_EVENT_FILTER, pointer_in_rect, take_pasted_images};
use self::key_dispatch::handle_keyboard_events;
use self::paint::{
    ActionRowProps, COMPOSER_MARGIN, COMPOSER_RADIUS, FIELD_FONT_SIZE, MAX_FIELD_HEIGHT, SECTION_GAP,
    StoppedDraftBannerAction, composer_border_stroke, composer_fill_color, field_height_for_galley, show_action_row,
    show_attachment_tiles, show_question_card, show_stopped_draft_banner,
};
use self::prompt_card::show_permission_card;
use self::slash_popup::{SlashPopupState, handle_slash_popup_keys, show_floating_slash_popup};

/// Half-period of the composer caret blink (~1.9 toggles/s while focused).
const CARET_BLINK_HALF_CYCLE_SECS: f64 = 0.53;
/// Lead margin above egui's predicted frame subtraction (~16.7 ms) so a
/// scheduled caret blink never collapses into an immediate-repaint burst.
const CARET_BLINK_LEAD_SECS: f64 = 0.035;

/// Persistent per-panel UI state for the conversation composer widget.
#[derive(Clone, Debug)]
pub struct ComposerWidgetState {
    /// Draft text and staged attachments.
    pub draft: ComposerDraft,
    /// Bounded prompt history for Up/Down navigation.
    pub history: PromptHistory,
    /// Validation or submit error currently displayed by the widget, if any.
    submit_error: Option<String>,
    /// Panel state that produced a state-blocking refusal in `submit_error`.
    /// When the live panel state transitions away from this state, the stale
    /// refusal clears automatically.
    submit_error_state: Option<PanelAgentState>,
    /// Panel state observed on the previous composer frame, used to clear
    /// stale host-recorded refusals when returning from a blocked state to
    /// `WaitingForInput`.
    last_panel_state: Option<PanelAgentState>,
    /// Snapshot of the most recently taken submit draft so the host can
    /// restore both text and attachments if immediate or delayed execution
    /// aborts before the agent receives the complete sequence.
    last_submitted_draft: Option<ComposerDraft>,
    /// Stopped prompt or swapped-out draft held aside by the Stop-recovery
    /// state machine (`recovery.rs`), offered back without losing either draft.
    recovery_stash: RecoveryStash,
    ime_composing: bool,
    wants_initial_focus: bool,
    last_text_edit_id: Option<Id>,
    last_drop_rect: Option<Rect>,
    last_stop_button_rect: Option<Rect>,
    #[cfg(test)]
    last_stop_button_screen_rect: Option<Rect>,
    accepts_input: bool,
    last_caret_activity: Option<f64>,
    focus_height: FocusHeightAnim,
    slash: SlashPopupState,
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
            submit_error: None,
            submit_error_state: None,
            last_panel_state: None,
            last_submitted_draft: None,
            recovery_stash: RecoveryStash::Empty,
            ime_composing: false,
            wants_initial_focus: true,
            last_text_edit_id: None,
            last_drop_rect: None,
            last_stop_button_rect: None,
            #[cfg(test)]
            last_stop_button_screen_rect: None,
            accepts_input: true,
            last_caret_activity: None,
            focus_height: FocusHeightAnim::new(),
            slash: SlashPopupState::new(),
        }
    }

    /// Current validation or submit error message shown by the widget, if any.
    #[must_use]
    pub fn submit_error(&self) -> Option<&str> {
        self.submit_error.as_deref()
    }

    /// Record an inline refusal or submit error message to display in the composer.
    pub fn set_submit_error(&mut self, message: impl Into<String>) {
        self.submit_error = Some(message.into());
        self.submit_error_state = None;
    }

    /// Record a state-blocking refusal bound to `panel_state` so it clears
    /// automatically when the panel leaves that state.
    pub(super) fn set_state_submit_error(&mut self, message: impl Into<String>, panel_state: PanelAgentState) {
        self.submit_error = Some(message.into());
        self.submit_error_state = Some(panel_state);
    }

    /// Clear any displayed inline refusal or submit error message.
    pub fn clear_submit_error(&mut self) {
        self.submit_error = None;
        self.submit_error_state = None;
    }

    fn sync_panel_state_transition(&mut self, panel_state: PanelAgentState) {
        if let Some(err_state) = self.submit_error_state
            && err_state != panel_state
        {
            self.clear_submit_error();
        } else if let Some(prev) = self.last_panel_state
            && prev != panel_state
            && !prev.accepts_free_text()
            && panel_state == PanelAgentState::WaitingForInput
            && (self.draft.is_empty() || self.draft.validate_submit().is_ok())
        {
            self.clear_submit_error();
        }
        self.last_panel_state = Some(panel_state);
    }

    /// Take the full [`ComposerDraft`] snapshot from the most recent
    /// [`ComposerAction::Submit`] emitted by this widget so the host can
    /// restore both text and attachments if execution aborts.
    pub fn take_last_submitted_draft(&mut self) -> Option<ComposerDraft> {
        self.last_submitted_draft.take()
    }

    /// Restore a previously submitted [`ComposerDraft`] (text and attachments)
    /// when the field is still empty so typed text is never lost silently.
    pub fn restore_draft_if_empty(&mut self, draft: ComposerDraft) {
        if self.draft.is_empty() && !draft.is_empty() {
            self.draft = draft;
        }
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
        let draft = std::mem::take(&mut self.draft);
        let stash = std::mem::take(&mut self.recovery_stash);
        let outcome = transition_recovery(RecoveryState { draft, stash }, event);
        self.draft = outcome.state.draft;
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

    #[cfg(test)]
    #[must_use]
    pub(crate) const fn last_stop_button_screen_rect(&self) -> Option<Rect> {
        self.last_stop_button_screen_rect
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
                self.submit_error = Some(err.to_string());
                Err(err)
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn slash_rebuild_count(&self) -> usize {
        self.slash.rebuild_count
    }

    #[cfg(test)]
    pub(crate) fn slash_popup_open(&self) -> bool {
        !self.slash.commands().is_empty()
    }

    /// Whether the composer has a pending focus request for the next active frame.
    #[must_use]
    pub const fn wants_focus(&self) -> bool {
        self.wants_initial_focus
    }

    /// Ask the composer to claim keyboard focus on the next active frame.
    pub fn request_focus(&mut self) {
        self.wants_initial_focus = true;
    }

    /// Surrender keyboard focus from the composer text field so the caller can
    /// return focus to the terminal.
    pub fn release_focus(&mut self, ctx: &egui::Context) {
        self.wants_initial_focus = false;
        if let Some(id) = self.last_text_edit_id {
            ctx.memory_mut(|mem| mem.surrender_focus(id));
        }
    }

    /// Predict the height delta of the text field for the current frame so the
    /// parent panel layout can keep the transcript anchored without a one-frame
    /// jump while the focus/blur ease runs.
    #[must_use]
    pub fn predicted_focus_height_delta(&self, ctx: &egui::Context, enabled: bool) -> f32 {
        let focused = enabled && (self.has_focus(ctx) || self.wants_initial_focus);
        let now = ctx.input(|i| i.time);
        self.focus_height.predict_height_delta(
            now,
            focused,
            self.draft.text.is_empty(),
            REST_FIELD_HEIGHT,
            FOCUSED_MIN_FIELD_HEIGHT,
            MAX_FIELD_HEIGHT,
        )
    }

    #[cfg(test)]
    pub(crate) const fn is_focus_height_animating(&self) -> bool {
        self.focus_height.is_animating()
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
    /// Whether the panel's write rule allows the slash-command popup to open.
    pub slash_popup_allowed: bool,
    /// Whether the panel has a live agent. When `false`, the composer is disabled.
    pub live_agent: bool,
    /// Whether a full-screen program is using the terminal's alternate screen buffer.
    pub alternate_screen: bool,
    /// Whether the conversation view is currently active and eligible for focus.
    pub active: bool,
    /// Optional placeholder override.
    pub placeholder: Option<&'a str>,
    /// Optional model and effort chip label (for example `"Opus 5.5 · high"`).
    pub model_label: Option<&'a str>,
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
    /// Whether `Enter` submission is temporarily blocked during the post-Stop
    /// cooldown window because Stop restored the stopped prompt into the
    /// composer.
    pub enter_submit_blocked: bool,
}

impl<'a> ComposerProps<'a> {
    /// Construct default live, active props for `id_salt`.
    #[must_use]
    pub const fn new(id_salt: &'a str) -> Self {
        Self {
            id_salt,
            agent_kind: None,
            agent_state: AgentState::Idle,
            slash_popup_allowed: true,
            live_agent: true,
            alternate_screen: false,
            active: true,
            placeholder: None,
            model_label: None,
            question: None,
            permission_prompt: None,
            pasted_image: None,
            file_drop_hovered: false,
            send_click_blocked: false,
            enter_submit_blocked: false,
        }
    }
}

/// Result of one composer frame.
#[derive(Clone, Debug, Default)]
pub struct ComposerOutput {
    /// Actions emitted during this frame.
    pub actions: Vec<ComposerAction>,
    /// Whether the composer text field currently holds keyboard focus.
    pub has_focus: bool,
    /// `true` on the frame the user pressed `Ctrl+Escape` to return focus to the terminal.
    pub focus_released: bool,
    /// Rendered height of the text field (clamped at 8 lines).
    pub field_height: f32,
    /// Whether the text field content exceeds the 8-line height cap and scrolls.
    pub is_scrolling: bool,
    /// Whether the primary action button was rendered as the Stop button (`AgentState::Working`).
    pub stop_button_visible: bool,
    /// `true` when the person edited the draft text on this frame (typed,
    /// inserted a newline, stepped history, or clicked the `/` button).
    pub user_edited_text: bool,
    /// Validation or submit error currently shown in the widget, if any.
    pub submit_error: Option<String>,
    /// Rendered composer drop target rectangle in viewport-local egui points
    /// (same value stored in [`ComposerWidgetState::last_drop_rect`]).
    pub drop_rect: Option<Rect>,
    /// Screen rectangle of the primary Send/Stop button, used in UI tests.
    #[cfg(test)]
    pub(crate) primary_button_rect: Option<Rect>,
    /// Screen rectangle of the model control chip, used in UI tests.
    #[cfg(test)]
    pub(crate) model_chip_rect: Option<Rect>,
    /// Screen rectangle of the `/` commands button, used in UI tests.
    #[cfg(test)]
    pub(crate) slash_button_rect: Option<Rect>,
    /// Vertical scroll offset of the multiline text field, used in UI tests.
    #[cfg(test)]
    pub(crate) scroll_offset_y: f32,
}

/// Render the conversation composer and collect [`ComposerAction`]s.
pub fn show(ui: &mut Ui, state: &mut ComposerWidgetState, props: &ComposerProps<'_>) -> ComposerOutput {
    let mut output = ComposerOutput::default();
    let enabled = props.live_agent;
    state.accepts_input = enabled;
    let text_edit_id = ui.make_persistent_id((props.id_salt, "conversation_composer_input"));
    state.last_text_edit_id = Some(text_edit_id);

    if enabled && props.active && state.wants_initial_focus {
        ui.memory_mut(|mem| mem.request_focus(text_edit_id));
        lock_composer_focus(ui, text_edit_id);
        state.wants_initial_focus = false;
    }

    let panel_state = panel_agent_state(props);
    state.sync_panel_state_transition(panel_state);
    let slash_blocked = !props.slash_popup_allowed || !panel_state.allows_slash_popup();
    state
        .slash
        .sync_commands(props.agent_kind, &state.draft.text, slash_blocked);

    let was_focused = ui.memory(|mem| mem.has_focus(text_edit_id));
    if enabled && was_focused {
        update_ime_state(ui.ctx(), &mut state.ime_composing);
        lock_composer_focus(ui, text_edit_id);
        let popup_handled =
            !state.ime_composing && handle_slash_popup_keys(ui.ctx(), text_edit_id, &mut state.draft, &mut state.slash);
        if !popup_handled {
            handle_keyboard_events(ui, state, props, text_edit_id, &mut output);
        }
    } else {
        state.ime_composing = false;
    }

    state
        .slash
        .sync_commands(props.agent_kind, &state.draft.text, slash_blocked);
    let question_open = props.agent_state == AgentState::Asking && props.question.is_some();
    let has_non_whitespace_draft = !state.draft.is_empty_or_whitespace();
    let messages = plan_composer_messages(panel_state, has_non_whitespace_draft, state.submit_error.is_some());
    let placeholder = resolve_placeholder(props, messages.placeholder);
    let option_keys_disabled = panel_state.has_option_keys() && has_non_whitespace_draft;
    let vertical_resp = ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = SECTION_GAP;
        show_active_card(
            ui,
            state,
            props,
            enabled,
            option_keys_disabled,
            messages.card_notice,
            &mut output.actions,
        );
        show_composer_frame(
            ui,
            state,
            props,
            text_edit_id,
            placeholder,
            enabled,
            was_focused,
            &mut output,
        );
    });
    let composer_rect = vertical_resp.response.rect;
    if !question_open && props.permission_prompt.is_none() && !state.slash.commands().is_empty() {
        let mut selected_index = state.slash.selected_index;
        let chosen = show_floating_slash_popup(
            ui,
            text_edit_id,
            composer_rect,
            state.slash.commands(),
            &mut selected_index,
            enabled,
        );
        state.slash.selected_index = selected_index;
        if let Some(cmd) = chosen {
            state
                .slash
                .accept_command(ui.ctx(), text_edit_id, &mut state.draft, cmd);
            clear_error_if_valid(state);
            ui.memory_mut(|mem| mem.request_focus(text_edit_id));
        }
    }
    state.last_drop_rect = Some(composer_rect);
    output.drop_rect = Some(composer_rect);

    output.has_focus = ui.memory(|mem| mem.has_focus(text_edit_id));
    if enabled && props.active && output.has_focus {
        collect_clipboard_image_pastes(ui, state, props, &mut output.actions);
    }

    if enabled && output.has_focus {
        let focus_lock_ready = ui.memory(|mem| mem.had_focus_last_frame(text_edit_id));
        lock_composer_focus(ui, text_edit_id);
        if !focus_lock_ready {
            ui.ctx().request_repaint();
        }
    }
    output.submit_error.clone_from(&state.submit_error);
    output
}

fn show_active_card(
    ui: &mut Ui,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
    enabled: bool,
    option_keys_disabled: bool,
    card_notice: Option<(&str, horizon_core::CardNoticeTone)>,
    actions: &mut Vec<ComposerAction>,
) {
    if let Some(prompt) = props.permission_prompt {
        let before = actions.len();
        show_permission_card(
            ui,
            props.id_salt,
            prompt,
            enabled,
            option_keys_disabled,
            card_notice,
            actions,
        );
        if actions.len() > before {
            state.clear_submit_error();
        }
    } else if props.agent_state == AgentState::Asking
        && let Some(question) = props.question
    {
        show_question_card(ui, question, enabled, card_notice, actions);
    }
}

fn lock_composer_focus(ui: &Ui, text_edit_id: Id) {
    ui.memory_mut(|mem| {
        mem.set_focus_lock_filter(text_edit_id, COMPOSER_EVENT_FILTER);
    });
}

#[expect(
    clippy::too_many_arguments,
    reason = "composer frame painter takes widget state, props, focus snapshot, and output"
)]
fn show_composer_frame(
    ui: &mut Ui,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
    text_edit_id: Id,
    placeholder: &str,
    enabled: bool,
    was_focused: bool,
    output: &mut ComposerOutput,
) {
    let focused_now = ui.memory(|mem| mem.has_focus(text_edit_id));
    let frame = egui::Frame::new()
        .fill(composer_fill_color(enabled, props.file_drop_hovered))
        .stroke(composer_border_stroke(focused_now, enabled, props.file_drop_hovered))
        .corner_radius(CornerRadius::same(COMPOSER_RADIUS))
        .inner_margin(COMPOSER_MARGIN);

    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = SECTION_GAP;

        show_attachment_tiles(ui, &state.draft.attachments, enabled, &mut output.actions);

        if state.recovery_stash.is_some() {
            match show_stopped_draft_banner(ui, enabled, state.recovery_stash.is_swapped_draft()) {
                StoppedDraftBannerAction::Swap => state.swap_stashed_stopped_draft(),
                StoppedDraftBannerAction::Dismiss => state.dismiss_stashed_stopped_draft(),
                StoppedDraftBannerAction::None => {}
            }
        }

        let (field_height, is_scrolling, scroll_offset_y, field_changed) =
            show_multiline_field(ui, state, text_edit_id, placeholder, enabled);
        output.field_height = field_height;
        output.is_scrolling = is_scrolling;
        output.user_edited_text |= field_changed;
        #[cfg(test)]
        {
            output.scroll_offset_y = scroll_offset_y;
        }
        let _ = scroll_offset_y;

        let panel_state = panel_agent_state(props);
        let frame_messages = plan_composer_messages(
            panel_state,
            !state.draft.is_empty_or_whitespace(),
            state.submit_error.is_some(),
        );
        if frame_messages.show_inline_refusal
            && let Some(error_text) = state.submit_error.as_deref()
        {
            ui.label(egui::RichText::new(error_text).size(11.5).color(theme::PALETTE_RED()));
        }

        let mut insert_slash = false;
        let send_allowed = panel_state.can_send();
        let slash_enabled = enabled && props.slash_popup_allowed && panel_state.allows_slash_popup();
        let model_supported = props
            .agent_kind
            .is_some_and(|kind| model_command_for_agent(kind).is_some());
        let model_enabled = enabled && panel_state.allows_model_control();
        let row_props = ActionRowProps {
            agent_state: props.agent_state,
            has_draft: !state.draft.is_empty(),
            can_submit: state.draft.can_submit() && send_allowed && !props.send_click_blocked,
            enabled,
            slash_enabled,
            model_label: props.model_label,
            model_supported,
            model_enabled,
            hint: frame_messages.action_row_hint,
        };
        let row_result = show_action_row(ui, &row_props, &mut output.actions, &mut insert_slash);
        output.stop_button_visible = row_result.stop_visible;
        state.last_stop_button_rect = if row_result.stop_visible {
            row_result.primary_button_rect
        } else {
            None
        };
        #[cfg(test)]
        {
            let to_global = ui.ctx().layer_transform_to_global(ui.layer_id());
            state.last_stop_button_screen_rect = state
                .last_stop_button_rect
                .map(|rect| to_global.map_or(rect, |transform| transform * rect));
            output.primary_button_rect = row_result.primary_button_rect;
            output.model_chip_rect = row_result.model_chip_rect;
            output.slash_button_rect = row_result.slash_button_rect;
        }
        let _ = (
            row_result.primary_button_rect,
            row_result.model_chip_rect,
            row_result.slash_button_rect,
        );

        handle_action_row_clicks(
            ui,
            state,
            panel_state,
            text_edit_id,
            &row_props,
            &row_result,
            insert_slash,
            output,
        );

        let keep_focus_on_stop = was_focused
            && enabled
            && (row_result.stop_clicked
                || row_result.stop_pressed
                || (props.send_click_blocked && pointer_in_rect(ui, row_result.primary_button_rect)));
        if keep_focus_on_stop {
            ui.memory_mut(|mem| mem.request_focus(text_edit_id));
            lock_composer_focus(ui, text_edit_id);
        }
    });
}

#[expect(
    clippy::too_many_arguments,
    reason = "click handler takes action-row props, result, and widget state"
)]
fn handle_action_row_clicks(
    ui: &Ui,
    state: &mut ComposerWidgetState,
    panel_state: PanelAgentState,
    text_edit_id: Id,
    row_props: &ActionRowProps<'_>,
    row_result: &paint::ActionRowResult,
    insert_slash: bool,
    output: &mut ComposerOutput,
) {
    let actions = &mut output.actions;
    if row_result.attach_clicked && row_props.enabled {
        if state.draft.attachments.len() < ComposerLimits::MAX_ATTACHMENTS {
            actions.push(ComposerAction::AttachImage(ImageAttachmentData::PickFile));
        } else {
            state.submit_error = Some(
                ComposerError::TooManyAttachments {
                    count: state.draft.attachments.len() + 1,
                    max: ComposerLimits::MAX_ATTACHMENTS,
                }
                .to_string(),
            );
        }
    }
    if row_result.send_clicked && row_props.enabled {
        if let Some(err) = panel_state.send_blocked_error() {
            state.set_state_submit_error(err.to_string(), panel_state);
        } else {
            commit_submit(state, actions);
        }
    }
    if row_result.model_clicked && row_props.model_enabled {
        actions.push(ComposerAction::OpenModelPicker);
    }
    if insert_slash && row_props.slash_enabled {
        output.user_edited_text = true;
        state.slash.reopen();
        let result = if state.draft.text.is_empty() {
            state.draft.set_text("/")
        } else if !state.draft.text.starts_with('/') {
            let next = format!("/{}", state.draft.text);
            state.draft.set_text(next)
        } else {
            Ok(())
        };
        match result {
            Ok(()) => clear_error_if_valid(state),
            Err(err) => state.submit_error = Some(err.to_string()),
        }
        ui.memory_mut(|mem| mem.request_focus(text_edit_id));
    }
}

fn panel_agent_state(props: &ComposerProps<'_>) -> PanelAgentState {
    if !props.live_agent {
        return PanelAgentState::Exited;
    }
    if props.alternate_screen {
        return PanelAgentState::AlternateScreen;
    }
    if let Some(prompt) = props.permission_prompt {
        if prompt.kind == PermissionPromptKind::AgentOverlay {
            return PanelAgentState::OverlayOpen;
        }
        return PanelAgentState::PermissionOpen(PermissionPromptForm::from_prompt(prompt));
    }
    match props.agent_state {
        AgentState::Working => PanelAgentState::Working,
        AgentState::Asking => match props.question {
            Some(question) => PanelAgentState::QuestionOpen(QuestionCardForm::from_question(question)),
            None => PanelAgentState::QuestionOpen(QuestionCardForm::Fallback),
        },
        AgentState::Idle => PanelAgentState::WaitingForInput,
    }
}

fn resolve_placeholder<'a>(props: &'a ComposerProps<'a>, default_placeholder: &'a str) -> &'a str {
    if !props.live_agent {
        return default_placeholder;
    }
    props.placeholder.unwrap_or(default_placeholder)
}

fn update_ime_state(ctx: &egui::Context, ime_composing: &mut bool) {
    ctx.input(|input| {
        for event in &input.events {
            if let Event::Ime(ime) = event {
                match ime {
                    ImeEvent::Preedit { text, .. } => *ime_composing = !text.is_empty(),
                    _ => *ime_composing = false,
                }
            }
        }
    });
}

fn commit_submit(state: &mut ComposerWidgetState, actions: &mut Vec<ComposerAction>) {
    let snapshot = state.draft.clone();
    match state.draft.try_take_submit_action() {
        Ok(action) => {
            if let ComposerAction::Submit { ref text, .. } = action {
                state.apply_recovery_event(RecoveryEvent::Send {
                    submitted_text: text.clone(),
                });
            } else {
                state.submit_error = None;
            }
            state.last_submitted_draft = Some(snapshot);
            actions.push(action);
        }
        Err(err) => {
            if !state.draft.is_empty() || err != ComposerError::EmptySubmission {
                state.submit_error = Some(err.to_string());
            }
        }
    }
}

fn clear_error_if_valid(state: &mut ComposerWidgetState) {
    if state.draft.is_empty() || state.draft.validate_submit().is_ok() {
        state.clear_submit_error();
    }
}

fn show_multiline_field(
    ui: &mut Ui,
    state: &mut ComposerWidgetState,
    text_edit_id: Id,
    placeholder: &str,
    enabled: bool,
) -> (f32, bool, f32, bool) {
    let available_width = ui.available_width().max(40.0);
    let font_id = FontId::proportional(FIELD_FONT_SIZE);
    let line_height = ui.fonts_mut(|fonts| fonts.row_height(&font_id)).max(14.0);
    let rest_height = (line_height * REST_FIELD_LINES).max(REST_FIELD_HEIGHT);
    let cap_height = (line_height * MAX_FIELD_LINES).min(MAX_FIELD_HEIGHT);
    let focused_min_height = (line_height * FOCUSED_MIN_FIELD_LINES)
        .max(FOCUSED_MIN_FIELD_HEIGHT)
        .min(cap_height);

    let has_focus = enabled && ui.memory(|mem| mem.has_focus(text_edit_id));
    let now = ui.input(|i| i.time);
    let (animated_min_height, is_animating) = state.focus_height.step(
        now,
        has_focus,
        state.draft.text.is_empty(),
        rest_height,
        focused_min_height,
    );
    if is_animating {
        ui.ctx().request_repaint();
    }

    let galley = ui.painter().layout(
        if state.draft.text.is_empty() {
            " ".to_owned()
        } else {
            state.draft.text.clone()
        },
        font_id.clone(),
        theme::FG(),
        available_width,
    );
    let content_height = galley.size().y.max(rest_height);
    let (field_height, is_scrolling) = field_height_for_galley(content_height, animated_min_height, cap_height);
    state.focus_height.record_rendered(field_height, content_height);

    let previous_len = state.draft.text.len();
    let mut truncated = false;
    let mut changed = false;

    let scroll_output = ScrollArea::vertical()
        .id_salt((text_edit_id, "scroll"))
        .min_scrolled_height(animated_min_height)
        .max_height(cap_height)
        .show(ui, |ui| {
            let viewport_focused = ui.input(|i| i.focused);
            ui.visuals_mut().text_cursor.blink = false;
            if has_focus && viewport_focused {
                let last_interaction = *state.last_caret_activity.get_or_insert(now);
                let (caret_visible, wake_in) = caret_blink_schedule(now, last_interaction);
                if !caret_visible {
                    ui.visuals_mut().text_cursor.stroke.width = 0.0;
                }
                ui.ctx().request_repaint_after(wake_in);
            } else {
                state.last_caret_activity = None;
            }

            let mut buffer = ByteLimitedBuffer::new(&mut state.draft.text, ComposerLimits::MAX_DRAFT_BYTES);
            let edit = TextEdit::multiline(&mut buffer)
                .id(text_edit_id)
                .frame(egui::Frame::NONE)
                .font(font_id)
                .text_color(if enabled { theme::FG() } else { theme::FG_DIM() })
                .hint_text(
                    egui::RichText::new(placeholder)
                        .size(FIELD_FONT_SIZE)
                        .color(theme::FG_DIM()),
                )
                .desired_width(available_width)
                .desired_rows(1)
                .min_size(egui::vec2(available_width, animated_min_height))
                .event_filter(COMPOSER_EVENT_FILTER)
                .return_key(None)
                .interactive(enabled);

            let response = ui.add(edit);
            truncated = buffer.was_truncated();
            changed = response.changed();
            if changed || response.gained_focus() {
                state.last_caret_activity = Some(now);
            }
        });

    if changed && state.draft.text.len() != previous_len {
        state.history.reset_navigation();
    }
    if truncated {
        state.submit_error = Some(format!(
            "draft length exceeds limit of {} bytes; extra text was not inserted",
            ComposerLimits::MAX_DRAFT_BYTES
        ));
    } else if changed {
        clear_error_if_valid(state);
    }

    (
        field_height,
        is_scrolling,
        scroll_output.state.clamped_offset().y,
        changed,
    )
}

fn collect_clipboard_image_pastes(
    ui: &Ui,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
    actions: &mut Vec<ComposerAction>,
) {
    let mut remaining_slots = ComposerLimits::MAX_ATTACHMENTS.saturating_sub(state.draft.attachments.len());

    for image in take_pasted_images(ui.ctx()) {
        if remaining_slots > 0 {
            remaining_slots -= 1;
            actions.push(ComposerAction::AttachImage(image));
        } else {
            state.submit_error = Some(
                ComposerError::TooManyAttachments {
                    count: state.draft.attachments.len() + 1,
                    max: ComposerLimits::MAX_ATTACHMENTS,
                }
                .to_string(),
            );
            break;
        }
    }
    if let Some(pasted) = &props.pasted_image {
        if remaining_slots > 0 {
            actions.push(ComposerAction::AttachImage(pasted.clone()));
        } else {
            state.submit_error = Some(
                ComposerError::TooManyAttachments {
                    count: state.draft.attachments.len() + 1,
                    max: ComposerLimits::MAX_ATTACHMENTS,
                }
                .to_string(),
            );
        }
    }
}

fn caret_blink_schedule(now: f64, last_interaction: f64) -> (bool, Duration) {
    let elapsed = (now - last_interaction).max(0.0);
    let full_cycle = 2.0 * CARET_BLINK_HALF_CYCLE_SECS;
    let phase = (elapsed + CARET_BLINK_LEAD_SECS) % full_cycle;
    let visible = phase < CARET_BLINK_HALF_CYCLE_SECS;
    let remaining = if visible {
        CARET_BLINK_HALF_CYCLE_SECS - phase
    } else {
        full_cycle - phase
    };
    (visible, Duration::from_secs_f64(remaining + CARET_BLINK_LEAD_SECS))
}

/// Expose the maximum composer text-field height (8 lines) for callers and layout.
#[must_use]
pub const fn max_field_height() -> f32 {
    MAX_FIELD_HEIGHT
}

/// Expose the composer margin for callers aligning surrounding elements.
#[must_use]
pub const fn composer_margin() -> Margin {
    COMPOSER_MARGIN
}
