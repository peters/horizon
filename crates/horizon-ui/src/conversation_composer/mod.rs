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
mod input;
mod paint;
mod prompt_card;
mod slash_popup;
#[cfg(test)]
mod tests;

use std::time::Duration;

use egui::{CornerRadius, Event, FontId, Id, ImeEvent, Key, Margin, Rect, ScrollArea, TextEdit, Ui};
use horizon_conversation::{
    AgentKind, AgentState, ComposerAction, ComposerDraft, ComposerError, ComposerKey, ComposerLimits, ForwardedKey,
    ImageAttachmentData, KeyInput, PermissionPrompt, PermissionPromptForm, PromptHistory, Question, QuestionCardForm,
    model_command_for_agent, resolve_key_action,
};
use horizon_core::{ComposerWriteOutcome, PanelAgentState, plan_forwarded_key};

use self::drops::validate_dropped_files;
pub use self::drops::{ComposerDropRefusal, DroppedFileOffer};

use crate::theme;

use self::input::{
    ByteLimitedBuffer, COMPOSER_EVENT_FILTER, ComposerFrameEvent, collect_composer_frame_events, consume_copy_event,
    consume_key_event, consume_text_event, cursor_line_flags, has_text_selection, insert_newline_at_cursor,
    is_plain_ctrl_c_modifiers, map_egui_key, set_cursor_to_end, take_pasted_images,
};
use self::paint::{
    ActionRowProps, COMPOSER_MARGIN, COMPOSER_RADIUS, FIELD_FONT_SIZE, FIELD_LINE_HEIGHT, MAX_FIELD_HEIGHT,
    SECTION_GAP, composer_border_stroke, composer_fill_color, field_height_for_galley, show_action_row,
    show_attachment_tiles, show_question_card,
};
use self::prompt_card::{permission_option_for_key, show_permission_card};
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
    /// Selected option index on the active question card, if any.
    pub selected_question_option: Option<usize>,
    /// Validation or submit error currently displayed by the widget, if any.
    submit_error: Option<String>,
    /// Snapshot of the most recently taken submit draft so the host can
    /// restore both text and attachments if immediate or delayed execution
    /// aborts before the agent receives the complete sequence.
    last_submitted_draft: Option<ComposerDraft>,
    ime_composing: bool,
    wants_initial_focus: bool,
    last_text_edit_id: Option<Id>,
    last_drop_rect: Option<Rect>,
    accepts_input: bool,
    last_caret_activity: Option<f64>,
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
            selected_question_option: None,
            submit_error: None,
            last_submitted_draft: None,
            ime_composing: false,
            wants_initial_focus: true,
            last_text_edit_id: None,
            last_drop_rect: None,
            accepts_input: true,
            last_caret_activity: None,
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
    }

    /// Clear any displayed inline refusal or submit error message.
    pub fn clear_submit_error(&mut self) {
        self.submit_error = None;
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

    if props.agent_state != AgentState::Asking {
        state.selected_question_option = None;
    }

    if enabled && props.active && state.wants_initial_focus {
        ui.memory_mut(|mem| mem.request_focus(text_edit_id));
        lock_composer_focus(ui, text_edit_id);
        state.wants_initial_focus = false;
    }

    let panel_state = panel_agent_state(props);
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
    let placeholder = resolve_placeholder(props, panel_state);
    let vertical_resp = ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = SECTION_GAP;

        if let Some(prompt) = props.permission_prompt {
            show_permission_card(ui, props.id_salt, prompt, enabled, &mut output.actions);
        } else if props.agent_state == AgentState::Asking
            && let Some(question) = props.question
        {
            show_question_card(
                ui,
                question,
                &mut state.selected_question_option,
                enabled,
                &mut output.actions,
            );
        }

        show_composer_frame(ui, state, props, text_edit_id, placeholder, enabled, &mut output);
    });
    let composer_rect = vertical_resp.response.rect;
    if !question_open && !state.slash.commands().is_empty() {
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

fn lock_composer_focus(ui: &Ui, text_edit_id: Id) {
    ui.memory_mut(|mem| {
        mem.set_focus_lock_filter(text_edit_id, COMPOSER_EVENT_FILTER);
    });
}

fn show_composer_frame(
    ui: &mut Ui,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
    text_edit_id: Id,
    placeholder: &str,
    enabled: bool,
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

        let (field_height, is_scrolling, scroll_offset_y) =
            show_multiline_field(ui, state, text_edit_id, placeholder, enabled);
        output.field_height = field_height;
        output.is_scrolling = is_scrolling;
        #[cfg(test)]
        {
            output.scroll_offset_y = scroll_offset_y;
        }
        let _ = scroll_offset_y;

        if let Some(error_text) = state.submit_error.as_deref() {
            ui.label(egui::RichText::new(error_text).size(11.5).color(theme::PALETTE_RED()));
        }

        let mut insert_slash = false;
        let panel_state = panel_agent_state(props);
        let send_allowed = panel_state.can_send();
        let model_clickable = props
            .agent_kind
            .is_some_and(|kind| model_command_for_agent(kind).is_some());
        let row_props = ActionRowProps {
            agent_state: props.agent_state,
            can_submit: state.draft.can_submit() && send_allowed,
            enabled,
            model_label: props.model_label,
            model_clickable,
            hint: panel_state.composer_hint(),
        };
        let row_result = show_action_row(ui, &row_props, &mut output.actions, &mut insert_slash);
        output.stop_button_visible = row_result.stop_visible;
        #[cfg(test)]
        {
            output.primary_button_rect = row_result.primary_button_rect;
            output.model_chip_rect = row_result.model_chip_rect;
        }
        let _ = (row_result.primary_button_rect, row_result.model_chip_rect);

        if row_result.attach_clicked && enabled {
            if state.draft.attachments.len() < ComposerLimits::MAX_ATTACHMENTS {
                output
                    .actions
                    .push(ComposerAction::AttachImage(ImageAttachmentData::PickFile));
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
        if row_result.send_clicked && enabled {
            if let Some(err) = panel_state.send_blocked_error() {
                state.submit_error = Some(err.to_string());
            } else {
                commit_submit(state, &mut output.actions);
            }
        }
        if row_result.model_clicked && enabled {
            output.actions.push(ComposerAction::OpenModelPicker);
        }
        if insert_slash && enabled {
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
    });
}

fn panel_agent_state(props: &ComposerProps<'_>) -> PanelAgentState {
    if !props.live_agent {
        return PanelAgentState::Exited;
    }
    if props.alternate_screen {
        return PanelAgentState::AlternateScreen;
    }
    if let Some(prompt) = props.permission_prompt {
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

fn resolve_placeholder<'a>(props: &'a ComposerProps<'a>, panel_state: PanelAgentState) -> &'a str {
    if !props.live_agent {
        return panel_state.composer_placeholder();
    }
    props.placeholder.unwrap_or_else(|| panel_state.composer_placeholder())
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

fn handle_keyboard_events(
    ui: &mut Ui,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
    text_edit_id: Id,
    output: &mut ComposerOutput,
) {
    let (cursor_on_first_line, cursor_on_last_line, cursor_char_idx) =
        cursor_line_flags(ui.ctx(), text_edit_id, &state.draft.text);
    let selection_active = has_text_selection(ui.ctx(), text_edit_id);
    let panel_state = panel_agent_state(props);

    let frame_events = collect_composer_frame_events(ui.ctx());

    for event in frame_events {
        match event {
            ComposerFrameEvent::PlainCtrlCCopy { modifiers } => {
                handle_plain_ctrl_c_copy(
                    ui.ctx(),
                    state,
                    props,
                    panel_state,
                    modifiers,
                    selection_active,
                    cursor_on_first_line,
                    cursor_on_last_line,
                    &mut output.actions,
                );
            }
            ComposerFrameEvent::Key { key, modifiers } => {
                if key == Key::Escape && modifiers.ctrl && !modifiers.mac_cmd && !modifiers.alt && !modifiers.shift {
                    consume_key_event(ui.ctx(), Key::Escape);
                    state.release_focus(ui.ctx());
                    output.focus_released = true;
                    return;
                }

                if let Some(prompt) = props.permission_prompt
                    && !state.ime_composing
                    && state.draft.is_empty()
                    && let Some((option, ch)) = permission_option_for_key(prompt, key, modifiers)
                {
                    consume_key_event(ui.ctx(), key);
                    consume_text_event(ui.ctx(), ch);
                    state.clear_submit_error();
                    output.actions.push(ComposerAction::AnswerPermission { option });
                    continue;
                }

                let Some(composer_key) = map_egui_key(key) else {
                    continue;
                };
                if composer_key == ComposerKey::Char('c') && (selection_active || !is_plain_ctrl_c_modifiers(modifiers))
                {
                    continue;
                }
                let key_input = KeyInput {
                    key: composer_key,
                    shift: modifiers.shift,
                    ctrl: modifiers.ctrl,
                    alt: modifiers.alt,
                    command: modifiers.command,
                    ime_composing: state.ime_composing,
                    cursor_on_first_line,
                    cursor_on_last_line,
                };

                let plain_enter = composer_key == ComposerKey::Enter
                    && !modifiers.shift
                    && !modifiers.ctrl
                    && !modifiers.alt
                    && !modifiers.command
                    && !state.ime_composing;

                let Some(action) = resolve_key_action(key_input, &state.draft, props.agent_state) else {
                    if plain_enter && !state.draft.is_empty() {
                        consume_key_event(ui.ctx(), key);
                        if let Some(err) = panel_state.send_blocked_error() {
                            state.submit_error = Some(err.to_string());
                        } else {
                            commit_submit(state, &mut output.actions);
                        }
                    }
                    continue;
                };

                apply_resolved_key_action(
                    ui.ctx(),
                    state,
                    props,
                    panel_state,
                    ResolvedKeyCtx {
                        text_edit_id,
                        key,
                        composer_key,
                        cursor_char_idx,
                    },
                    action,
                    &mut output.actions,
                );
            }
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "helper isolates plain Ctrl+C copy forwarding from the main keyboard dispatch loop"
)]
fn handle_plain_ctrl_c_copy(
    ctx: &egui::Context,
    state: &ComposerWidgetState,
    props: &ComposerProps<'_>,
    panel_state: PanelAgentState,
    modifiers: egui::Modifiers,
    selection_active: bool,
    cursor_on_first_line: bool,
    cursor_on_last_line: bool,
    actions: &mut Vec<ComposerAction>,
) {
    if selection_active {
        return;
    }
    let key_input = KeyInput {
        key: ComposerKey::Char('c'),
        shift: false,
        ctrl: true,
        alt: false,
        command: modifiers.command,
        ime_composing: state.ime_composing,
        cursor_on_first_line,
        cursor_on_last_line,
    };
    if let Some(ComposerAction::ForwardKey(forwarded)) = resolve_key_action(key_input, &state.draft, props.agent_state)
        && matches!(
            plan_forwarded_key(forwarded, panel_state),
            ComposerWriteOutcome::Write(_)
        )
    {
        consume_copy_event(ctx);
        actions.push(ComposerAction::ForwardKey(forwarded));
    }
}

#[derive(Clone, Copy)]
struct ResolvedKeyCtx {
    text_edit_id: Id,
    key: Key,
    composer_key: ComposerKey,
    cursor_char_idx: Option<usize>,
}

fn apply_resolved_key_action(
    ctx: &egui::Context,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
    panel_state: PanelAgentState,
    key_ctx: ResolvedKeyCtx,
    action: ComposerAction,
    actions: &mut Vec<ComposerAction>,
) {
    match action {
        ComposerAction::Submit { .. } => {
            consume_key_event(ctx, key_ctx.key);
            if let Some(err) = panel_state.send_blocked_error() {
                state.submit_error = Some(err.to_string());
            } else {
                commit_submit(state, actions);
            }
        }
        ComposerAction::InsertNewline => {
            consume_key_event(ctx, key_ctx.key);
            match insert_newline_at_cursor(ctx, key_ctx.text_edit_id, state, key_ctx.cursor_char_idx) {
                Ok(()) => {
                    clear_error_if_valid(state);
                    actions.push(ComposerAction::InsertNewline);
                }
                Err(err) => {
                    state.submit_error = Some(err.to_string());
                }
            }
        }
        ComposerAction::HistoryPrev => {
            if let Some(entry) = state.history.step_prev(&state.draft.text).map(str::to_owned) {
                consume_key_event(ctx, key_ctx.key);
                if state.draft.set_text(entry).is_ok() {
                    set_cursor_to_end(ctx, key_ctx.text_edit_id, &state.draft.text);
                    clear_error_if_valid(state);
                    actions.push(ComposerAction::HistoryPrev);
                }
            }
        }
        ComposerAction::HistoryNext => {
            if let Some(entry) = state.history.step_next().map(str::to_owned) {
                consume_key_event(ctx, key_ctx.key);
                if state.draft.set_text(entry).is_ok() {
                    set_cursor_to_end(ctx, key_ctx.text_edit_id, &state.draft.text);
                    clear_error_if_valid(state);
                    actions.push(ComposerAction::HistoryNext);
                }
            }
        }
        ComposerAction::ForwardKey(forwarded) => {
            if matches!(
                plan_forwarded_key(forwarded, panel_state),
                ComposerWriteOutcome::Write(_)
            ) {
                consume_key_event(ctx, key_ctx.key);
                if forwarded == ForwardedKey::Space {
                    consume_text_event(ctx, ' ');
                }
                actions.push(ComposerAction::ForwardKey(forwarded));
            } else if matches!(panel_state, PanelAgentState::PermissionOpen(_)) && forwarded == ForwardedKey::Enter {
                consume_key_event(ctx, key_ctx.key);
            }
        }
        ComposerAction::AnswerQuestion { option } => {
            if props.permission_prompt.is_none()
                && props.question.is_some_and(|question| option < question.options.len())
            {
                consume_key_event(ctx, key_ctx.key);
                if let ComposerKey::Char(ch) = key_ctx.composer_key {
                    consume_text_event(ctx, ch);
                }
                if props.question.is_some_and(|q| !q.multi_select) {
                    state.selected_question_option = Some(option);
                }
                actions.push(ComposerAction::AnswerQuestion { option });
            }
        }
        other => actions.push(other),
    }
}

fn commit_submit(state: &mut ComposerWidgetState, actions: &mut Vec<ComposerAction>) {
    let snapshot = state.draft.clone();
    match state.draft.try_take_submit_action() {
        Ok(action) => {
            if let ComposerAction::Submit { ref text, .. } = action {
                state.history.push(text.clone());
            }
            state.last_submitted_draft = Some(snapshot);
            state.submit_error = None;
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
        state.submit_error = None;
    }
}

fn show_multiline_field(
    ui: &mut Ui,
    state: &mut ComposerWidgetState,
    text_edit_id: Id,
    placeholder: &str,
    enabled: bool,
) -> (f32, bool, f32) {
    let available_width = ui.available_width().max(40.0);
    let font_id = FontId::proportional(FIELD_FONT_SIZE);
    let line_height = ui.fonts_mut(|fonts| fonts.row_height(&font_id)).max(14.0);
    let cap_height = (line_height * 8.0).min(MAX_FIELD_HEIGHT);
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
    let (field_height, is_scrolling) = field_height_for_galley(galley.size().y, FIELD_LINE_HEIGHT, cap_height);

    let previous_len = state.draft.text.len();
    let mut truncated = false;
    let mut changed = false;

    let scroll_output = ScrollArea::vertical()
        .id_salt((text_edit_id, "scroll"))
        .max_height(cap_height)
        .show(ui, |ui| {
            // Static caret: never schedule periodic blink repaints while idle.
            ui.visuals_mut().text_cursor.blink = false;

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
                .min_size(egui::vec2(available_width, FIELD_LINE_HEIGHT))
                .event_filter(COMPOSER_EVENT_FILTER)
                .return_key(None)
                .interactive(enabled);

            let response = ui.add(edit);
            truncated = buffer.was_truncated();
            changed = response.changed();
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

    (field_height, is_scrolling, scroll_output.state.clamped_offset().y)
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
