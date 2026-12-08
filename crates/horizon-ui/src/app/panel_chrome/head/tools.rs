//! Tools cluster layout (history, Cast on Linux) for row 1 and row 2 of a panel head.

use egui::{Rect, pos2};

use super::super::tool::{TOOL_GLYPH_SIZE, TOOL_ICON_LABEL_GAP, TOOL_PAD_X};
use super::{
    CAST_COMPACT_THRESHOLD, CAST_HEIGHT, HeadLayoutInput, MIN_TITLE_FOR_ROW1_HISTORY, PanelHead, ROW2_TABS_TOOLS_GAP,
    TITLE_RIGHT_GAP, TOOLS_GAP, TOOLS_STATUS_GAP,
};

/// Width of the Cast button in canvas points for a panel of `panel_width`.
#[must_use]
fn cast_button_width(panel_width: f32, cast_word_width: f32) -> f32 {
    if panel_width < CAST_COMPACT_THRESHOLD {
        CAST_HEIGHT
    } else {
        TOOL_PAD_X * 2.0 + TOOL_GLYPH_SIZE + TOOL_ICON_LABEL_GAP + cast_word_width
    }
}

pub(super) fn place_tools_cluster(
    head: PanelHead,
    panel_w: f32,
    row1_cursor: &mut f32,
    title_start_x: f32,
    has_status: bool,
    input: HeadLayoutInput,
) -> (Option<Rect>, Option<Rect>) {
    if let Some(row2) = head.row2 {
        let right_edge = row2.max.x - head.pad_x
            + if input.show_cast && panel_w >= CAST_COMPACT_THRESHOLD {
                TOOL_PAD_X
            } else {
                0.0
            };
        layout_tools_in_row(
            row2,
            panel_w,
            right_edge,
            input.row2_tabs_right + ROW2_TABS_TOOLS_GAP,
            input.show_cast,
            input.history_width,
            input.static_widths.cast,
        )
    } else {
        let tools_right = if has_status {
            *row1_cursor - TOOLS_STATUS_GAP
        } else {
            *row1_cursor
        };
        let min_left_for_history = title_start_x + MIN_TITLE_FOR_ROW1_HISTORY + TITLE_RIGHT_GAP;
        let (cast, hist) = layout_tools_in_row(
            head.row1,
            panel_w,
            tools_right,
            min_left_for_history,
            input.show_cast,
            input.history_width,
            input.static_widths.cast,
        );
        if let Some(h) = hist {
            *row1_cursor = h.min.x;
        } else if let Some(c) = cast {
            *row1_cursor = c.min.x;
        }
        (cast, hist)
    }
}

fn layout_tools_in_row(
    row: Rect,
    panel_width: f32,
    right_edge: f32,
    min_left_for_history: f32,
    show_cast: bool,
    history_width: Option<f32>,
    cast_word_width: f32,
) -> (Option<Rect>, Option<Rect>) {
    let mut cursor = right_edge.min(row.max.x - 2.0);
    let cast_rect = if show_cast {
        let w = cast_button_width(panel_width, cast_word_width);
        let left = (cursor - w).max(row.min.x);
        let rect = Rect::from_min_max(
            pos2(left, row.center().y - CAST_HEIGHT * 0.5),
            pos2(cursor.max(left), row.center().y + CAST_HEIGHT * 0.5),
        );
        cursor = rect.min.x - TOOLS_GAP;
        Some(rect)
    } else {
        None
    };

    let history_rect = history_width.and_then(|w| {
        let left = cursor - w;
        (left >= min_left_for_history && w > 0.0)
            .then(|| Rect::from_min_max(pos2(left, row.center().y - 8.0), pos2(cursor, row.center().y + 8.0)))
    });

    (cast_rect, history_rect)
}
