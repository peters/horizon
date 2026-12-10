use std::time::Duration;

use egui::{Pos2, Rect};
use horizon_core::{Panel, SelectionType, TerminalSide};

use super::super::grid_viewport::GridViewport;
use super::super::scroll_state::TerminalScrollState;
use super::PointerContext;

pub(super) const SELECTION_AUTO_SCROLL_INTERVAL: Duration = Duration::from_millis(16);

pub(super) fn handle_pointer_selection_drag(
    panel: &mut Panel,
    pos: Pos2,
    body_rect: Rect,
    viewport: &mut GridViewport,
    scroll_state: Option<&mut TerminalScrollState>,
) -> bool {
    let mut scrolled = false;

    if pos.y < body_rect.min.y {
        let scrollback_before = panel.terminal().map_or(0, horizon_core::Terminal::scrollback);
        let overshoot = body_rect.min.y - pos.y;
        let lines = viewport.overshoot_rows(overshoot);
        panel.scroll_scrollback_by(lines);
        scrolled |= panel.terminal().map_or(0, horizon_core::Terminal::scrollback) != scrollback_before;
    } else if pos.y > body_rect.max.y {
        let scrollback_before = panel.terminal().map_or(0, horizon_core::Terminal::scrollback);
        let overshoot = pos.y - body_rect.max.y;
        let lines = viewport.overshoot_rows(overshoot);
        panel.scroll_scrollback_by(-lines);
        scrolled |= panel.terminal().map_or(0, horizon_core::Terminal::scrollback) != scrollback_before;
    }

    if viewport.max_col0 > 0
        && let Some(state) = scroll_state
    {
        let h_moved = if pos.x < body_rect.min.x {
            let cols = viewport.overshoot_cols(body_rect.min.x - pos.x);
            state.scroll_manual_columns(-i32::from(cols), viewport.max_col0)
        } else if pos.x > body_rect.max.x {
            let cols = viewport.overshoot_cols(pos.x - body_rect.max.x);
            state.scroll_manual_columns(i32::from(cols), viewport.max_col0)
        } else {
            false
        };
        if h_moved {
            *viewport = viewport.with_col0(state.col0());
            scrolled = true;
        }
    }

    update_pointer_selection_endpoint(panel, pos, body_rect, viewport);
    scrolled
}

pub(super) fn start_local_selection_at(panel: &mut Panel, pointer: &PointerContext<'_>, pos: Pos2) {
    let body_rect = pointer.interaction.layout.body;
    if let Some(point) = pointer.viewport.cell_at(body_rect, pos) {
        let sel_type = if pointer.interaction.body.triple_clicked() {
            SelectionType::Lines
        } else if pointer.interaction.body.double_clicked() {
            SelectionType::Semantic
        } else {
            SelectionType::Simple
        };
        let side = pointer.viewport.side_at(body_rect, pos, point);
        if let Some(terminal) = panel.terminal_mut() {
            terminal.start_selection(sel_type, point.line, point.column, side);
        }
    }
}

pub(super) fn update_pointer_selection_endpoint(
    panel: &mut Panel,
    pos: Pos2,
    body_rect: Rect,
    viewport: &GridViewport,
) {
    if pos.y < body_rect.min.y {
        let (first_row, first_col) = viewport.first_visible_cell();
        if let Some(terminal) = panel.terminal_mut() {
            terminal.update_selection(first_row, first_col, TerminalSide::Left);
        }
    } else if pos.y > body_rect.max.y {
        let (last_row, last_col) = viewport.last_visible_cell();
        if let Some(terminal) = panel.terminal_mut() {
            terminal.update_selection(last_row, last_col, TerminalSide::Right);
        }
    } else if pos.x < body_rect.min.x {
        let point = viewport.cell_at_clamped(body_rect, Pos2::new(body_rect.min.x, pos.y));
        if let Some(terminal) = panel.terminal_mut() {
            terminal.update_selection(point.line, point.column, TerminalSide::Left);
        }
    } else if pos.x > body_rect.max.x {
        let point = viewport.cell_at_clamped(body_rect, Pos2::new(body_rect.max.x, pos.y));
        if let Some(terminal) = panel.terminal_mut() {
            terminal.update_selection(point.line, point.column, TerminalSide::Right);
        }
    } else if let Some(point) = viewport.cell_at(body_rect, pos) {
        let side = viewport.side_at(body_rect, pos, point);
        if let Some(terminal) = panel.terminal_mut() {
            terminal.update_selection(point.line, point.column, side);
        }
    }
}
