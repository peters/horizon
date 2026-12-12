//! Tools cluster layout (history, Text size, Cast on Linux, Details) for row 1
//! and row 2 of a panel head.
//!
//! Items are placed right-to-left so that when horizontal space runs out, they
//! give way in a fixed order:
//! 1. History readout drops first.
//! 2. Text size (in row 2 while Conversation view shows) drops its label
//!    (below 420 px or when tight), then drops its compact `Aa` glyph.
//! 3. Cast drops its word (below 420 px or when tight), then drops its glyph.
//! 4. Details drops its word (below 420 px or when tight), and drops its glyph last.

use egui::{Rect, pos2};

use super::super::tool::{TOOL_HEIGHT, TOOL_PAD_X, head_tool_width};
use super::{
    CAST_COMPACT_THRESHOLD, CAST_HEIGHT, DETAILS_COMPACT_THRESHOLD, HeadLayoutInput, MIN_TITLE_FOR_ROW1_HISTORY,
    PanelHead, ROW2_TABS_TOOLS_GAP, TEXT_SIZE_COMPACT_THRESHOLD, TITLE_RIGHT_GAP, TOOLS_GAP, TOOLS_STATUS_GAP,
};

#[derive(Clone, Copy)]
pub(super) struct ToolsClusterInput {
    pub row: Rect,
    pub panel_width: f32,
    pub boost: f32,
    pub right_edge: f32,
    pub min_left: f32,
    pub min_left_for_history: f32,
    pub show_cast: bool,
    pub text_size_full_width: Option<f32>,
    pub show_find: bool,
    pub history_width: Option<f32>,
    pub cast_word_width: f32,
    pub details_word_width: f32,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ToolsClusterLayout {
    pub details_rect: Option<Rect>,
    pub details_show_word: bool,
    #[cfg(any(target_os = "linux", test))]
    pub cast_rect: Option<Rect>,
    #[cfg(any(target_os = "linux", test))]
    pub cast_show_word: bool,
    pub text_size_rect: Option<Rect>,
    pub text_size_show_word: bool,
    pub find_rect: Option<Rect>,
    pub history_rect: Option<Rect>,
    pub leftmost_x: Option<f32>,
}

pub(super) fn place_tools_cluster(
    head: PanelHead,
    panel_w: f32,
    row1_cursor: &mut f32,
    title_start_x: f32,
    has_status: bool,
    input: HeadLayoutInput,
) -> ToolsClusterLayout {
    let boost = head.boost;
    if let Some(row2) = head.row2 {
        let right_edge = row2.max.x - head.pad_x
            + if panel_w >= DETAILS_COMPACT_THRESHOLD {
                TOOL_PAD_X * boost
            } else {
                0.0
            };
        let min_left = input.row2_tabs_right + ROW2_TABS_TOOLS_GAP * boost;
        layout_tools_in_row(ToolsClusterInput {
            row: row2,
            panel_width: panel_w,
            boost,
            right_edge,
            min_left,
            min_left_for_history: min_left,
            show_cast: input.show_cast,
            text_size_full_width: input.text_size_full_width,
            show_find: input.show_find && input.mirror.is_none(),
            history_width: input.history_width,
            cast_word_width: input.static_widths.cast,
            details_word_width: input.static_widths.details,
        })
    } else {
        let tools_right = if has_status {
            *row1_cursor - TOOLS_STATUS_GAP * boost
        } else {
            *row1_cursor
        };
        let min_left_for_history = title_start_x + (MIN_TITLE_FOR_ROW1_HISTORY + TITLE_RIGHT_GAP) * boost;
        let placed = layout_tools_in_row(ToolsClusterInput {
            row: head.row1,
            panel_width: panel_w,
            boost,
            right_edge: tools_right,
            min_left: title_start_x,
            min_left_for_history,
            show_cast: input.show_cast,
            text_size_full_width: None,
            show_find: false,
            history_width: input.history_width,
            cast_word_width: input.static_widths.cast,
            details_word_width: input.static_widths.details,
        });
        if let Some(left) = placed.leftmost_x {
            *row1_cursor = left;
        }
        placed
    }
}

#[expect(clippy::too_many_arguments, reason = "internal row layout helper")]
fn place_tool_button(
    row: Rect,
    cursor: &mut f32,
    min_left: f32,
    want_word: bool,
    word_width: f32,
    compact_width: f32,
    height: f32,
    boost: f32,
) -> (Option<Rect>, bool) {
    let full_width = head_tool_width(word_width, TOOL_PAD_X, true, compact_width, boost);
    let (width, show_word) = if want_word && *cursor - full_width >= min_left {
        (full_width, true)
    } else if *cursor - compact_width >= min_left {
        (compact_width, false)
    } else {
        return (None, false);
    };
    let left = *cursor - width;
    let rect = Rect::from_min_max(
        pos2(left, row.center().y - height * 0.5),
        pos2(*cursor, row.center().y + height * 0.5),
    );
    *cursor = left - TOOLS_GAP * boost;
    (Some(rect), show_word)
}

fn layout_tools_in_row(input: ToolsClusterInput) -> ToolsClusterLayout {
    let boost = input.boost;
    let tool_height = TOOL_HEIGHT * boost;
    let cast_height = CAST_HEIGHT * boost;
    let mut cursor = input.right_edge.min(input.row.max.x - 2.0 * boost);
    let mut leftmost_x: Option<f32> = None;

    let (details_rect, details_show_word) = place_tool_button(
        input.row,
        &mut cursor,
        input.min_left,
        input.panel_width >= DETAILS_COMPACT_THRESHOLD,
        input.details_word_width,
        tool_height,
        tool_height,
        boost,
    );
    if let Some(rect) = details_rect {
        leftmost_x = Some(rect.min.x);
    }

    let (cast_rect, cast_show_word) = if input.show_cast {
        place_tool_button(
            input.row,
            &mut cursor,
            input.min_left,
            input.panel_width >= CAST_COMPACT_THRESHOLD,
            input.cast_word_width,
            cast_height,
            cast_height,
            boost,
        )
    } else {
        (None, false)
    };
    if let Some(rect) = cast_rect {
        leftmost_x = Some(rect.min.x);
    }

    let (text_size_rect, text_size_show_word) = if let Some(full_width) = input.text_size_full_width {
        place_sized_tool_button(
            input.row,
            &mut cursor,
            input.min_left,
            input.panel_width >= TEXT_SIZE_COMPACT_THRESHOLD,
            full_width,
            tool_height,
            tool_height,
            boost,
        )
    } else {
        (None, false)
    };
    if let Some(rect) = text_size_rect {
        leftmost_x = Some(rect.min.x);
    }

    let find_rect = if input.show_find {
        place_sized_tool_button(
            input.row,
            &mut cursor,
            input.min_left,
            false,
            tool_height,
            tool_height,
            tool_height,
            boost,
        )
        .0
    } else {
        None
    };
    if let Some(rect) = find_rect {
        leftmost_x = Some(rect.min.x);
    }

    let history_half_h = 8.0 * boost;
    let history_rect = input.history_width.and_then(|w| {
        let left = cursor - w;
        (left >= input.min_left_for_history && w > 0.0).then(|| {
            Rect::from_min_max(
                pos2(left, input.row.center().y - history_half_h),
                pos2(cursor, input.row.center().y + history_half_h),
            )
        })
    });
    if let Some(rect) = history_rect {
        leftmost_x = Some(rect.min.x);
    }

    #[cfg(not(any(target_os = "linux", test)))]
    let _ = cast_show_word;

    ToolsClusterLayout {
        details_rect,
        details_show_word,
        #[cfg(any(target_os = "linux", test))]
        cast_rect,
        #[cfg(any(target_os = "linux", test))]
        cast_show_word,
        text_size_rect,
        text_size_show_word,
        find_rect,
        history_rect,
        leftmost_x,
    }
}

#[expect(clippy::too_many_arguments, reason = "internal row layout helper")]
fn place_sized_tool_button(
    row: Rect,
    cursor: &mut f32,
    min_left: f32,
    want_word: bool,
    full_width: f32,
    compact_width: f32,
    height: f32,
    boost: f32,
) -> (Option<Rect>, bool) {
    let (width, show_word) = if want_word && *cursor - full_width >= min_left {
        (full_width, true)
    } else if *cursor - compact_width >= min_left {
        (compact_width, false)
    } else {
        return (None, false);
    };
    let left = *cursor - width;
    let rect = Rect::from_min_max(
        pos2(left, row.center().y - height * 0.5),
        pos2(*cursor, row.center().y + height * 0.5),
    );
    *cursor = left - TOOLS_GAP * boost;
    (Some(rect), show_word)
}
