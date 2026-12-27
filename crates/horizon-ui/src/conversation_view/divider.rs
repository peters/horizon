//! The lines across the column that mark a program notice, a clear, or a cleared screen.

use egui::epaint::shape_transform::adjust_colors;
use egui::layers::ShapeIdx;
use egui::text::LayoutJob;
use egui::{Align, Color32, FontId, Rect, Sense, Shape, Stroke, Ui, Vec2, pos2};
use horizon_conversation::{Block, BlockBody};

use crate::theme;
use crate::typeface::{self, Weight};

use super::blocks::BlockRenderCtx;
use super::find::{HorizontalReveal, paint_galley_with_find};
use super::style::{ConversationMetrics, muted_text};

/// The second row of the clear line.
pub(super) const CLEAR_DETAIL: &str = "The agent no longer sees the messages above";

#[derive(Clone, Copy)]
struct RuleStyle {
    gap: f32,
    stroke: Stroke,
}

impl RuleStyle {
    fn quiet(zoom: f32) -> Self {
        Self {
            gap: 10.0 * zoom,
            stroke: Stroke::new((1.0 * zoom).max(0.75), ConversationMetrics::quote_bar_color()),
        }
    }

    fn clear(zoom: f32) -> Self {
        Self {
            gap: 12.0 * zoom,
            stroke: Stroke::new((2.0 * zoom).max(1.5), theme::ACCENT()),
        }
    }
}

fn quiet_font(zoom: f32) -> FontId {
    FontId::proportional((11.5 * zoom).max(8.5))
}

fn clear_font(zoom: f32) -> FontId {
    FontId::proportional((13.0 * zoom).max(9.0))
}

/// The minimum height of the row that holds the label and its rules.
fn label_row_height(metrics: &ConversationMetrics) -> f32 {
    (metrics.body_line_height + 6.0 * metrics.zoom).max(20.0 * metrics.zoom)
}

/// The minimum height of the second row of a clear line.
fn detail_row_height(metrics: &ConversationMetrics) -> f32 {
    18.0 * metrics.zoom
}

/// The initial estimate and the minimum height of a divider with a short label.
pub(super) fn divider_min_height(body: &BlockBody, metrics: &ConversationMetrics) -> f32 {
    if body.is_clear_divider() {
        label_row_height(metrics) + detail_row_height(metrics)
    } else {
        label_row_height(metrics)
    }
}

/// Index of the newest clear line. The agent does not see the blocks before it.
pub(super) fn newest_clear_index(blocks: &[Block]) -> Option<usize> {
    blocks.iter().rposition(|block| block.body.is_clear_divider())
}

/// The place of the next shape in the layer of `ui`, for [`dim_shapes_since`].
pub(super) fn next_shape(ui: &Ui) -> ShapeIdx {
    ui.ctx()
        .graphics_mut(|graphics| graphics.entry(ui.layer_id()).next_idx())
}

/// Dim the shapes that a block above the clear line painted from `first`.
///
/// `Ui::multiply_opacity` copies the mesh of each text on each frame, because the
/// layout cache shares it. The opacity of a text shape needs no copy.
pub(super) fn dim_shapes_since(ui: &Ui, first: ShapeIdx, opacity: f32) {
    ui.ctx().graphics_mut(|graphics| {
        let shapes = graphics.entry(ui.layer_id());
        for index in first.0..shapes.next_idx().0 {
            shapes.mutate_shape(ShapeIdx(index), |clipped| dim_shape(&mut clipped.shape, opacity));
        }
    });
}

fn dim_shape(shape: &mut Shape, opacity: f32) {
    match shape {
        Shape::Text(text) => {
            text.opacity_factor *= opacity;
            text.underline.color = text.underline.color.gamma_multiply(opacity);
        }
        Shape::Vec(shapes) => {
            for shape in shapes {
                dim_shape(shape, opacity);
            }
        }
        other => adjust_colors(other, move |color| {
            if *color != Color32::PLACEHOLDER {
                *color = color.gamma_multiply(opacity);
            }
        }),
    }
}

fn paint_rules(ui: &Ui, row: Rect, label_rect: Rect, style: RuleStyle) {
    let y = row.center().y;
    let left_end = (label_rect.left() - style.gap).max(row.min.x);
    if left_end > row.min.x + 2.0 {
        ui.painter()
            .line_segment([pos2(row.min.x, y), pos2(left_end, y)], style.stroke);
    }
    let right_start = (label_rect.right() + style.gap).min(row.max.x);
    if row.max.x > right_start + 2.0 {
        ui.painter()
            .line_segment([pos2(right_start, y), pos2(row.max.x, y)], style.stroke);
    }
}

/// Paint in the existing gap. This is outside the document, so it cannot
/// become a search hit or the session floor of a real /clear.
pub(super) fn paint_screen_break(ui: &Ui, rect: Rect, metrics: &ConversationMetrics) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let color = theme::FG_SOFT();
    let label = ui
        .painter()
        .layout_no_wrap("Screen cleared".into(), quiet_font(metrics.zoom), color);
    if label.size().x <= rect.width() && label.size().y <= rect.height() {
        let label_rect = Rect::from_center_size(rect.center(), label.size());
        paint_rules(ui, rect, label_rect, RuleStyle::quiet(metrics.zoom));
        ui.painter().galley(label_rect.min, label, color);
    } else {
        ui.painter().hline(
            rect.x_range(),
            rect.center().y,
            Stroke::new(1.0, ConversationMetrics::quote_bar_color()),
        );
    }
}

/// A thin line with a quiet label, for a notice of the program.
pub(super) fn render_divider(ui: &mut Ui, label: &str, ctx: &mut BlockRenderCtx<'_, '_, '_>) {
    let zoom = ctx.metrics.zoom;
    let color = theme::FG_SOFT();
    let format = egui::TextFormat {
        font_id: quiet_font(zoom),
        color,
        ..Default::default()
    };
    render_label_row(ui, label, format, RuleStyle::quiet(zoom), ctx);
}

/// The line of a real `/clear`: the label in the accent color, and what it means below it.
pub(super) fn render_clear_line(ui: &mut Ui, label: &str, ctx: &mut BlockRenderCtx<'_, '_, '_>) {
    let zoom = ctx.metrics.zoom;
    let format = typeface::format(&clear_font(zoom), theme::ACCENT(), Weight::Semibold);
    render_label_row(ui, label, format, RuleStyle::clear(zoom), ctx);

    let color = muted_text(theme::current_theme());
    let width = ctx.column_width;
    let detail = ctx
        .pool
        .next_or_layout(ui, || (detail_job(width, zoom, color), Vec::new()));
    let height = detail_row_height(ctx.metrics).max(detail.galley.size().y);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    if ui.is_rect_visible(rect) {
        // A centered galley has its origin at its middle.
        ui.painter().galley(rect.center_top(), detail.galley, color);
    }
}

fn detail_job(width: f32, zoom: f32, color: Color32) -> LayoutJob {
    let mut job = LayoutJob::simple(CLEAR_DETAIL.to_owned(), quiet_font(zoom), color, width.max(40.0));
    job.halign = Align::Center;
    job
}

fn render_label_row(
    ui: &mut Ui,
    label: &str,
    format: egui::TextFormat,
    rules: RuleStyle,
    ctx: &mut BlockRenderCtx<'_, '_, '_>,
) {
    let color = format.color;
    let max_label_width = (ctx.column_width - rules.gap * 2.0 - 24.0 * ctx.metrics.zoom).max(40.0);
    let cached = ctx.pool.next_or_layout(ui, || {
        let mut job = LayoutJob::default();
        job.wrap.max_width = max_label_width;
        job.append(label, 0.0, format);
        (job, Vec::new())
    });
    let height = label_row_height(ctx.metrics).max(cached.galley.size().y);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ctx.column_width, height), Sense::hover());
    let label_rect = Rect::from_center_size(rect.center(), cached.galley.size());
    paint_rules(ui, rect, label_rect, rules);
    // Count even a clipped label. A painted count of zero would hide the worker's match.
    paint_galley_with_find(
        ui,
        &cached.galley,
        horizon_core::FindRole::DIVIDER_LABEL,
        HorizontalReveal::None,
        ctx.find.as_deref_mut(),
        |ui| {
            if ui.is_rect_visible(label_rect) {
                ui.painter().galley(label_rect.min, cached.galley.clone(), color);
            }
            (label_rect, ())
        },
    );
}
