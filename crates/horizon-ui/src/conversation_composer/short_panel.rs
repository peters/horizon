//! The composer in a short panel: the space order (`space_order.rs`) applied
//! to the attachment tray and the draft field, and the tray in its one-line
//! form.

use egui::{Rect, ScrollArea, Ui};
use horizon_conversation::{AgentKind, is_slash_command};
use horizon_core::{ComposerVisibleMessages, PanelAgentState, plan_composer_messages};

use super::attachments::{AttachmentTrayResult, show_attachment_tiles};
use super::card_space::CardMeasure;
use super::focus_height::{
    AttachmentTrayLayout, ComposerFieldLayout, ComposerFrameLayout, ComposerLayoutInput, MAX_FIELD_LINES,
    REST_FIELD_LINES, attachment_tray_layout,
};
use super::paint::{COMPOSER_MARGIN, CTRL_SIZE, SECTION_GAP, TILE_SIZE};
use super::space_order::{Flex, SpaceDemand, SpacePlan, TrayMode, plan_space};
use super::tray_line::{TRAY_LINE_HEIGHT, show_tray_line};
use super::{AttachmentTileCacheState, ComposerAction, ComposerWidgetState};

fn notice_text(text: &str, color: egui::Color32) -> egui::WidgetText {
    egui::RichText::new(text).size(11.5).color(color).into()
}

fn inline_notice(ui: &Ui, (text, color): (&str, egui::Color32), width: f32) -> std::sync::Arc<egui::Galley> {
    notice_text(text, color).into_galley(ui, Some(egui::TextWrapMode::Wrap), width, egui::TextStyle::Body)
}

impl ComposerFrameLayout {
    fn notice_height(&self, ui: &Ui, refusal: Option<&str>) -> Option<f32> {
        refusal.map(|text| {
            let color = crate::theme::PALETTE_RED();
            inline_notice(ui, (text, color), self.wrap_width).size().y
        })
    }

    /// Keep the full frame until a refusal arrives. Then protect the measured
    /// notice and allow only the padding that `fit_action_row` can give back.
    pub(crate) fn minimum_editor_height(&self, ui: &Ui, refusal: Option<&str>) -> f32 {
        let padding = COMPOSER_MARGIN.sum().y + SECTION_GAP;
        let frame = self.frame_chrome_height - padding + self.notice_height(ui, refusal).unwrap_or(padding);
        frame + self.attachment_tray.vertical_span + self.field.height
    }
}

/// A refusal can arrive after the parent reserved the editor. Measure it
/// on this frame and give up padding before cutting into the action row.
pub(super) fn fit_action_row(
    ui: &Ui,
    frame: &mut egui::Frame,
    layout: &mut ComposerFrameLayout,
    refusal: Option<&str>,
    plain_editor: bool,
    working_draft: bool,
) -> f32 {
    if !plain_editor {
        return SECTION_GAP;
    }
    let notice = layout
        .notice_height(ui, refusal)
        .or(working_draft.then_some(WORKING_LINE_HEIGHT));
    let notice_height = notice.unwrap_or(0.0);
    let compact = working_draft && notice_height <= WORKING_LINE_HEIGHT;
    let content = layout.attachment_tray.vertical_span + layout.field.height + notice_height + CTRL_SIZE;
    let gaps = if notice.is_some() { 2.0 } else { 1.0 };
    let mut spare = ui.available_height() - content - frame.stroke.width * 2.0;
    if compact {
        // Keep the transcript and any open attachment tray at the same height.
        // The extra line and both gaps use only the ordinary padding.
        spare = spare.min(frame.inner_margin.sum().y + SECTION_GAP - notice_height);
    }
    if spare >= frame.inner_margin.sum().y + gaps * SECTION_GAP {
        return SECTION_GAP;
    }
    let gap = (spare / (2.0 + gaps)).floor().clamp(0.0, SECTION_GAP);
    let margin = egui::Margin::from(gap);
    frame.inner_margin.top = margin.top;
    frame.inner_margin.bottom = margin.bottom;
    // The next reservation subtracts the chrome that we actually painted.
    layout.frame_chrome_height = frame.total_margin().sum().y + gap + CTRL_SIZE;
    if compact {
        layout.frame_chrome_height += gap + notice_height;
    }
    gap
}

const WORKING_LINE_HEIGHT: f32 = 14.0;

/// Recheck after editing. A refusal owns the same slot and replaces the hint.
pub(super) fn show_field_notice(
    ui: &mut Ui,
    state: &ComposerWidgetState,
    panel_state: PanelAgentState,
    kind: Option<AgentKind>,
    plain_editor: bool,
    working_draft: bool,
) -> ComposerVisibleMessages {
    let has_draft = !state.draft.is_empty_or_whitespace();
    if plain_editor && panel_state == PanelAgentState::Working && has_draft != working_draft {
        // Typing the first character or removing the last can change the slot after layout.
        ui.ctx().request_repaint();
    }
    let mut messages = plan_composer_messages(panel_state, kind, has_draft, state.last_send_result());
    if !messages.show_inline_refusal
        && panel_state.takes_message_while_working(kind)
        && state.draft.attachments.is_empty()
        && is_slash_command(&state.draft.text)
    {
        messages.action_row_hint = Some("Commands wait for the agent");
    }
    if messages.show_inline_refusal
        && let Some(notice) = state.inline_notice()
    {
        show_inline_notice(ui, notice, plain_editor);
    } else if working_draft {
        if let Some(hint) = messages.action_row_hint.take().filter(|_| has_draft) {
            let text = egui::RichText::new(hint)
                .size(11.5)
                .line_height(Some(WORKING_LINE_HEIGHT))
                .color(crate::theme::FG_DIM());
            ui.add(egui::Label::new(text).truncate())
                .on_hover_text(if panel_state.can_send_to(kind) {
                    "The agent reads the message during this turn or right after it."
                } else {
                    "This session has not confirmed how to queue a message."
                });
        } else {
            ui.allocate_space(egui::vec2(0.0, WORKING_LINE_HEIGHT));
        }
    }
    messages
}

fn show_inline_notice(ui: &mut Ui, notice: (&str, egui::Color32), fit: bool) {
    let (text, color) = notice;
    if !fit {
        ui.label(notice_text(text, color));
        return;
    }
    let label = inline_notice(ui, notice, ui.available_width());
    let room = (ui.available_height() - CTRL_SIZE - ui.spacing().item_spacing.y).max(0.0);
    if label.size().y > room {
        ScrollArea::vertical()
            .id_salt("composer_inline_notice")
            .min_scrolled_height(0.0)
            .max_height(room)
            .show(ui, |ui| ui.label(label))
            .inner
            .on_hover_text(text);
    } else {
        ui.label(label);
    }
}

/// The field layout with the height that the space order gives to the draft.
/// The height is a whole number of lines and at least one line.
pub(super) fn fit_field_to_plan(
    want: ComposerFieldLayout,
    draft_lines: usize,
    planned_height: f32,
    line_height: f32,
) -> ComposerFieldLayout {
    if planned_height >= want.height {
        return want;
    }
    let line_height = if line_height.is_finite() && line_height >= 1.0 {
        line_height
    } else {
        return want;
    };
    let height = ((planned_height / line_height).floor() * line_height).max(line_height);
    let content_lines = draft_lines.clamp(REST_FIELD_LINES, MAX_FIELD_LINES + 1);
    let content_height = f32::from(u8::try_from(content_lines).unwrap_or(u8::MAX)) * line_height;
    ComposerFieldLayout {
        height,
        max_height: want.max_height.min(height),
        is_scrolling: content_height > height,
    }
}

impl ComposerWidgetState {
    /// Apply the space order (`space_order.rs`) to the tray and the draft.
    /// `fixed` is the height of all parts that do not become smaller.
    pub(super) fn plan_short_panel_space(
        &mut self,
        input: &ComposerLayoutInput<'_>,
        wrap_width: f32,
        fixed: f32,
        draft_want: f32,
    ) -> (SpacePlan, AttachmentTrayLayout) {
        let tray_grid = attachment_tray_layout(self.draft.attachments.len(), wrap_width);
        let has_tiles = tray_grid.rows > 0;
        let tray_line = if has_tiles { TRAY_LINE_HEIGHT + SECTION_GAP } else { 0.0 };
        // The measure is from the last frame. It applies only while a card is
        // open in this frame.
        let card = self.card_measure.as_ref().filter(|_| input.card_open);
        let demand = SpaceDemand {
            body_height: input.panel_height,
            fixed,
            tray_open: tray_grid.vertical_span,
            tray_line,
            tray_row: tray_line + TILE_SIZE + SECTION_GAP,
            tray_pinned: false,
            draft: Flex::new(draft_want, input.field_text.line_height),
            card_body: card.map_or_else(Flex::default, CardMeasure::body_flex),
            choices: card.map_or_else(Flex::default, CardMeasure::choices_flex),
            card_alone: card.map(|card| input.outer_margin + card.fixed_alone),
        };
        let mut plan = plan_space(demand);
        if matches!(plan.tray_mode, TrayMode::Empty | TrayMode::Open) {
            // All tiles are visible, or no attachment remains: nothing is
            // left to open.
            self.tray_open_request = false;
        } else if self.tray_open_request {
            // The tiles open in place when the body holds them; if not, the
            // plan stays as it is and the tiles open as a popup.
            plan = plan_space(SpaceDemand {
                tray_open: tray_line + tray_grid.vertical_span,
                tray_pinned: true,
                ..demand
            });
        }
        self.tray_mode = plan.tray_mode;
        (plan, tray_grid)
    }

    /// Open or close the tiles from the tray line or from the count in the
    /// action row. `anchor` is the rectangle of that control.
    pub(super) fn note_tray_control(&mut self, clicked: bool, anchor: Rect) {
        self.tray_anchor_rect = Some(anchor);
        if clicked {
            self.tray_open_request = !self.tray_open_request;
        }
    }
}

/// Show the attachment tray in the form that the space order selected. The
/// count in the action row and the popup are not part of the tray area.
pub(super) fn show_planned_tray(
    ui: &mut Ui,
    state: &mut ComposerWidgetState,
    thumbs: &[AttachmentTileCacheState],
    tray: AttachmentTrayLayout,
    enabled: bool,
    actions: &mut Vec<ComposerAction>,
) -> AttachmentTrayResult {
    let count = state.draft.attachments.len();
    state.tray_anchor_rect = None;
    match tray.mode {
        TrayMode::Empty | TrayMode::Count => AttachmentTrayResult::default(),
        TrayMode::Open => show_attachment_tiles(ui, &state.draft.attachments, thumbs, tray.columns, enabled, actions),
        TrayMode::Line => {
            let (clicked, rect) = show_tray_line(ui, count, false, enabled);
            state.note_tray_control(clicked, rect);
            AttachmentTrayResult::default()
        }
        TrayMode::Pinned => {
            let (clicked, rect) = show_tray_line(ui, count, true, enabled);
            state.note_tray_control(clicked, rect);
            // The planned height holds the line, the tiles and one gap after each.
            let tiles_height = tray.vertical_span - TRAY_LINE_HEIGHT - 2.0 * SECTION_GAP;
            ScrollArea::vertical()
                .id_salt("composer_attachment_tray")
                .max_height(tiles_height)
                .min_scrolled_height(0.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    show_attachment_tiles(ui, &state.draft.attachments, thumbs, tray.columns, enabled, actions)
                })
                .inner
        }
    }
}
