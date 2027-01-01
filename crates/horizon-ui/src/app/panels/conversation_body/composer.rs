//! Composer layout reservation and rendering for the conversation view body.

use std::time::Instant;

use egui::{Align, Id, Layout, Rect, Ui, UiBuilder, pos2};
use horizon_conversation::{ModelInfo, PermissionPrompt, Question};
use horizon_core::agent_work::AgentModelInUse;
use horizon_core::sync::SyncAgentModelCatalog;
use horizon_core::{
    AgentProcessLife, ModelChangeState, Panel, PanelAgentState, chip_state, current_label, effective_selection,
};

use crate::conversation_composer::{
    self, AttachmentTileCacheState, ClearFacts, ComposerFrameLayout, ComposerOutput, ComposerProps,
    ComposerWidgetState, FieldText, PromptSuggestion,
};
use crate::conversation_view::{selection::has_selected_text, style::ViewColumns};

/// Smallest composer reservation.
const MIN_COMPOSER_RESERVATION: f32 = 72.0;
/// Outer horizontal padding around the centered composer column.
const COMPOSER_SIDE_MARGIN: f32 = 12.0;
/// Outer bottom padding beneath the composer frame.
pub(super) const COMPOSER_BOTTOM_MARGIN: f32 = 12.0;
/// Outer top gap between the conversation/status area and the composer frame.
pub(super) const COMPOSER_TOP_GAP: f32 = 4.0;

/// Left and right edge of the composer. In a wide view both come from the
/// `columns` value that the conversation view paints its reading column with.
pub(super) fn composer_inner_horizontal_bounds(body_rect: Rect, columns: &ViewColumns) -> (f32, f32) {
    let layout = &columns.layout;
    if let Some(wide) = columns.wide {
        let x_min = body_rect.min.x + wide.column_left;
        let x_max = (x_min + wide.column_width).min(body_rect.max.x).max(x_min + 40.0);
        return (x_min, x_max);
    }
    let composer_col_width = layout.column_width.max(120.0);
    let side_pad = ((body_rect.width() - composer_col_width) * 0.5).max(COMPOSER_SIDE_MARGIN);
    let x_min = body_rect.min.x + side_pad;
    let x_max = (body_rect.max.x - side_pad).max(x_min + 40.0);
    (x_min, x_max)
}

/// Height that the composer area gets from the body. The message list gives
/// up its height first, so the composer area can use the full body. The space
/// order of the composer (`space_order.rs`) keeps its parts inside that height.
pub(super) fn clamp_reserved_composer_height(raw_outer_height: f32, body_height: f32) -> f32 {
    raw_outer_height.max(MIN_COMPOSER_RESERVATION).min(body_height)
}

pub(super) struct ComposerShowInput<'a> {
    pub(super) id_salt: &'a str,
    pub(super) composer_kbd_id: Id,
    pub(super) agent_state: PanelAgentState,
    pub(super) working_queue_supported: bool,
    /// The agent works behind the card of waiting questions.
    pub(super) stop_behind_card: bool,
    pub(super) composer_active: bool,
    pub(super) composer_enabled: bool,
    pub(super) sending_hint: Option<&'a str>,
    pub(super) remote_prompt_suggestion: Option<&'a str>,
    pub(super) remote_fallback: Option<horizon_core::ConversationFallback>,
    pub(super) model_catalog: Option<&'a SyncAgentModelCatalog>,
    pub(super) model_in_use: Option<&'a AgentModelInUse>,
    pub(super) model_change: Option<&'a ModelChangeState>,
    pub(super) model_read_only: bool,
    pub(super) question: Option<&'a Question>,
    pub(super) permission_prompt: Option<&'a PermissionPrompt>,
    pub(super) file_drop_hovered: bool,
    pub(super) now: Instant,
    pub(super) clip_rect: Rect,
    pub(super) composer_outer_rect: Rect,
    pub(super) composer_inner_x_min: f32,
    pub(super) composer_inner_x_max: f32,
    pub(super) reserved_h: f32,
    pub(super) field_text: FieldText,
    pub(super) planned_layout: ComposerFrameLayout,
    pub(super) clicked_composer: bool,
    pub(super) preserve_composer_focus: bool,
    pub(super) attachment_thumbs: &'a [AttachmentTileCacheState],
}

const fn process_life_for_state(state: PanelAgentState) -> AgentProcessLife {
    match state {
        PanelAgentState::Starting => AgentProcessLife::NotStarted,
        PanelAgentState::Exited => AgentProcessLife::Ended,
        PanelAgentState::WaitingForInput
        | PanelAgentState::Working
        | PanelAgentState::QuestionOpen(_)
        | PanelAgentState::PermissionOpen(_)
        | PanelAgentState::OverlayOpen
        | PanelAgentState::AlternateScreen => AgentProcessLife::Alive,
    }
}

fn resolve_combined_model_label(
    panel: &Panel,
    model_in_use: Option<&AgentModelInUse>,
    model_catalog: Option<&SyncAgentModelCatalog>,
) -> Option<String> {
    let screen_model_label = panel.conversation().model_info().map(ModelInfo::display_label);
    current_label(screen_model_label.as_deref(), model_in_use, model_catalog).or_else(|| {
        panel
            .conversation()
            .last_known_model_info()
            .map(ModelInfo::display_label)
    })
}

fn observed_prompt_suggestion<'a>(
    panel: &'a Panel,
    input: &ComposerShowInput<'a>,
    model_change_pending: bool,
) -> Option<PromptSuggestion<'a>> {
    if input.agent_state != PanelAgentState::WaitingForInput || model_change_pending || input.sending_hint.is_some() {
        return None;
    }
    if let Some(text) = input.remote_prompt_suggestion {
        return Some(PromptSuggestion { text, is_current: true });
    }
    let terminal = panel.terminal()?;
    let conversation = panel.conversation();
    Some(PromptSuggestion {
        text: conversation.last_prompt_suggestion(terminal)?,
        is_current: conversation.observed_prompt_suggestion(terminal).is_some(),
    })
}

fn composer_inner_rect_and_clip(input: &ComposerShowInput<'_>, plain_editor: bool) -> (Rect, Rect) {
    let mut inner = Rect::from_min_max(
        pos2(
            input.composer_inner_x_min,
            input.composer_outer_rect.min.y + COMPOSER_TOP_GAP,
        ),
        pos2(
            input.composer_inner_x_max,
            (input.composer_outer_rect.max.y - COMPOSER_BOTTOM_MARGIN)
                .max(input.composer_outer_rect.min.y + COMPOSER_TOP_GAP),
        ),
    );
    // Keep a partially covered action row from leaving a clickable edge of Send or Stop.
    let mut clip = input.clip_rect;
    if clip.top() > inner.top() && inner.bottom() - clip.top() < input.planned_layout.frame_chrome_height {
        clip.min.y = clip.max.y;
    }
    // The usual gaps still go into the reservation. A short editor can use
    // them on the frame where a new notice arrives, never the transcript.
    if plain_editor {
        inner.max.y = input.composer_outer_rect.bottom();
        if input.planned_layout.predicted_composer_height > inner.height() {
            inner.min.y = input.composer_outer_rect.top();
        }
    }
    (inner, clip)
}

pub(super) fn show_conversation_composer(
    ui: &mut Ui,
    panel: &mut Panel,
    composer: &mut ComposerWidgetState,
    input: &ComposerShowInput<'_>,
) -> ComposerOutput {
    let combined_model_label = resolve_combined_model_label(panel, input.model_in_use, input.model_catalog);
    let model_chip = chip_state(
        combined_model_label.as_deref(),
        input.model_change,
        input.model_catalog,
        input.now,
    );
    let model_selection = input
        .model_catalog
        .map(|cat| effective_selection(combined_model_label.as_deref(), input.model_change, cat, input.now));
    let model_change_pending = input.model_change.is_some_and(ModelChangeState::is_pending);
    let composer_props = ComposerProps {
        id_salt: input.id_salt,
        agent_kind: panel.kind.conversation_agent_kind(),
        working_queue_supported: input.working_queue_supported,
        agent_state: input.agent_state.composer_agent_state(),
        stop_behind_card: input.stop_behind_card,
        transcript_selected: has_selected_text(ui.ctx()),
        slash_popup_allowed: input.agent_state.allows_slash_popup() && !model_change_pending,
        process_life: process_life_for_state(input.agent_state),
        remote_fallback: input.remote_fallback,
        alternate_screen: input.agent_state == PanelAgentState::AlternateScreen,
        active: input.composer_active,
        placeholder: input.sending_hint,
        prompt_suggestion: observed_prompt_suggestion(panel, input, model_change_pending),
        model_label: combined_model_label.as_deref(),
        model_chip: model_chip.as_ref(),
        terminal_mode: if composer.model_picker_open() {
            panel
                .terminal()
                .and_then(|term| panel.conversation().observed_mode_label(term))
        } else {
            None
        },
        model_catalog: input.model_catalog,
        model_selection: model_selection.as_ref(),
        model_change_pending,
        model_read_only: input.model_read_only,
        clear_facts: ClearFacts {
            runs_no_hooks: panel.is_claude_without_hooks(),
            terminal_has_text: panel.conversation().input_field().is_non_empty(),
        },
        question: input.question,
        asks_in_terminal: input.agent_state == PanelAgentState::OverlayOpen,
        permission_prompt: input.permission_prompt,
        pasted_image: None,
        file_drop_hovered: input.file_drop_hovered,
        send_click_blocked: panel.stop_guard().is_send_button_disabled(input.now),
        enter_submit_blocked: panel.stop_guard().is_enter_submit_blocked(input.now),
        panel_height: Some(input.planned_layout.panel_height),
        frame_layout: Some(input.planned_layout),
        field_text: input.field_text,
        attachment_thumbs: input.attachment_thumbs,
    };

    let (composer_inner_rect, clip_rect) = composer_inner_rect_and_clip(input, composer_props.plain_editor(composer));
    let editing_local_draft = composer_props.editing_local_draft();
    let composer_output = ui
        .scope_builder(
            UiBuilder::new()
                .max_rect(composer_inner_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.shrink_clip_rect(clip_rect);
                conversation_composer::show(ui, composer, &composer_props)
            },
        )
        .inner;

    if composer_output.user_edited_text {
        panel.stop_guard_mut().note_user_text_edit();
    }

    if (input.clicked_composer || input.preserve_composer_focus)
        && (input.composer_enabled || editing_local_draft)
        && !composer_output.has_focus
        && !composer_output.model_picker_active
    {
        ui.memory_mut(|mem| mem.request_focus(input.composer_kbd_id));
    }

    if let Some(actual_rect) = composer_output.drop_rect {
        let actual_reserved = clamp_reserved_composer_height(
            actual_rect.height() + COMPOSER_TOP_GAP + COMPOSER_BOTTOM_MARGIN,
            input.planned_layout.panel_height,
        );
        if composer.should_request_reservation_settle_repaint(input.reserved_h, actual_reserved) {
            ui.ctx().request_repaint();
        }
    }

    composer_output
}

#[cfg(test)]
mod tests {
    use super::clamp_reserved_composer_height;

    const BODY_HEIGHT: f32 = 564.0;

    #[test]
    fn composer_area_uses_message_list_space_before_it_is_cut() {
        let card_and_field = 430.0;

        let reserved = clamp_reserved_composer_height(card_and_field, BODY_HEIGHT);
        assert!(
            (reserved - card_and_field).abs() < f32::EPSILON,
            "the composer area gets its full height, got {reserved}"
        );

        let taller_than_body = clamp_reserved_composer_height(BODY_HEIGHT + 200.0, BODY_HEIGHT);
        assert!(
            (taller_than_body - BODY_HEIGHT).abs() < f32::EPSILON,
            "the composer area stays inside the body, got {taller_than_body}"
        );

        // A tray, a draft and the action row in a 220 point body.
        let short_panel = clamp_reserved_composer_height(190.0, 220.0);
        assert!(
            (short_panel - 190.0).abs() < f32::EPSILON,
            "a short panel gives the composer area its full height, got {short_panel}"
        );

        let short_body = clamp_reserved_composer_height(300.0, 60.0);
        assert!(
            (short_body - 60.0).abs() < f32::EPSILON,
            "a body below the smallest reservation is not exceeded, got {short_body}"
        );
    }
}
