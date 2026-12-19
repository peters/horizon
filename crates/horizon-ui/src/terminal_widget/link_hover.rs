//! Hover cursor and 1 px underline feedback for clickable terminal targets.

use std::ops::RangeInclusive;

use egui::{Pos2, Rect, Shape, Stroke};
use horizon_core::Panel;

use super::grid_viewport::GridViewport;
use super::open_target::target_is_clickable;
use crate::input::GridPoint;
use crate::theme;

/// Visible viewport cell ranges (`row`, `start_col..=end_col`) of the hovered
/// click target to underline on the current frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct HoveredLinkSpan {
    pub(super) rows: Vec<(usize, RangeInclusive<usize>)>,
}

/// Set the hand cursor and return the visible target span when the pointer
/// hovers an OSC 8 hyperlink (plain hover) or any clickable target (Ctrl/Cmd).
pub(super) fn hover_link_span(
    ui: &egui::Ui,
    panel: &Panel,
    hovered_point: Option<GridPoint>,
    modifiers: egui::Modifiers,
    osc8_plain: bool,
) -> Option<HoveredLinkSpan> {
    let point = hovered_point?;
    let terminal = panel.terminal()?;
    let ctrl_or_cmd = modifiers.ctrl || modifiers.command;
    if !ctrl_or_cmd && !osc8_plain {
        return None;
    }
    if !ctrl_or_cmd && !terminal.has_hyperlink_at_point(point.line, point.column) {
        return None;
    }
    let span = terminal.clickable_span_at_point(point.line, point.column)?;
    if !ctrl_or_cmd && !span.is_hyperlink {
        return None;
    }
    // A target that a click refuses gets no feedback: a URI scheme that is not on the list, or a relative path
    // without a local working directory.
    if !target_is_clickable(panel, &span.text) {
        return None;
    }
    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    Some(HoveredLinkSpan { rows: span.rows })
}

/// Paint a 1 px underline across every visible row segment of `span`, outside
/// the cached terminal grid shapes.
pub(super) fn paint_hover_underline(ui: &egui::Ui, body: Rect, viewport: &GridViewport, span: &HoveredLinkSpan) {
    let stroke = Stroke::new(1.0_f32, theme::FG());
    let painter = ui.painter_at(body);
    for (row, cols) in &span.rows {
        let width_cells = cols.end().saturating_sub(*cols.start()).saturating_add(1);
        let Some(rect) = viewport.cell_span_rect(body, *row, *cols.start(), width_cells) else {
            continue;
        };
        let y = rect.max.y - 1.5;
        painter.add(Shape::line_segment(
            [Pos2::new(rect.min.x, y), Pos2::new(rect.max.x, y)],
            stroke,
        ));
    }
}
