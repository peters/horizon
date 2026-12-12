//! Conversation table renderer with header styling, computed column widths, and horizontal scroll.

use egui::scroll_area::ScrollSource;
use egui::{Rect, ScrollArea, Sense, Stroke, Ui, Vec2, pos2};
use horizon_conversation::{BlockId, Inline};

use crate::theme;
use crate::typeface::Weight;

use super::ConversationAction;
use super::find::{FindPaint, HorizontalReveal};
use super::inline::{GalleyPool, build_inlines_job, paint_selectable_galley_with_find_reveal};
use super::style::{ConversationMetrics, MAX_RENDER_TABLE_COLUMNS, muted_text};

const MIN_COLUMN_WIDTH: f32 = 56.0;
const MAX_COLUMN_WIDTH: f32 = 320.0;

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

    let head_font = egui::FontId::proportional(0.72 * metrics.body_size);
    let head_line_height = head_font.size * 1.4;
    let font = metrics.table_font();
    let line_height = metrics.table_text_size * 1.4;
    let pad_x = metrics.table_cell_pad_x;
    let pad_y = metrics.table_cell_pad_y;
    let min_col = MIN_COLUMN_WIDTH * metrics.zoom;
    let max_col = MAX_COLUMN_WIDTH * metrics.zoom;

    let (head_galleys, body_galleys) = shape_table_galleys(
        ui,
        head,
        rows,
        col_count,
        &head_font,
        head_line_height,
        &font,
        line_height,
        max_col - pad_x * 2.0,
        metrics,
        pool,
    );

    let col_widths = compute_column_widths(
        &head_galleys,
        &body_galleys,
        col_count,
        available_width,
        pad_x,
        min_col,
        max_col,
    );
    let table_width: f32 = col_widths.iter().sum();

    let inner_width = available_width.max(min_col);
    ui.vertical(|ui| {
        ui.set_width(inner_width);
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        ScrollArea::horizontal()
            .id_salt(("conv_table_scroll", block_id.line(), node_index))
            .scroll_source(ScrollSource::SCROLL_BAR | ScrollSource::MOUSE_WHEEL)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;

                if !head.is_empty() {
                    let head_height = row_height(&head_galleys, pad_y, head_line_height);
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
    });
}

#[allow(clippy::too_many_arguments)]
fn shape_table_galleys(
    ui: &Ui,
    head: &[Vec<Inline>],
    rows: &[Vec<Vec<Inline>>],
    col_count: usize,
    head_font: &egui::FontId,
    head_line_height: f32,
    font: &egui::FontId,
    line_height: f32,
    cell_max_w: f32,
    metrics: &ConversationMetrics,
    pool: &mut GalleyPool<'_>,
) -> (
    Vec<super::cache::CachedTextGalley>,
    Vec<Vec<super::cache::CachedTextGalley>>,
) {
    let head_color = muted_text(metrics.theme);
    let mut head_galleys = Vec::with_capacity(col_count);
    for col in 0..col_count {
        let cell = head.get(col).map_or(&[][..], Vec::as_slice);
        let cached = pool.next_or_layout(ui, || {
            build_inlines_job(
                cell,
                head_font,
                head_color,
                Weight::Semibold,
                head_line_height,
                cell_max_w,
                metrics,
            )
        });
        head_galleys.push(cached);
    }

    let mut body_galleys = Vec::with_capacity(rows.len());
    for row in rows {
        let mut row_galleys = Vec::with_capacity(col_count);
        for col in 0..col_count {
            let cell = row.get(col).map_or(&[][..], Vec::as_slice);
            let (cell_color, cell_weight) = if col == 0 {
                (theme::FG(), Weight::Medium)
            } else {
                (theme::FG_SOFT(), Weight::Regular)
            };
            let cached = pool.next_or_layout(ui, || {
                build_inlines_job(cell, font, cell_color, cell_weight, line_height, cell_max_w, metrics)
            });
            row_galleys.push(cached);
        }
        body_galleys.push(row_galleys);
    }

    (head_galleys, body_galleys)
}

fn compute_column_widths(
    head_galleys: &[super::cache::CachedTextGalley],
    body_galleys: &[Vec<super::cache::CachedTextGalley>],
    col_count: usize,
    available_width: f32,
    pad_x: f32,
    min_col: f32,
    max_col: f32,
) -> Vec<f32> {
    let mut col_widths = vec![min_col; col_count];
    for (col, cached) in head_galleys.iter().enumerate() {
        let natural = (cached.galley.size().x + pad_x * 2.0).clamp(min_col, max_col);
        col_widths[col] = col_widths[col].max(natural);
    }
    for row in body_galleys {
        for (col, cached) in row.iter().enumerate() {
            let natural = (cached.galley.size().x + pad_x * 2.0).clamp(min_col, max_col);
            col_widths[col] = col_widths[col].max(natural);
        }
    }

    let inner_available = available_width.max(min_col);
    let natural_total: f32 = col_widths.iter().sum();
    if natural_total > 0.0 && natural_total < inner_available {
        let scale = inner_available / natural_total;
        for width in &mut col_widths {
            *width *= scale;
        }
    }
    col_widths
}

fn row_height(cells: &[super::cache::CachedTextGalley], pad_y: f32, min_line: f32) -> f32 {
    let content_h = cells.iter().map(|cell| cell.galley.size().y).fold(min_line, f32::max);
    content_h + pad_y * 2.0
}

#[allow(clippy::too_many_arguments)]
fn paint_table_row(
    ui: &mut Ui,
    row_rect: Rect,
    col_widths: &[f32],
    cells: &[super::cache::CachedTextGalley],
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
