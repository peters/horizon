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
    self, AttachmentTileCacheState, ComposerFrameLayout, ComposerOutput, ComposerProps, ComposerWidgetState, FieldText,
};
use crate::conversation_view::style::ViewColumns;

/// Share of the body that the composer area can use when no choice card is open.
const MAX_COMPOSER_BODY_SHARE: f32 = 0.72;
/// Smallest composer reservation.
const MIN_COMPOSER_RESERVATION: f32 = 72.0;
/// Minimum upper bound for the composer reservation clamp on short panels.
const MIN_COMPOSER_RESERVATION_CEILING: f32 = 96.0;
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

/// Height that the composer area gets from the body. An open choice card can
/// use the full body, because the choices and the action row come before the
/// message list; without a card the message list keeps its share.
pub(super) fn clamp_reserved_composer_height(
    raw_outer_height: f32,
    body_height: f32,
    line_height: f32,
    choice_card_open: bool,
) -> f32 {
    let max_composer_h = if choice_card_open {
        body_height
    } else {
        let short_panel_composer_h = conversation_composer::short_panel_composer_height(body_height, line_height);
        (body_height * MAX_COMPOSER_BODY_SHARE)
            .max(short_panel_composer_h)
            .max(MIN_COMPOSER_RESERVATION_CEILING)
    };
    raw_outer_height
        .max(MIN_COMPOSER_RESERVATION)
        .min(max_composer_h)
        .min(body_height)
}

pub(super) struct ComposerShowInput<'a> {
    pub(super) id_salt: &'a str,
    pub(super) composer_kbd_id: Id,
    pub(super) agent_state: PanelAgentState,
    pub(super) composer_active: bool,
    pub(super) composer_enabled: bool,
    pub(super) model_catalog: Option<&'a SyncAgentModelCatalog>,
    pub(super) model_in_use: Option<&'a AgentModelInUse>,
    pub(super) model_change: Option<&'a ModelChangeState>,
    pub(super) model_read_only: bool,
    pub(super) question: Option<&'a Question>,
    pub(super) permission_prompt: Option<&'a PermissionPrompt>,
    pub(super) file_drop_hovered: bool,
    pub(super) now: Instant,
    pub(super) body_rect: Rect,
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
        agent_state: input.agent_state.composer_agent_state(),
        slash_popup_allowed: input.agent_state.allows_slash_popup() && !model_change_pending,
        process_life: process_life_for_state(input.agent_state),
        alternate_screen: input.agent_state == PanelAgentState::AlternateScreen,
        active: input.composer_active,
        placeholder: None,
        model_label: combined_model_label.as_deref(),
        model_chip: model_chip.as_ref(),
        model_catalog: input.model_catalog,
        model_selection: model_selection.as_ref(),
        model_change_pending,
        model_read_only: input.model_read_only,
        question: input.question,
        permission_prompt: input.permission_prompt,
        pasted_image: None,
        file_drop_hovered: input.file_drop_hovered,
        send_click_blocked: panel.stop_guard().is_send_button_disabled(input.now),
        enter_submit_blocked: panel.stop_guard().is_enter_submit_blocked(input.now),
        panel_height: Some(input.body_rect.height()),
        frame_layout: Some(input.planned_layout),
        field_text: input.field_text,
        attachment_thumbs: input.attachment_thumbs,
    };

    let composer_inner_rect = Rect::from_min_max(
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

    let composer_output = ui
        .scope_builder(
            UiBuilder::new()
                .max_rect(composer_inner_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(input.body_rect));
                conversation_composer::show(ui, composer, &composer_props)
            },
        )
        .inner;

    if composer_output.user_edited_text {
        panel.stop_guard_mut().note_user_text_edit();
    }

    if (input.clicked_composer || input.preserve_composer_focus)
        && input.composer_enabled
        && !composer_output.has_focus
        && !composer_output.model_picker_active
    {
        ui.memory_mut(|mem| mem.request_focus(input.composer_kbd_id));
    }

    if let Some(actual_rect) = composer_output.drop_rect {
        let actual_reserved = clamp_reserved_composer_height(
            actual_rect.height() + COMPOSER_TOP_GAP + COMPOSER_BOTTOM_MARGIN,
            input.body_rect.height(),
            input.field_text.line_height,
            input.question.is_some() || input.permission_prompt.is_some(),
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
    const LINE_HEIGHT: f32 = 20.0;

    #[test]
    fn open_choice_card_uses_message_list_space_before_it_is_cut() {
        let wrapped_card_and_field = 430.0;

        let without_card = clamp_reserved_composer_height(wrapped_card_and_field, BODY_HEIGHT, LINE_HEIGHT, false);
        assert!(
            without_card < wrapped_card_and_field,
            "without a card the message list keeps its share, got {without_card}"
        );

        let with_card = clamp_reserved_composer_height(wrapped_card_and_field, BODY_HEIGHT, LINE_HEIGHT, true);
        assert!(
            (with_card - wrapped_card_and_field).abs() < f32::EPSILON,
            "an open card gets its full height, got {with_card}"
        );

        let taller_than_body = clamp_reserved_composer_height(BODY_HEIGHT + 200.0, BODY_HEIGHT, LINE_HEIGHT, true);
        assert!(
            (taller_than_body - BODY_HEIGHT).abs() < f32::EPSILON,
            "the composer area stays inside the body, got {taller_than_body}"
        );
    }
}
