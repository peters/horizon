//! Keyboard event dispatch for the conversation composer widget.
//!
//! Every key consumption and draft-change decision is derived from the single
//! three-column table [`plan_composer_key_rule`] in `horizon-core`.

use egui::{Id, Key, Modifiers, Ui};
use horizon_conversation::{
    AgentKind, AgentState, ComposerAction, ComposerError, ComposerKey, ForwardedKey, HistoryStep, KeyInput,
    QuestionCardForm, resolve_key_action,
};
use horizon_core::{
    ComposerKeyClass, ComposerKeyWrite, ModelSwitchComposerGate, PanelAgentState, plan_composer_key_rule,
    plan_composer_submit_rule,
};

use super::card_space::key_needs_shown_composer;
use super::caret_rows::{CaretRows, caret_rows};
use super::focus_height::ComposerFrameLayout;
use super::input::{
    ComposerFrameEvent, active_prompt_suggestion, collect_composer_frame_events, consume_copy_event, consume_key_event,
    consume_leading_whitespace_events, consume_one_key_event, consume_one_text_event, consume_text_event,
    has_label_selection, has_text_selection, insert_newline_at_cursor, is_plain_ctrl_c_modifiers, map_egui_key,
    set_cursor, set_cursor_to_end,
};
use super::prompt_card::permission_option_for_key;
use super::submit::submit_from_field;
use super::{ComposerOutput, ComposerProps, ComposerWidgetState, clear_error_if_valid, panel_agent_state};

#[derive(Clone, Copy)]
struct FrameKeyCtx {
    text_edit_id: Id,
    panel_state: PanelAgentState,
    key_state: AgentState,
    stop_behind_card: bool,
    caret: CaretRows,
    selection_active: bool,
    draft_empty_for_shortcuts: bool,
}

pub(super) fn handle_keyboard_events(
    ui: &mut Ui,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
    text_edit_id: Id,
    frame_layout: &ComposerFrameLayout,
    output: &mut ComposerOutput,
) {
    state.place_caret_after_restored_text(ui.ctx(), text_edit_id);
    let caret = caret_rows(ui, text_edit_id, &state.draft.text, frame_layout);
    let panel_state = panel_agent_state(props);
    // A queued question is visible, but the message field still owns the keys.
    let queued = panel_state == PanelAgentState::QuestionOpen(QuestionCardForm::Queued);
    let draft_empty_for_shortcuts = if !queued
        && matches!(
            panel_state,
            PanelAgentState::PermissionOpen(_) | PanelAgentState::OverlayOpen | PanelAgentState::QuestionOpen(_)
        ) {
        state.draft.is_empty_or_whitespace()
    } else {
        state.draft.is_empty()
    };

    if draft_empty_for_shortcuts && !state.ime_composing {
        let ws_rule = plan_composer_key_rule(ComposerKeyClass::WhitespaceOnlyInput, panel_state);
        if ws_rule.consume && !ws_rule.may_change_draft {
            consume_leading_whitespace_events(ui.ctx());
        }
    }

    let frame_ctx = FrameKeyCtx {
        text_edit_id,
        panel_state,
        key_state: if queued { AgentState::Idle } else { props.agent_state },
        stop_behind_card: queued && props.stop_behind_card,
        caret,
        selection_active: has_text_selection(ui.ctx(), text_edit_id),
        draft_empty_for_shortcuts,
    };

    if !(frame_ctx.draft_empty_for_shortcuts && frame_ctx.panel_state.has_option_keys()) {
        state.protect_draft_navigation(ui.ctx(), caret.on_first, caret.on_last);
    }
    for event in collect_composer_frame_events(ui.ctx()) {
        match event {
            ComposerFrameEvent::PlainCtrlCCopy { modifiers } => {
                state.clear_marked_choice();
                handle_plain_ctrl_c_copy(ui.ctx(), state, props, frame_ctx, modifiers, &mut output.actions);
            }
            ComposerFrameEvent::Key { key, modifiers, repeat } => {
                if frame_ctx.draft_empty_for_shortcuts
                    && !state.ime_composing
                    && consume_premature_choice_key(ui.ctx(), state, props, frame_ctx, key, modifiers, repeat)
                {
                    continue;
                }
                let mark = state.marked_choice().cloned();
                if state.marked_choice_key(ui.ctx(), props, panel_state, key, modifiers, &mut output.actions) {
                    continue;
                }
                let released = handle_single_key_event(ui.ctx(), state, props, frame_ctx, key, modifiers, output);
                state.clear_mark_after_key(mark.as_ref());
                if released {
                    return;
                }
            }
        }
    }
}

/// A held option key can repeat after the mark has scrolled into view. Two
/// fresh presses can also land in the same frame, before the first paint.
/// A pointer press cancels the mark. It must win over a simultaneous
/// confirmation even before the painter observes the press.
fn consume_premature_choice_key(
    ctx: &egui::Context,
    state: &ComposerWidgetState,
    props: &ComposerProps<'_>,
    frame: FrameKeyCtx,
    key: Key,
    modifiers: Modifiers,
    repeat: bool,
) -> bool {
    let unconfirmed = state
        .marked_choice()
        .filter(|mark| mark.settles() || ctx.input(|input| input.pointer.any_pressed()));
    if (!repeat && unconfirmed.is_none()) || !frame.panel_state.has_option_keys() {
        return false;
    }
    if key == Key::Enter && modifiers.is_none() {
        consume_key_event(ctx, key);
        return true;
    }
    let option = if let Some(prompt) = props.permission_prompt {
        permission_option_for_key(prompt, key, modifiers)
    } else if frame.key_state == AgentState::Asking
        && modifiers.is_none()
        && let Some(ComposerKey::Char(ch @ '1'..='9')) = map_egui_key(key)
    {
        let Ok(digit) = u8::try_from(ch) else {
            return false;
        };
        let index = usize::from(digit - b'1');
        props.question.filter(|q| index < q.options.len()).map(|_| (index, ch))
    } else {
        None
    };
    let Some((index, ch)) = option else {
        return false;
    };
    if repeat || unconfirmed.is_some_and(|mark| mark.index == index) {
        consume_key_event(ctx, key);
        consume_text_event(ctx, ch);
        return true;
    }
    false
}

impl ComposerWidgetState {
    pub(crate) fn explain_held_enter(&mut self, panel_state: PanelAgentState, kind: Option<AgentKind>) {
        let reason = self
            .submit_hold
            .filter(|hold| panel_state.can_send_to(kind) || matches!(hold, super::input::SubmitHold::Offline { .. }))
            .map(|hold| hold.message().to_owned())
            .or_else(|| super::input::blocked_send_message(panel_state, kind))
            .unwrap_or_else(|| "Draft kept. Press Enter again to send.".to_owned());
        self.set_send_refusal(reason, panel_state);
    }

    pub(crate) const fn is_terminal_handoff(key: Key, modifiers: Modifiers) -> bool {
        matches!(key, Key::Escape) && is_plain_ctrl_c_modifiers(modifiers)
    }
}

/// Handle one pressed key event; returns `true` if focus was released and the
/// loop should stop processing remaining events in this frame.
fn handle_single_key_event(
    ctx: &egui::Context,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
    frame_ctx: FrameKeyCtx,
    key: Key,
    modifiers: Modifiers,
    output: &mut ComposerOutput,
) -> bool {
    if ComposerWidgetState::is_terminal_handoff(key, modifiers) {
        consume_key_event(ctx, Key::Escape);
        state.release_focus(ctx);
        state.focus_intent = super::FocusIntent::Terminal;
        output.focus_released = true;
        return true;
    }

    if !props.model_change_pending
        && let Some(prompt) = props.permission_prompt
        && !state.ime_composing
        && frame_ctx.draft_empty_for_shortcuts
        && let Some((option, ch)) = permission_option_for_key(prompt, key, modifiers)
    {
        let rule = plan_composer_key_rule(ComposerKeyClass::OptionKey, frame_ctx.panel_state);
        if rule.consume {
            consume_key_event(ctx, key);
            consume_text_event(ctx, ch);
        }
        if rule.terminal_write == ComposerKeyWrite::Write && state.option_key_answers(props, option, ch) {
            if state.draft.text.trim().is_empty() {
                state.draft.text.clear();
            }
            state.clear_submit_error();
            output.actions.push(ComposerAction::AnswerPermission { option });
        }
        return false;
    }

    if try_accept_prompt_suggestion(ctx, state, props, frame_ctx, key, modifiers, output) {
        return false;
    }

    let Some(composer_key) = map_egui_key(key) else {
        return false;
    };
    if composer_key == ComposerKey::Char('c') && (frame_ctx.selection_active || !is_plain_ctrl_c_modifiers(modifiers)) {
        return false;
    }
    let key_input = KeyInput {
        key: composer_key,
        shift: modifiers.shift,
        ctrl: modifiers.ctrl,
        alt: modifiers.alt,
        command: modifiers.command,
        ime_composing: state.ime_composing,
        cursor_on_first_line: frame_ctx.caret.on_first,
        cursor_on_last_line: frame_ctx.caret.on_last,
    };

    let plain_enter = composer_key == ComposerKey::Enter
        && !modifiers.shift
        && !modifiers.ctrl
        && !modifiers.alt
        && !modifiers.command
        && !state.ime_composing;

    // The agent works behind the card of waiting questions: Escape stops it,
    // with or without a draft. Each other key stays with the message field.
    let key_state = if frame_ctx.stop_behind_card && composer_key == ComposerKey::Escape {
        AgentState::Working
    } else {
        frame_ctx.key_state
    };
    let action = resolve_key_action(key_input, &state.draft, key_state);
    if state.card_owns_body() && key_needs_shown_composer(action.as_ref(), plain_enter, &state.draft) {
        consume_key_event(ctx, key);
        return false;
    }
    let Some(action) = action else {
        if plain_enter && !state.draft.is_empty() {
            handle_submit_key(
                ctx,
                state,
                frame_ctx,
                props.working_send_kind(),
                props.model_change_pending,
                key,
                &mut output.actions,
            );
        }
        return false;
    };

    apply_resolved_key_action(ctx, state, props, frame_ctx, key, composer_key, action, output);
    false
}

/// Fill the agent's dim prompt suggestion into the editable local draft on
/// plain `Tab` or `Space` when the text field is empty and the panel is
/// waiting for input. Writes zero bytes to the terminal. While a read is
/// pending, the key does nothing: the drawn text can be out of date.
fn try_accept_prompt_suggestion(
    ctx: &egui::Context,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
    frame_ctx: FrameKeyCtx,
    key: Key,
    modifiers: Modifiers,
    output: &mut ComposerOutput,
) -> bool {
    if state.ime_composing || !state.draft.text.is_empty() || !modifiers.is_none() {
        return false;
    }
    let key_class = match key {
        Key::Tab => ComposerKeyClass::Tab,
        Key::Space => ComposerKeyClass::SpaceEmpty,
        _ => return false,
    };
    let Some(suggestion) = active_prompt_suggestion(props, frame_ctx.panel_state) else {
        return false;
    };
    let rule = plan_composer_key_rule(key_class, frame_ctx.panel_state);
    if rule.terminal_write != ComposerKeyWrite::NoWrite || !rule.may_change_draft {
        return false;
    }
    consume_one_key_event(ctx, key);
    if key == Key::Space {
        consume_one_text_event(ctx, ' ');
    } else {
        consume_one_text_event(ctx, '\t');
    }
    if suggestion.is_current && state.draft.set_text(suggestion.text.to_owned()).is_ok() {
        set_cursor_to_end(ctx, frame_ctx.text_edit_id, &state.draft.text);
        output.user_edited_text = true;
        clear_error_if_valid(state);
    }
    true
}

fn handle_submit_key(
    ctx: &egui::Context,
    state: &mut ComposerWidgetState,
    frame_ctx: FrameKeyCtx,
    kind: Option<AgentKind>,
    model_change_pending: bool,
    key: Key,
    actions: &mut Vec<ComposerAction>,
) {
    let panel_state = frame_ctx.panel_state;
    if model_change_pending {
        consume_key_event(ctx, key);
        state.set_send_refusal(ComposerError::ModelSwitchInFlight.to_string(), panel_state);
        return;
    }
    let rule = plan_composer_submit_rule(panel_state, kind);
    if rule.consume {
        consume_key_event(ctx, key);
    }
    match rule.terminal_write {
        ComposerKeyWrite::Write => submit_from_field(ctx, frame_ctx.text_edit_id, state, actions),
        // The state comes from the terminal of the mirror. The break is the reason, not that state.
        ComposerKeyWrite::Refuse if state.home_offline() => {
            submit_from_field(ctx, frame_ctx.text_edit_id, state, actions);
        }
        ComposerKeyWrite::Refuse => {
            if let Some(message) = super::input::blocked_send_message(panel_state, kind) {
                state.set_send_refusal(message, panel_state);
            }
        }
        ComposerKeyWrite::NoWrite => {}
    }
}

fn handle_plain_ctrl_c_copy(
    ctx: &egui::Context,
    state: &ComposerWidgetState,
    props: &ComposerProps<'_>,
    frame_ctx: FrameKeyCtx,
    modifiers: Modifiers,
    actions: &mut Vec<ComposerAction>,
) {
    // A selection owns the copy shortcut. The event stays in the frame so
    // that its owner copies the text, and the agent gets no interrupt.
    if frame_ctx.selection_active || props.transcript_selected || has_label_selection(ctx) {
        return;
    }
    let key_input = KeyInput {
        key: ComposerKey::Char('c'),
        shift: false,
        ctrl: true,
        alt: false,
        command: modifiers.command,
        ime_composing: state.ime_composing,
        cursor_on_first_line: frame_ctx.caret.on_first,
        cursor_on_last_line: frame_ctx.caret.on_last,
    };
    if let Some(ComposerAction::ForwardKey(forwarded)) =
        resolve_key_action(key_input, &state.draft, frame_ctx.key_state)
    {
        let rule = plan_composer_key_rule(ComposerKeyClass::from_forwarded(forwarded), frame_ctx.panel_state);
        if rule.consume {
            consume_copy_event(ctx);
        }
        let gate = ModelSwitchComposerGate::derive(frame_ctx.panel_state, props.model_change_pending);
        if rule.terminal_write == ComposerKeyWrite::Write
            && gate.allows_action_write(&ComposerAction::ForwardKey(forwarded), frame_ctx.panel_state)
        {
            actions.push(ComposerAction::ForwardKey(forwarded));
        }
    }
}

fn history_step(
    state: &mut ComposerWidgetState,
    caret: Option<usize>,
    direction: &ComposerAction,
) -> Option<HistoryStep> {
    let shown = &state.draft.text;
    if *direction == ComposerAction::HistoryNext {
        return state.history.step_next(shown);
    }
    let entry = state.history.step_prev(shown, caret)?;
    Some(HistoryStep {
        text: entry.to_owned(),
        caret: None,
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "dispatch helper takes resolved key context and action outputs"
)]
fn apply_resolved_key_action(
    ctx: &egui::Context,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
    frame_ctx: FrameKeyCtx,
    key: Key,
    composer_key: ComposerKey,
    action: ComposerAction,
    output: &mut ComposerOutput,
) {
    let actions = &mut output.actions;
    let panel_state = frame_ctx.panel_state;
    match action {
        ComposerAction::Submit { .. } => {
            if props.enter_submit_blocked {
                consume_key_event(ctx, key);
            } else {
                handle_submit_key(
                    ctx,
                    state,
                    frame_ctx,
                    props.working_send_kind(),
                    props.model_change_pending,
                    key,
                    actions,
                );
            }
        }
        ComposerAction::InsertNewline => insert_newline_key(ctx, state, frame_ctx, key, output),
        ComposerAction::HistoryPrev | ComposerAction::HistoryNext
            if state.submit_pending || !state.unsent.is_empty() =>
        {
            consume_key_event(ctx, key);
            let direction = if key == Key::ArrowUp {
                super::unsent::Direction::Previous
            } else {
                super::unsent::Direction::Next
            };
            if actions.is_empty() && !props.model_change_pending && !output.user_edited_text {
                output.user_edited_text = state.rotate_unsent_drafts(ctx, frame_ctx.text_edit_id, direction);
            }
        }
        ComposerAction::HistoryPrev | ComposerAction::HistoryNext => {
            // Without a step the key stays in the frame, and the editor moves the caret.
            if let Some(step) = history_step(state, frame_ctx.caret.char_idx, &action) {
                consume_key_event(ctx, key);
                if state.draft.set_text(step.text).is_ok() {
                    output.user_edited_text = true;
                    match step.caret {
                        Some(char_idx) => set_cursor(ctx, frame_ctx.text_edit_id, char_idx),
                        None => set_cursor_to_end(ctx, frame_ctx.text_edit_id, &state.draft.text),
                    }
                    clear_error_if_valid(state);
                    actions.push(action);
                }
            }
        }
        ComposerAction::ForwardKey(forwarded) => {
            let rule = plan_composer_key_rule(ComposerKeyClass::from_forwarded(forwarded), panel_state);
            if rule.consume {
                consume_key_event(ctx, key);
                if forwarded == ForwardedKey::Space {
                    consume_text_event(ctx, ' ');
                }
            }
            let gate = ModelSwitchComposerGate::derive(panel_state, props.model_change_pending);
            if rule.terminal_write == ComposerKeyWrite::Write
                && gate.allows_action_write(&ComposerAction::ForwardKey(forwarded), panel_state)
            {
                if matches!(forwarded, ForwardedKey::Esc | ForwardedKey::CtrlC) {
                    state.clear_submit_error();
                }
                actions.push(ComposerAction::ForwardKey(forwarded));
            }
        }
        ComposerAction::AnswerQuestion { option } => {
            if let ComposerKey::Char(ch) = composer_key {
                answer_question_key(ctx, state, props, key, ch, option, actions);
            }
        }
        ComposerAction::Interrupt => {
            let rule = plan_composer_key_rule(ComposerKeyClass::Esc, panel_state);
            if rule.consume {
                consume_key_event(ctx, key);
            }
            if rule.terminal_write == ComposerKeyWrite::Write {
                state.clear_submit_error();
                actions.push(ComposerAction::Interrupt);
            }
        }
        other => actions.push(other),
    }
}

/// Shift + Enter in the field.
fn insert_newline_key(
    ctx: &egui::Context,
    state: &mut ComposerWidgetState,
    frame_ctx: FrameKeyCtx,
    key: Key,
    output: &mut ComposerOutput,
) {
    let rule = plan_composer_key_rule(ComposerKeyClass::ShiftEnterEmpty, frame_ctx.panel_state);
    if !frame_ctx.draft_empty_for_shortcuts || rule.consume {
        consume_key_event(ctx, key);
    }
    if !frame_ctx.draft_empty_for_shortcuts || rule.may_change_draft {
        match insert_newline_at_cursor(ctx, frame_ctx.text_edit_id, state, frame_ctx.caret.char_idx) {
            Ok(()) => {
                output.user_edited_text = true;
                clear_error_if_valid(state);
                output.actions.push(ComposerAction::InsertNewline);
            }
            Err(err) => state.set_submit_error(err.to_string()),
        }
    }
}

/// The option key `ch` of an open question card.
fn answer_question_key(
    ctx: &egui::Context,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
    key: Key,
    ch: char,
    option: usize,
    actions: &mut Vec<ComposerAction>,
) {
    if props.model_change_pending
        || props.permission_prompt.is_some()
        || props.question.is_none_or(|question| option >= question.options.len())
    {
        return;
    }
    let rule = plan_composer_key_rule(ComposerKeyClass::OptionKey, panel_agent_state(props));
    if rule.consume {
        consume_key_event(ctx, key);
        consume_text_event(ctx, ch);
    }
    if rule.terminal_write == ComposerKeyWrite::Write && state.option_key_answers(props, option, ch) {
        if state.draft.text.trim().is_empty() {
            state.draft.text.clear();
        }
        actions.push(ComposerAction::AnswerQuestion { option });
    }
}
