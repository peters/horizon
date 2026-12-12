//! The composer in a short panel: the space order (`space_order.rs`) applied
//! to the attachment tray and the draft field, and the tray in its one-line
//! form.

use egui::{Rect, ScrollArea, Ui};

use super::attachments::{AttachmentTrayResult, show_attachment_tiles};
use super::card_space::CardMeasure;
use super::focus_height::{AttachmentTrayLayout, ComposerFieldLayout, ComposerLayoutInput, attachment_tray_layout};
use super::paint::{SECTION_GAP, TILE_SIZE};
use super::space_order::{Flex, SpaceDemand, SpacePlan, TrayMode, plan_space};
use super::tray_line::{TRAY_LINE_HEIGHT, show_tray_line};
use super::{AttachmentTileCacheState, ComposerAction, ComposerWidgetState};

/// The field layout with the height that the space order gives to the draft.
/// The height is a whole number of lines and at least one line.
pub(super) fn fit_field_to_plan(
    want: ComposerFieldLayout,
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
    ComposerFieldLayout {
        height,
        max_height: want.max_height.min(height),
        is_scrolling: true,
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
        let demand = SpaceDemand {
            body_height: input.panel_height,
            fixed,
            tray_open: tray_grid.vertical_span,
            tray_line,
            tray_row: tray_line + TILE_SIZE + SECTION_GAP,
            tray_pinned: false,
            draft: Flex::new(draft_want, input.field_text.line_height),
            card_body: self
                .card_measure
                .as_ref()
                .map_or_else(Flex::default, CardMeasure::body_flex),
            choices: self
                .card_measure
                .as_ref()
                .map_or_else(Flex::default, CardMeasure::choices_flex),
            card_alone: self
                .card_measure
                .as_ref()
                .map(|card| input.outer_margin + card.fixed_alone),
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
