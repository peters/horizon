//! Frame assembly, action-row click handling, and floating popup orchestration
//! for the conversation composer widget.

use egui::{Id, Rect, Ui, vec2};
use horizon_conversation::{
    AgentKind, AgentState, ComposerAction, ComposerError, ComposerLimits, ImageAttachmentData, QuestionCardForm,
};
use horizon_core::{
    ClearContextRefusal, ModelChipClickState, ModelSelection, PanelAgentState, agent_kind_supports_model_picker,
    model_chip_click_state,
};

use super::card_space::{CardFrame, CardSpace, alone_card_note, card_key, keep_hidden_field_focus};
use super::card_text::{most_title_rows, set_card_scale};
use super::choice_confirm::{keep_readable_answers, note_or_hint};
use super::clear_button::ClearButton;
use super::clear_context::{agent_can_clear, clear_effect, clear_refusal, process_clear_card_keys, show_clear_card};
use super::focus_height::{AttachmentTrayLayout, ComposerFrameLayout, show_multiline_field};
use super::input::{
    collect_clipboard_image_pastes, lock_composer_focus, panel_agent_state, pointer_in_rect, return_focus_to_composer,
    set_cursor_to_end, update_ime_state,
};
use super::key_dispatch::handle_keyboard_events;
use super::model_picker::{ModelPickerOutcome, handle_model_picker_keys, parse_fallback_chip, show_model_picker_popup};
use super::paint::{
    ActionRowProps, ActionRowResult, SECTION_GAP, StoppedDraftBannerAction, composer_container_frame, show_action_row,
    show_stopped_draft_banner,
};
use super::prompt_card::show_permission_card;
use super::question_card::{show_question_card, show_queued_card};
use super::short_panel::{fit_action_row, show_field_notice, show_planned_tray};
use super::slash_popup::{handle_slash_popup_keys, show_floating_slash_popup};
use super::space_order::TrayMode;
use super::submit::submit_from_field;
use super::{ComposerLayoutInput, ComposerOutput, ComposerProps, ComposerWidgetState, clear_error_if_valid};

pub(super) fn resolve_show_frame_layout(
    ui: &Ui,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
    enabled: bool,
) -> ComposerFrameLayout {
    let panel_height = props.panel_height.unwrap_or_else(|| ui.available_height());
    props.frame_layout.unwrap_or_else(|| {
        state.plan_frame_layout(
            ui,
            ComposerLayoutInput {
                id_salt: props.id_salt,
                active: props.active,
                enabled,
                panel_height,
                composer_width: ui.available_width(),
                file_drop_hovered: props.file_drop_hovered,
                field_text: props.field_text,
                outer_margin: 0.0,
                card_open: props.card_open(),
            },
        )
    })
}

pub(super) fn process_open_model_picker_keys(
    ctx: &egui::Context,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
    text_edit_id: Id,
    enabled: bool,
    effective_selection: &ModelSelection,
    actions: &mut Vec<ComposerAction>,
) -> bool {
    let panel_state = panel_agent_state(props);
    let card_open =
        props.permission_prompt.is_some() || (props.agent_state == AgentState::Asking && props.question.is_some());
    let has_catalog = props.model_catalog.is_some_and(|c| !c.models.is_empty());
    let click_state = model_chip_click_state(
        props.agent_kind,
        panel_state,
        card_open,
        has_catalog,
        props.model_read_only,
    );
    if !enabled || !click_state.can_open() {
        state.close_model_picker();
    }
    let picker_was_open = state.model_picker.is_open();
    sync_running_model(state, props, effective_selection);
    if picker_was_open
        && let Some(outcome) = handle_model_picker_keys(
            ctx,
            &mut state.model_picker,
            props.model_catalog,
            effective_selection,
            props.model_change_pending,
        )
    {
        apply_model_picker_outcome(ctx, state, text_edit_id, enabled && props.active, outcome, actions);
    }
    picker_was_open | process_clear_card_keys(ctx, state, props, text_edit_id, enabled)
}

/// Gives the open picker the name of a running model that the model list does
/// not hold, read from the same sources as the chip so the two agree.
fn sync_running_model(state: &mut ComposerWidgetState, props: &ComposerProps<'_>, selection: &ModelSelection) {
    if !state.model_picker.is_open() {
        return;
    }
    if selection.model_id.is_some() {
        state.model_picker.set_running_model(None);
        return;
    }
    let fallback_chip = props
        .model_label
        .filter(|label| !label.is_empty())
        .map(parse_fallback_chip);
    let name = props
        .model_chip
        .or(fallback_chip.as_ref())
        .map(|chip| chip.model.as_str())
        .filter(|name| !name.is_empty());
    state.model_picker.set_running_model(name);
}

pub(super) fn finalize_composer_frame(
    ui: &Ui,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
    text_edit_id: Id,
    enabled: bool,
    output: &mut ComposerOutput,
) {
    output.has_focus = ui.memory(|mem| mem.has_focus(text_edit_id));
    // A picture that the person pastes while the composer is not shown would
    // be staged out of view.
    if enabled && props.active && output.has_focus && !output.model_picker_active && !state.card_owned_body {
        collect_clipboard_image_pastes(ui, state, props, &mut output.actions);
    }
    if (enabled || props.editing_local_draft()) && output.has_focus && !state.popup_has_keys() {
        let focus_lock_ready = ui.memory(|mem| mem.had_focus_last_frame(text_edit_id));
        lock_composer_focus(ui, text_edit_id);
        if !focus_lock_ready {
            ui.ctx().request_repaint();
        }
    }
    output.submit_error = state.submit_error().map(str::to_owned);
}

#[expect(
    clippy::too_many_arguments,
    reason = "floating popup helper renders anchored model picker and slash command popups"
)]
pub(super) fn show_floating_popups(
    ui: &mut Ui,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
    text_edit_id: Id,
    composer_rect: Rect,
    composer_frame_rect: Rect,
    effective_selection: &ModelSelection,
    block_notice: Option<&str>,
    question_open: bool,
    enabled: bool,
    actions: &mut Vec<ComposerAction>,
) -> bool {
    sync_running_model(state, props, effective_selection);
    // No popup of the composer shows while the composer is not shown.
    if state.card_owned_body {
        return false;
    }
    if state.model_picker.is_open()
        && let Some(chip_rect) = state.last_model_chip_rect
        && let Some(outcome) = show_model_picker_popup(
            ui,
            props,
            chip_rect,
            composer_frame_rect,
            &mut state.model_picker,
            effective_selection,
            block_notice,
        )
    {
        apply_model_picker_outcome(ui.ctx(), state, text_edit_id, enabled && props.active, outcome, actions);
    }
    show_clear_card(ui, state, props, text_edit_id, composer_frame_rect, actions);
    show_slash_popup_if_open(
        ui,
        state,
        text_edit_id,
        composer_rect,
        !question_open && props.permission_prompt.is_none() && !props.model_change_pending,
        enabled,
    )
}

fn show_slash_popup_if_open(
    ui: &mut Ui,
    state: &mut ComposerWidgetState,
    text_edit_id: Id,
    composer_rect: Rect,
    popup_permitted: bool,
    enabled: bool,
) -> bool {
    if !popup_permitted || state.slash.commands().is_empty() {
        return false;
    }
    let Some(cmd) = show_floating_slash_popup(ui, text_edit_id, composer_rect, &mut state.slash, enabled) else {
        return false;
    };
    state
        .slash
        .accept_command(ui.ctx(), text_edit_id, &mut state.draft, cmd);
    clear_error_if_valid(state);
    ui.memory_mut(|mem| mem.request_focus(text_edit_id));
    true
}

/// The state of the composer that an open card reads.
#[derive(Clone, Copy)]
pub(super) struct CardInput<'a> {
    pub(super) enabled: bool,
    pub(super) option_keys_disabled: bool,
    pub(super) notice: Option<(&'a str, horizon_core::CardNoticeTone)>,
}

pub(super) fn show_active_card(
    ui: &mut Ui,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
    input: CardInput<'_>,
    layout: &ComposerFrameLayout,
    actions: &mut Vec<ComposerAction>,
) -> bool {
    let actions_before = actions.len();
    let CardInput {
        enabled,
        option_keys_disabled,
        notice: card_notice,
    } = input;
    let enabled = enabled && !state.home_offline();
    let space = layout.card;
    let outer_style = ui.style().clone();
    set_card_scale(ui, layout.field_text, layout.panel_height, layout.wrap_width);
    let question = props.question.filter(|_| props.agent_state == AgentState::Asking);
    let queued = props.agent_kind == Some(AgentKind::Codex)
        && question.is_some_and(|q| QuestionCardForm::from_question(q) == QuestionCardForm::Queued);
    let key = card_key(props.permission_prompt, question, state.question_block);
    let hint = state.marked_choice_hint(key, ui, layout.card_owns_body);
    let with_composer = note_or_hint(hint.as_deref(), card_notice);
    let alone = alone_card_note(with_composer, question.is_some(), option_keys_disabled);
    let alone = note_or_hint(hint.as_deref(), alone);
    let card_notice = if layout.card_owns_body { alone } else { with_composer };
    // A measure of other card content does not apply to this card.
    let before = state.card_measure.take();
    let had_card = before.is_some();
    state.settle_card_answer(before.as_ref().map(|measure| measure.key));
    let card_top = ui.cursor().min;
    let previous = before.filter(|measure| measure.key == key);
    if !queued || previous.is_none() {
        state.last_queued_write = None;
    }
    let card = CardFrame {
        reply_in_bar: layout.reply_in_bar,
        title_rows: most_title_rows(layout.panel_height),
        compact: (layout.card_owns_body || layout.reply_in_bar)
            && previous.as_ref().is_some_and(|last| last.needs_compact_layout(space)),
        id_salt: props.id_salt,
        key,
        space: if previous.is_some() {
            space
        } else {
            CardSpace::default()
        },
        previous: previous.as_ref(),
        mark: state.choice_mark(key),
    };
    if let Some(prompt) = props.permission_prompt {
        let before = actions.len();
        let mut measure = show_permission_card(ui, card, prompt, enabled, option_keys_disabled, card_notice, actions);
        measure.key = key;
        measure.settle_fixed_heights(ui, with_composer, alone);
        state.card_measure = Some(measure);
        if actions.len() > before {
            state.clear_submit_error();
        }
    } else if let Some(question) = question {
        let mut measure = if queued {
            let can_open = enabled
                && !props.model_change_pending
                && !props.model_read_only
                && !state.opening_questions()
                && actions.is_empty();
            show_queued_card(
                ui,
                card,
                question,
                can_open,
                state.question_open_hint(),
                card_notice,
                actions,
            )
        } else {
            let enabled = enabled && !state.card_answer_waits(key);
            show_question_card(ui, card, props.agent_kind, question, enabled, card_notice, actions)
        };
        measure.key = key;
        measure.settle_fixed_heights(ui, with_composer, alone);
        state.card_measure = Some(measure);
    }
    if let Some(measure) = &state.card_measure {
        let card = Rect::from_min_size(card_top, vec2(ui.available_width(), measure.height));
        let first_choice = measure.choice_rects.first().map(|choice| choice.outer);
        state.paint_card_answer(ui, card, key, first_choice, layout.card_owns_body);
    }
    // The keys of this frame came before the card and can be refused here, so
    // the card's own actions are kept apart from them.
    let mut card_actions = actions.split_off(actions_before.min(actions.len()));
    if let Some(measure) = &state.card_measure {
        keep_readable_answers(actions, previous.as_ref(), measure);
        keep_readable_answers(&mut card_actions, previous.as_ref(), measure);
    }
    ui.set_style(outer_style);
    state.settle_marked_choice(ui, key);
    // The plan of the next frame reads this measure. Without a new frame, a
    // card that opened, changed or closed would keep the form of the old plan
    // until the next input.
    let settled = match (&previous, &state.card_measure) {
        (Some(previous), Some(measure)) => previous == measure,
        (None, None) => !had_card,
        _ => false,
    };
    if !settled {
        ui.ctx().request_repaint();
    }
    let acted = card_actions
        .iter()
        .any(|action| !matches!(action, ComposerAction::SwitchToTerminal));
    actions.append(&mut card_actions);
    acted
}

/// The composer while an open card has the panel body alone: no field, no
/// tray and no action row. The draft and the staged attachments stay in
/// `state`. Returns an empty rectangle at the place of the composer.
pub(super) fn hide_composer_frame(ui: &Ui, state: &mut ComposerWidgetState, text_edit_id: Id) -> Rect {
    keep_hidden_field_focus(ui, text_edit_id);
    state.hide_clear_button();
    state.last_action_row_rect = None;
    state.last_model_chip_rect = None;
    state.last_stop_button_rect = None;
    state.last_send_button_rect = None;
    state.tray_anchor_rect = None;
    #[cfg(test)]
    {
        state.last_stop_button_screen_rect = None;
        state.last_send_button_screen_rect = None;
    }
    Rect::from_min_size(ui.cursor().min, egui::Vec2::ZERO)
}

#[derive(Clone, Copy)]
pub(super) struct ComposerFrameFlags {
    pub(super) show_refusal: bool,
    pub(super) enabled: bool,
    pub(super) was_focused: bool,
    pub(super) card_acted: bool,
}

#[expect(
    clippy::too_many_arguments,
    reason = "composer frame painter takes widget state, props, frame flags, single-source frame layout, and output"
)]
pub(super) fn show_composer_frame(
    ui: &mut Ui,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
    text_edit_id: Id,
    placeholder: &str,
    flags: ComposerFrameFlags,
    mut frame_layout: ComposerFrameLayout,
    output: &mut ComposerOutput,
) -> Rect {
    let ComposerFrameFlags {
        show_refusal,
        enabled,
        was_focused,
        card_acted,
    } = flags;
    let focused_now =
        ui.memory(|mem| mem.has_focus(text_edit_id)) || (state.popup_has_keys() && frame_layout.height_focused);
    let mut frame = composer_container_frame(focused_now, enabled, props.file_drop_hovered);
    let plain_editor = props.plain_editor(state);
    let had_draft = !state.draft.is_empty();
    let panel_state = panel_agent_state(props);
    let working_draft =
        plain_editor && panel_state == PanelAgentState::Working && !state.draft.is_empty_or_whitespace();
    let refusal = state.submit_error().filter(|_| show_refusal);
    let gap = fit_action_row(ui, &mut frame, &mut frame_layout, refusal, plain_editor, working_draft);

    let frame_resp = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = SECTION_GAP;

        show_attachment_tray(
            ui,
            state,
            props.attachment_thumbs,
            frame_layout.attachment_tray,
            enabled,
            output,
        );

        if state.recovery_stash.is_some() {
            match show_stopped_draft_banner(ui, enabled, state.recovery_stash.is_swapped_draft()) {
                StoppedDraftBannerAction::Swap => state.swap_stashed_stopped_draft(),
                StoppedDraftBannerAction::Dismiss => state.dismiss_stashed_stopped_draft(),
                StoppedDraftBannerAction::None => {}
            }
        }

        ui.spacing_mut().item_spacing.y = gap;
        let draft_only = props.editing_local_draft();
        let field_enabled = enabled || draft_only;
        let field_interactive = field_enabled && !state.popup_has_keys();
        let field_result = show_multiline_field(
            ui,
            state,
            text_edit_id,
            // The end notice stays under the transcript even after the person clears the field.
            if draft_only && props.process_life == horizon_core::AgentProcessLife::Ended {
                ""
            } else {
                placeholder
            },
            field_enabled,
            field_interactive,
            &frame_layout,
        );
        output.field_height = field_result.field_height;
        output.is_scrolling = field_result.is_scrolling;
        output.user_edited_text |= field_result.changed;
        #[cfg(test)]
        {
            output.scroll_offset_y = field_result.scroll_offset_y;
            output.field_rect = Some(field_result.field_rect);
            let to_global = ui.ctx().layer_transform_to_global(ui.layer_id());
            state.last_field_screen_rect =
                Some(to_global.map_or(field_result.field_rect, |transform| transform * field_result.field_rect));
        }

        let working_kind = props.working_send_kind();
        let frame_messages = show_field_notice(ui, state, panel_state, working_kind, plain_editor, working_draft);
        let mut insert_slash = false;
        // A release can share the frame with a paste. The field collects the pixels after the row.
        let receiving_image = was_focused
            && props.active
            && enabled
            && ui.input(|input| input.events.iter().any(|e| matches!(e, egui::Event::PasteImage(_))));
        let mut row_props = build_action_row_props(state, props, panel_state, enabled, frame_messages.action_row_hint);
        let row_delivery = had_draft && !frame_messages.show_inline_refusal;
        apply_draft_edits(&mut row_props, state, output, receiving_image, row_delivery);
        let row_result = show_action_row(ui, &row_props, &mut output.actions, &mut insert_slash);
        record_action_row_geometry(ui, state, &row_result, output);

        handle_action_row_clicks(
            ui,
            state,
            panel_state,
            props.model_change_pending,
            text_edit_id,
            &row_props,
            &row_result,
            ActionRowClickContext {
                agent_kind: working_kind,
                height_focused: frame_layout.height_focused,
                panel_active: props.active,
                insert_slash,
            },
            output,
        );

        let keep_press = props.send_click_blocked || receiving_image || state.has_unsent_drafts();
        let keep_card_focus = card_acted && (was_focused || frame_layout.height_focused) && !state.popup_has_keys();
        if enabled && ((was_focused && row_result.keeps_focus(ui, keep_press)) || keep_card_focus) {
            ui.memory_mut(|mem| mem.request_focus(text_edit_id));
            lock_composer_focus(ui, text_edit_id);
        }
    });
    frame_resp.response.rect
}

fn apply_draft_edits(
    row: &mut ActionRowProps<'_>,
    state: &ComposerWidgetState,
    output: &ComposerOutput,
    receiving_image: bool,
    row_delivery: bool,
) {
    // The empty field already painted its own preview on the first keystroke.
    if !row_delivery {
        row.delivery = None;
    }
    // A held Send belongs to the field before Up or Down changed drafts.
    let draft_changed = output.user_edited_text && state.has_unsent_drafts();
    row.can_submit &= !receiving_image && !draft_changed;
    if receiving_image || !output.actions.is_empty() || output.user_edited_text {
        row.draft_button = state.draft_button(false);
    }
}

impl ActionRowResult {
    fn keeps_focus(&self, ui: &Ui, blocked: bool) -> bool {
        self.stop_clicked
            || self.stop_pressed
            || self.send_clicked
            || self.send_pressed
            || (blocked && pointer_in_rect(ui, self.primary_button_rect))
    }
}

fn show_attachment_tray(
    ui: &mut Ui,
    state: &mut ComposerWidgetState,
    thumbs: &[super::AttachmentTileCacheState],
    tray_layout: AttachmentTrayLayout,
    enabled: bool,
    output: &mut ComposerOutput,
) {
    let tray = show_planned_tray(ui, state, thumbs, tray_layout, enabled, &mut output.actions);
    if let Some(preview_index) = tray.preview_index {
        output.preview_attachment = state.draft.attachments.get(preview_index).cloned();
    }
    #[cfg(test)]
    {
        let to_global = ui.ctx().layer_transform_to_global(ui.layer_id());
        state.last_attachment_tile_screen_rects = tray
            .tile_rects
            .iter()
            .map(|rect| to_global.map_or(*rect, |transform| transform * *rect))
            .collect();
        state.last_attachment_remove_screen_rects = tray
            .remove_rects
            .iter()
            .map(|rect| rect.map(|r| to_global.map_or(r, |transform| transform * r)))
            .collect();
        output.attachment_tile_rects = tray.tile_rects;
        output.attachment_remove_rects = tray.remove_rects;
    }
}

fn record_action_row_geometry(
    ui: &Ui,
    state: &mut ComposerWidgetState,
    row_result: &ActionRowResult,
    output: &mut ComposerOutput,
) {
    output.stop_button_visible = row_result.stop_visible;
    state.last_action_row_rect = Some(row_result.row_rect);
    state.last_model_chip_rect = row_result.model_chip_rect;
    state.last_stop_button_rect = if row_result.stop_visible {
        row_result.primary_button_rect
    } else {
        None
    };
    state.last_send_button_rect = row_result.send_button_rect;
    state.note_clear_button(row_result.clear.map(|(_, rect)| rect));
    if let Some((clicked, rect)) = row_result.tray_count {
        state.note_tray_control(clicked, rect);
    }
    #[cfg(test)]
    {
        let to_global = ui.ctx().layer_transform_to_global(ui.layer_id());
        state.last_stop_button_screen_rect = state
            .last_stop_button_rect
            .map(|rect| to_global.map_or(rect, |transform| transform * rect));
        state.last_send_button_screen_rect = state
            .last_send_button_rect
            .map(|rect| to_global.map_or(rect, |transform| transform * rect));
        state.last_tray_count_screen_rect = row_result
            .tray_count
            .map(|(_, rect)| to_global.map_or(rect, |transform| transform * rect));
        state.last_model_chip_screen_rect = state
            .last_model_chip_rect
            .map(|rect| to_global.map_or(rect, |transform| transform * rect));
        output.primary_button_rect = row_result.primary_button_rect;
        output.model_chip_rect = row_result.model_chip_rect;
        output.slash_button_rect = row_result.slash_button_rect;
    }
    let _ = (
        ui,
        row_result.primary_button_rect,
        row_result.model_chip_rect,
        row_result.slash_button_rect,
    );
}

#[derive(Clone, Copy)]
struct ActionRowClickContext {
    agent_kind: Option<AgentKind>,
    height_focused: bool,
    panel_active: bool,
    insert_slash: bool,
}

#[expect(
    clippy::too_many_arguments,
    reason = "click handler takes action-row props, result, click context, and widget state"
)]
fn handle_action_row_clicks(
    ui: &Ui,
    state: &mut ComposerWidgetState,
    panel_state: PanelAgentState,
    model_change_pending: bool,
    text_edit_id: Id,
    row_props: &ActionRowProps<'_>,
    row_result: &ActionRowResult,
    click_ctx: ActionRowClickContext,
    output: &mut ComposerOutput,
) {
    let actions = &mut output.actions;
    if let Some(direction) = row_result.swap
        && actions.is_empty()
        && !output.user_edited_text
    {
        output.user_edited_text = state.rotate_unsent_drafts(ui.ctx(), text_edit_id, direction);
        return;
    }
    if row_result.attach_clicked && row_props.enabled {
        if state.draft.attachments.len() < ComposerLimits::MAX_ATTACHMENTS {
            actions.push(ComposerAction::AttachImage(ImageAttachmentData::PickFile));
        } else {
            state.set_submit_error(
                ComposerError::TooManyAttachments {
                    count: state.draft.attachments.len() + 1,
                    max: ComposerLimits::MAX_ATTACHMENTS,
                }
                .to_string(),
            );
        }
    }
    let blocked_press =
        row_result.send_pressed && (panel_state == PanelAgentState::Working || row_props.submit_notice.is_some());
    if (row_result.send_clicked || blocked_press) && row_props.enabled {
        if model_change_pending {
            state.set_send_refusal(ComposerError::ModelSwitchInFlight.to_string(), panel_state);
        } else if let Some(message) = super::input::blocked_send_message(panel_state, click_ctx.agent_kind) {
            state.set_send_refusal(message, panel_state);
        } else if row_result.send_clicked || row_props.submit_notice.is_some() {
            submit_from_field(ui.ctx(), text_edit_id, state, actions);
        }
    }
    if row_result.model_clicked && row_props.model_enabled {
        let opened = state.model_picker.toggle();
        if opened {
            state.height.latch_picker_focus(click_ctx.height_focused);
        } else {
            state.height.clear_picker_lock();
            if click_ctx.panel_active {
                return_focus_to_composer(ui.ctx(), state, text_edit_id);
            }
        }
    }
    if row_result.clear.is_some_and(|(clicked, _)| clicked) {
        state.toggle_clear_card(ui, text_edit_id, click_ctx.height_focused, click_ctx.panel_active);
    }
    if click_ctx.insert_slash && row_props.slash_enabled {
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
            Ok(()) => {
                set_cursor_to_end(ui.ctx(), text_edit_id, &state.draft.text);
                clear_error_if_valid(state);
            }
            Err(err) => state.set_submit_error(err.to_string()),
        }
        ui.memory_mut(|mem| mem.request_focus(text_edit_id));
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "key dispatcher takes ui, widget state, props, focus snapshot, picker guard, and output"
)]
pub(super) fn dispatch_composer_frame_keys(
    ui: &mut Ui,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
    text_edit_id: Id,
    enabled: bool,
    was_focused: bool,
    picker_was_open: bool,
    frame_layout: &ComposerFrameLayout,
    output: &mut ComposerOutput,
) {
    if enabled && was_focused && !picker_was_open && !state.popup_has_keys() {
        update_ime_state(ui.ctx(), &mut state.ime_composing);
        lock_composer_focus(ui, text_edit_id);
        let popup_handled =
            !state.ime_composing && handle_slash_popup_keys(ui.ctx(), text_edit_id, &mut state.draft, &mut state.slash);
        if !popup_handled && !state.question_holds_keyboard(ui.ctx()) {
            handle_keyboard_events(ui, state, props, text_edit_id, frame_layout, output);
        }
    } else {
        state.ime_composing = false;
        if was_focused
            && props.editing_local_draft()
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::CTRL, egui::Key::Escape))
        {
            state.release_focus(ui.ctx());
            output.focus_released = true;
        }
    }
}

fn build_action_row_props<'a>(
    state: &ComposerWidgetState,
    props: &'a ComposerProps<'a>,
    panel_state: PanelAgentState,
    enabled: bool,
    hint: Option<&'a str>,
) -> ActionRowProps<'a> {
    let working_kind = props.working_send_kind();
    let send_allowed = panel_state.can_send_to(working_kind) && !props.model_change_pending;
    let hold = state.submit_hold.filter(|_| send_allowed);
    let submit_notice = hold.map(super::input::SubmitHold::message).or_else(|| {
        state
            .clear_running()
            .then(|| ClearContextRefusal::AlreadyRunning.message())
    });
    let clear_refusal = clear_refusal(state, props);
    let hint = match hold {
        Some(hold) => hint.map(|_| hold.hint(state.draft.is_empty())),
        None if state.draft.text.is_empty() && super::input::active_prompt_suggestion(props, panel_state).is_some() => {
            hint.map(|_| "Tab or Space to use suggestion · Enter sends")
        }
        None => hint,
    };
    let slash_enabled =
        enabled && props.slash_popup_allowed && panel_state.allows_slash_popup() && !props.model_change_pending;
    let has_catalog = props.model_catalog.is_some_and(|c| !c.models.is_empty());
    let card_open =
        props.permission_prompt.is_some() || (props.agent_state == AgentState::Asking && props.question.is_some());
    let model_supported = props.agent_kind.is_some_and(agent_kind_supports_model_picker);
    let click_state = model_chip_click_state(
        props.agent_kind,
        panel_state,
        card_open,
        has_catalog,
        props.model_read_only,
    );
    let model_enabled = enabled && click_state == ModelChipClickState::CanOpen;
    ActionRowProps {
        agent_state: props.agent_state,
        refuses_while_working: !panel_state.can_send_to(working_kind),
        stop_behind_card: props.stop_behind_card
            && panel_state == PanelAgentState::QuestionOpen(QuestionCardForm::Queued),
        process_life: props.process_life,
        has_draft: !state.draft.is_empty(),
        draft_button: state.draft_button((enabled || props.editing_local_draft()) && !props.model_change_pending),
        submit_notice,
        can_submit: send_allowed && submit_notice.is_none() && !props.send_click_blocked && state.draft.can_submit(),
        enabled,
        slash_enabled,
        model_label: props.model_label,
        model_chip: props.model_chip,
        model_supported,
        model_enabled,
        model_muted: !model_enabled,
        model_disabled_reason: click_state.disabled_reason(),
        delivery: props.placeholder.filter(|_| {
            panel_state == PanelAgentState::WaitingForInput && !state.draft.is_empty() && hold.is_none() && send_allowed
        }),
        hint,
        attachment_count: if state.tray_mode == TrayMode::Count {
            state.draft.attachments.len()
        } else {
            0
        },
        clear: agent_can_clear(props).then(|| ClearButton {
            enabled: enabled && clear_refusal.is_none(),
            reason: clear_refusal.map(ClearContextRefusal::message),
            effect: clear_effect(props),
        }),
    }
}

pub(super) fn apply_model_picker_outcome(
    ctx: &egui::Context,
    state: &mut ComposerWidgetState,
    text_edit_id: Id,
    return_focus: bool,
    outcome: ModelPickerOutcome,
    actions: &mut Vec<ComposerAction>,
) {
    state.height.clear_picker_lock();
    match outcome {
        ModelPickerOutcome::Select { model_id, effort } => {
            actions.push(ComposerAction::SelectModel { model_id, effort });
            if return_focus {
                return_focus_to_composer(ctx, state, text_edit_id);
            }
        }
        ModelPickerOutcome::OpenTerminal => actions.push(ComposerAction::SwitchToTerminal),
        ModelPickerOutcome::Closed => {
            if return_focus {
                return_focus_to_composer(ctx, state, text_edit_id);
            }
        }
    }
}
