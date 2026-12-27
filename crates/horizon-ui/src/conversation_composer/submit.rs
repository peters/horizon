//! The step from the draft in the field to a submit action.

use egui::{Context, Id, TextEdit};
use horizon_conversation::{ComposerAction, ComposerError};
use horizon_core::ClearContextRefusal;

use super::ComposerWidgetState;
use super::recovery::RecoveryEvent;

/// Send the draft from the field. The undo steps of the field belong to the
/// text that left it, so Undo must not bring a sent message back.
pub(super) fn submit_from_field(
    ctx: &Context,
    text_edit_id: Id,
    state: &mut ComposerWidgetState,
    actions: &mut Vec<ComposerAction>,
) {
    let before = actions.len();
    commit_submit(state, actions);
    if actions.len() > before {
        forget_undo(ctx, text_edit_id);
    }
}

pub(super) fn forget_undo(ctx: &Context, text_edit_id: Id) {
    if let Some(mut editor) = TextEdit::load_state(ctx, text_edit_id) {
        editor.clear_undoer();
        editor.store(ctx, text_edit_id);
    }
}

pub(crate) fn commit_submit(state: &mut ComposerWidgetState, actions: &mut Vec<ComposerAction>) {
    // Refuse before moving attachments or putting a draft in prompt history.
    if let Some(hold) = state.submit_hold {
        if let Some(panel_state) = state.last_panel_state {
            state.set_send_refusal(hold.message(), panel_state);
        }
        return;
    }
    if state.submit_pending || actions.iter().any(|a| matches!(a, ComposerAction::Submit { .. })) {
        if let Some(panel_state) = state.last_panel_state {
            state.set_send_refusal(ComposerError::SubmitInProgress.to_string(), panel_state);
        }
        return;
    }
    if state.clear_running() {
        // The message must not follow the clear command into the same input line.
        if let Some(panel_state) = state.last_panel_state {
            state.set_send_refusal(ClearContextRefusal::AlreadyRunning.message(), panel_state);
        }
        return;
    }
    let snapshot = state.draft.clone();
    match state.draft.try_take_submit_action() {
        Ok(action) => {
            if let ComposerAction::Submit { ref text, .. } = action {
                state.apply_recovery_event(RecoveryEvent::Send {
                    submitted_text: text.clone(),
                });
            }
            state.clear_submit_error();
            state.last_submitted_draft = Some(snapshot);
            actions.push(action);
        }
        Err(err) => {
            if !state.draft.is_empty() || err != ComposerError::EmptySubmission {
                state.set_submit_error(err.to_string());
            }
        }
    }
}

pub(super) fn clear_error_if_valid(state: &mut ComposerWidgetState) {
    if state.draft.is_empty() || state.draft.validate_submit().is_ok() {
        state.clear_submit_error();
    }
}
