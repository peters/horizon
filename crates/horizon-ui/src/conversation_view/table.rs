//! Conversation table renderer with header styling, computed column widths, and horizontal scroll.

use egui::scroll_area::{ScrollBarVisibility, ScrollSource};
use egui::{Rect, ScrollArea, Sense, Stroke, Ui, Vec2, pos2};
use horizon_conversation::{BlockId, Inline};

use crate::overflow_cue::paint_horizontal_overflow_cue;
use crate::theme;
use crate::typeface::Weight;

use super::ConversationAction;
use super::cache::{
    CachedTextGalley, LayoutInputs, LayoutKeyParams, TAG_TABLE_CELL, address_style_bits, hash_inline_slice,
    weight_style_bits,
};
use super::code::configure_visible_scrollbar;
use super::find::{FindPaint, HorizontalReveal};
use super::inline::{GalleyPool, build_inlines_job, paint_selectable_galley_with_find_reveal, with_reply_addresses};
use super::style::{ConversationMetrics, MAX_RENDER_TABLE_COLUMNS, muted_text};

const MIN_COLUMN_WIDTH: f32 = 56.0;
/// Narrowest width at which a cell wraps its text. A table with too many
/// columns for this width scrolls sideways.
const MIN_WRAP_COLUMN_WIDTH: f32 = 150.0;
/// A table grows to at most this multiple of the width of its text, so that
/// the cells of one row stay near each other in a very wide column.
const MAX_SPREAD: f32 = 1.6;
/// Width up to which a table fills the column whatever its text needs, in em
/// of the body size.
const FILL_EM: f32 = 54.0;

struct TableGalleys {
    head: Vec<CachedTextGalley>,
    body: Vec<Vec<CachedTextGalley>>,
}

/// Render a conversation table inside a rounded frame with horizontal scrolling when wide.
#[allow(clippy::too_many_arguments)]
pub fn render_table(
    ui: &mut Ui,
    block_id: BlockId,
    node_index: usize,
    head: &[Vec<Inline>],
    rows: &[Vec<Vec<Inline>>],
    available_width: f32,
    metrics: &ConversationMetrics,
    pool: &mut GalleyPool<'_>,
    actions: &mut Vec<ConversationAction>,
    find_role: horizon_core::FindRole,
    mut find: Option<&mut FindPaint<'_>>,
) {
    let col_count = head
        .len()
        .max(rows.iter().map(Vec::len).max().unwrap_or(0))
        .min(MAX_RENDER_TABLE_COLUMNS);

    if col_count == 0 {
        return;
    }

    let line_height = metrics.table_text_size * 1.4;
    let pad_x = metrics.table_cell_pad_x;
    let pad_y = metrics.table_cell_pad_y;
    let min_col = MIN_COLUMN_WIDTH * metrics.zoom;

    let (galleys, col_widths) = lay_out_table(ui, head, rows, col_count, available_width, metrics, pool, find_role);
    let TableGalleys {
        head: head_galleys,
        body: body_galleys,
    } = galleys;
    let table_width: f32 = col_widths.iter().sum();

    let inner_width = available_width.max(min_col);
    ui.vertical(|ui| {
        ui.set_width(inner_width);
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let more_to_the_right = table_width > inner_width + 1.0;
        if more_to_the_right {
            configure_visible_scrollbar(ui, metrics.zoom);
        }
        let scroll_out = ScrollArea::horizontal()
            .id_salt(("conv_table_scroll", block_id.line(), node_index))
            .scroll_bar_visibility(if more_to_the_right {
                ScrollBarVisibility::AlwaysVisible
            } else {
                ScrollBarVisibility::VisibleWhenNeeded
            })
            .scroll_source(ScrollSource::SCROLL_BAR | ScrollSource::MOUSE_WHEEL)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;

                if !head.is_empty() {
                    let head_height = row_height(&head_galleys, pad_y, head_font(metrics).size * 1.4);
                    let (row_rect, _) = ui.allocate_exact_size(Vec2::new(table_width, head_height), Sense::hover());
                    paint_table_row(
                        ui,
                        row_rect,
                        &col_widths,
                        &head_galleys,
                        pad_x,
                        pad_y,
                        actions,
                        find_role,
                        find.as_deref_mut(),
                    );
                }

                for (row_idx, row_cells) in body_galleys.iter().enumerate() {
                    let height = row_height(row_cells, pad_y, line_height);
                    let (row_rect, _) = ui.allocate_exact_size(Vec2::new(table_width, height), Sense::hover());
                    if !head.is_empty() || row_idx > 0 {
                        let rule_color = if row_idx == 0 && !head.is_empty() {
                            theme::BORDER_STRONG()
                        } else {
                            theme::BORDER_SUBTLE()
                        };
                        ui.painter().line_segment(
                            [
                                pos2(row_rect.min.x, row_rect.min.y),
                                pos2(row_rect.max.x, row_rect.min.y),
                            ],
                            Stroke::new(1.0, rule_color),
                        );
                    }
                    paint_table_row(
                        ui,
                        row_rect,
                        &col_widths,
                        row_cells,
                        pad_x,
                        pad_y,
                        actions,
                        find_role,
                        find.as_deref_mut(),
                    );
                }
            });
        let fade = if find_role == horizon_core::FindRole::Person {
            ConversationMetrics::person_bubble_fill()
        } else {
            theme::PANEL_BG()
        };
        paint_horizontal_overflow_cue(ui, &scroll_out, scroll_out.content_size.y, fade, metrics.zoom);
    });
}

fn head_font(metrics: &ConversationMetrics) -> egui::FontId {
    egui::FontId::proportional(0.72 * metrics.body_size)
}

/// Shape the cells and choose the column widths. Text stays on one line while
/// the table fits `available_width`. In a wider table only the wide columns
/// wrap, all at the same width.
#[allow(clippy::too_many_arguments)]
fn lay_out_table(
    ui: &Ui,
    head: &[Vec<Inline>],
    rows: &[Vec<Vec<Inline>>],
    col_count: usize,
    available_width: f32,
    metrics: &ConversationMetrics,
    pool: &mut GalleyPool<'_>,
    find_role: horizon_core::FindRole,
) -> (TableGalleys, Vec<f32>) {
    let pad = metrics.table_cell_pad_x * 2.0;
    let min_col = MIN_COLUMN_WIDTH * metrics.zoom;
    let min_wrap = MIN_WRAP_COLUMN_WIDTH * metrics.zoom;
    let available = available_width.max(min_col);

    let widest = available.max(min_wrap);
    let mut galleys = TableGalleys {
        head: Vec::with_capacity(col_count),
        body: Vec::with_capacity(rows.len()),
    };
    for col in 0..col_count {
        galleys
            .head
            .push(shape_cell(ui, head, None, col, widest - pad, metrics, pool, find_role));
    }
    for row in rows {
        let cells =
            (0..col_count).map(|col| shape_cell(ui, head, Some(row), col, widest - pad, metrics, pool, find_role));
        galleys.body.push(cells.collect());
    }

    let mut widths = text_widths(&galleys, col_count, pad, min_col);
    if let Some(wrap) = shared_wrap_width(&widths, available, min_wrap) {
        let wide: Vec<usize> = (0..col_count).filter(|col| widths[*col] > wrap).collect();
        for &col in &wide {
            galleys.head[col] = shape_cell(ui, head, None, col, wrap - pad, metrics, pool, find_role);
        }
        // A new row in the first pass moved these cells. Go row by row, so that
        // the new row is also last here and the rows above it stay in step.
        pool.align_reuse_to_last();
        for (cells, row) in galleys.body.iter_mut().zip(rows) {
            for &col in &wide {
                cells[col] = shape_cell(ui, head, Some(row), col, wrap - pad, metrics, pool, find_role);
            }
        }
        widths = text_widths(&galleys, col_count, pad, min_col);
    }
    spread(&mut widths, available, FILL_EM * metrics.body_size);
    (galleys, widths)
}

/// Shape one cell of `row`, or of the head when `row` is `None`.
#[allow(clippy::too_many_arguments)]
fn shape_cell(
    ui: &Ui,
    head: &[Vec<Inline>],
    row: Option<&Vec<Vec<Inline>>>,
    col: usize,
    wrap_width: f32,
    metrics: &ConversationMetrics,
    pool: &mut GalleyPool<'_>,
    find_role: horizon_core::FindRole,
) -> CachedTextGalley {
    let cells = row.map_or(head, Vec::as_slice);
    let cell = cells.get(col).map_or(&[][..], Vec::as_slice);
    let (font, color, weight) = match (row, col) {
        (None, _) => (head_font(metrics), muted_text(metrics.theme), Weight::Semibold),
        (Some(_), 0) => (metrics.table_font(), theme::FG(), Weight::Medium),
        (Some(_), _) => (metrics.table_font(), theme::FG_SOFT(), Weight::Regular),
    };
    let line_height = font.size * 1.4;
    pool.next_or_layout_keyed(
        ui,
        || {
            LayoutInputs::from_params(LayoutKeyParams {
                tag: TAG_TABLE_CELL,
                content_hash: hash_inline_slice(TAG_TABLE_CELL, cell),
                wrap_width,
                font: &font,
                line_height,
                text_color: color,
                bg_color: theme::PANEL_BG_ALT(),
                theme: metrics.theme,
                zoom: metrics.zoom,
                pixels_per_point: ui.ctx().pixels_per_point(),
                indent: 0.0,
                marker_width: 0.0,
                style_flags: weight_style_bits(weight) | address_style_bits(find_role, false),
            })
        },
        || {
            let job = build_inlines_job(cell, &font, color, weight, line_height, wrap_width, metrics);
            with_reply_addresses(job, cell, find_role, false)
        },
    )
}

fn text_widths(galleys: &TableGalleys, col_count: usize, pad: f32, min_col: f32) -> Vec<f32> {
    let mut widths = vec![min_col; col_count];
    for cells in std::iter::once(&galleys.head).chain(&galleys.body) {
        for (width, cell) in widths.iter_mut().zip(cells) {
            *width = width.max(cell.galley.size().x + pad);
        }
    }
    widths
}

/// The column width at which a table wider than `available` wraps, or `None`
/// when the table fits. Columns narrower than the result keep their width.
fn shared_wrap_width(widths: &[f32], available: f32, min_wrap: f32) -> Option<f32> {
    if widths.iter().sum::<f32>() <= available {
        return None;
    }
    let mut sorted = widths.to_vec();
    sorted.sort_by(f32::total_cmp);
    let mut rest = available;
    let mut columns = f32::from(u16::try_from(sorted.len()).unwrap_or(u16::MAX));
    for width in sorted {
        if width * columns > rest {
            break;
        }
        rest -= width;
        columns -= 1.0;
    }
    Some((rest / columns.max(1.0)).floor().max(min_wrap))
}

/// Share spare width between the columns, in proportion to their text.
fn spread(widths: &mut [f32], available: f32, fill: f32) {
    let text: f32 = widths.iter().sum();
    let target = (text * MAX_SPREAD).max(fill).min(available);
    if text > 0.0 && text < target {
        for width in widths {
            *width *= target / text;
        }
    }
}

fn row_height(cells: &[CachedTextGalley], pad_y: f32, min_line: f32) -> f32 {
    let content_h = cells.iter().map(|cell| cell.galley.size().y).fold(min_line, f32::max);
    content_h + pad_y * 2.0
}

#[allow(clippy::too_many_arguments)]
fn paint_table_row(
    ui: &mut Ui,
    row_rect: Rect,
    col_widths: &[f32],
    cells: &[CachedTextGalley],
    pad_x: f32,
    pad_y: f32,
    actions: &mut Vec<ConversationAction>,
    find_role: horizon_core::FindRole,
    mut find: Option<&mut FindPaint<'_>>,
) {
    let mut x = row_rect.min.x;
    for (width, cell) in col_widths.iter().zip(cells.iter()) {
        let cell_h = (row_rect.height() - pad_y * 2.0).max(1.0);
        let top_y = row_rect.min.y + ((row_rect.height() - cell.galley.size().y) * 0.5).max(pad_y * 0.5);
        let cell_rect = Rect::from_min_size(pos2(x, top_y), Vec2::new((*width - pad_x * 2.0).max(1.0), cell_h));
        let mut cell_ui = ui.new_child(egui::UiBuilder::new().max_rect(cell_rect));
        let (_, clicked) = paint_selectable_galley_with_find_reveal(
            &mut cell_ui,
            cell,
            find_role,
            HorizontalReveal::Nearest,
            find.as_deref_mut(),
        );
        if let Some(url) = clicked {
            actions.push(ConversationAction::LinkClicked(url));
        }
        x += *width;
    }
}

#[cfg(test)]
mod tests {
    use super::{shared_wrap_width, spread};

    #[test]
    fn only_the_wide_columns_of_a_table_that_does_not_fit_wrap() {
        assert_eq!(shared_wrap_width(&[100.0, 200.0, 300.0], 600.0, 150.0), None);
        // The two narrow columns keep 300 points. The two wide ones share the rest.
        assert_eq!(
            shared_wrap_width(&[100.0, 700.0, 200.0, 900.0], 1000.0, 150.0),
            Some(350.0)
        );
        // Below the smallest useful width the table scrolls sideways.
        assert_eq!(shared_wrap_width(&[400.0; 6], 500.0, 150.0), Some(150.0));
    }

    #[test]
    fn spare_width_is_shared_but_the_cells_of_a_row_stay_near_each_other() {
        let mut small = [100.0, 100.0];
        spread(&mut small, 700.0, 972.0);
        assert_eq!(small, [350.0, 350.0]);
        let mut usual = [300.0, 900.0];
        spread(&mut usual, 1600.0, 972.0);
        assert_eq!(usual, [400.0, 1200.0]);
        let mut very_wide = [500.0, 1500.0];
        spread(&mut very_wide, 4500.0, 1188.0);
        assert_eq!(very_wide, [800.0, 2400.0]);
        let mut too_wide = [900.0, 900.0];
        spread(&mut too_wide, 500.0, 972.0);
        assert_eq!(too_wide, [900.0, 900.0]);
    }
}
