//! Bottom chrome controls (Jump-to-live strip, status line) and upward scroll
//! intent detection for [`super::ConversationView`].

use std::sync::Arc;

use egui::{CornerRadius, FontId, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, pos2};
use horizon_conversation::StatusLine;

use crate::theme;
use crate::typeface::Weight;

use super::cache::{
    LayoutInputs, LayoutKeyParams, STYLE_FLAG_SINGLE_LINE_ELIDE, TAG_STATUS_LINE, hash_tagged_str, weight_style_bits,
};
use super::style::{self, ConversationMetrics};
use super::{CachedStatusGalley, exact_clicked, exact_hovered};

/// Label painted on the bottom control that returns to live tail-follow.
pub(super) const JUMP_TO_LIVE_LABEL: &str = "Jump to live";

/// Dedicated vertical strip height (at 100 % zoom) reserved for the
/// `Jump to live` control so it never overlaps the last visible transcript line.
pub(super) const JUMP_TO_LIVE_STRIP_HEIGHT: f32 = 36.0;

/// Return `true` when the pointer is over `scroll_rect` (in layer-local
/// coordinates, respecting canvas zoom transforms) and this frame carries a
/// fresh plain upward wheel or trackpad event.
pub(super) fn has_upward_scroll_over_rect(ui: &Ui, scroll_rect: Rect) -> bool {
    if !ui.rect_contains_pointer(scroll_rect) {
        return false;
    }
    ui.input(|input| {
        input.events.iter().any(|event| {
            matches!(
                event,
                egui::Event::MouseWheel { delta, modifiers, .. }
                    if delta.y > 0.0 && !modifiers.ctrl && !modifiers.command
            )
        })
    })
}

/// Paint the non-overlapping `Jump to live` strip and return `(clicked, pill_rect)`.
pub(super) fn paint_jump_to_live_strip(ui: &mut Ui, strip_rect: Rect, metrics: &ConversationMetrics) -> (bool, Rect) {
    ui.painter().rect_filled(strip_rect, 0.0, theme::PANEL_BG());
    ui.painter().line_segment(
        [
            pos2(strip_rect.min.x, strip_rect.min.y),
            pos2(strip_rect.max.x, strip_rect.min.y),
        ],
        Stroke::new(1.0, theme::alpha(theme::BORDER_SUBTLE(), 160)),
    );

    let font = FontId::proportional(12.0 * metrics.zoom);
    let galley = ui
        .painter()
        .layout_no_wrap(JUMP_TO_LIVE_LABEL.to_owned(), font, theme::FG());
    let arrow_w = 12.0 * metrics.zoom;
    let gap = 6.0 * metrics.zoom;
    let pad_x = 12.0 * metrics.zoom;
    let height = (28.0 * metrics.zoom).min((strip_rect.height() - 4.0).max(16.0));
    let width = pad_x * 2.0 + arrow_w + gap + galley.size().x;

    let rect = Rect::from_center_size(strip_rect.center(), Vec2::new(width, height));

    let response = ui
        .scope(|ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            ui.interact(rect, ui.scope_id().with("conv_jump_live"), Sense::click())
        })
        .inner;
    let radius = CornerRadius::same(style::scale_u8(height * 0.5, 1.0));
    let fill = if exact_hovered(&response, rect) {
        theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.28)
    } else {
        ConversationMetrics::jump_button_fill()
    };
    ui.painter().rect_filled(rect, radius, fill);
    ui.painter().rect_stroke(
        rect,
        radius,
        ConversationMetrics::jump_button_border(),
        StrokeKind::Inside,
    );

    let cx = rect.min.x + pad_x + arrow_w * 0.5;
    let cy = rect.center().y;
    let r = 3.2 * metrics.zoom;
    let stroke = Stroke::new((1.5 * metrics.zoom).max(1.0), theme::FG());
    ui.painter().line_segment([pos2(cx, cy - r), pos2(cx, cy + r)], stroke);
    ui.painter().line_segment([pos2(cx - r, cy), pos2(cx, cy + r)], stroke);
    ui.painter().line_segment([pos2(cx + r, cy), pos2(cx, cy + r)], stroke);

    ui.painter().galley(
        pos2(
            rect.min.x + pad_x + arrow_w + gap,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        theme::FG(),
    );

    (exact_clicked(&response, rect), rect)
}

pub(super) fn paint_status_line(
    ui: &mut Ui,
    status_rect: Rect,
    status: &StatusLine,
    atlas_epoch: u64,
    metrics: &ConversationMetrics,
    cached_status: &mut Option<CachedStatusGalley>,
) -> (usize, bool) {
    let max_w = (metrics.max_column_width + metrics.status_pad_x * 2.0).min(status_rect.width());
    let centered = Rect::from_min_size(
        pos2(status_rect.center().x - max_w * 0.5, status_rect.min.y),
        Vec2::new(max_w, status_rect.height()),
    );
    let inner = centered.shrink2(Vec2::new(metrics.status_pad_x, 0.0));
    if inner.width() <= 8.0 {
        return (0, false);
    }

    let mark_r = 4.5 * metrics.zoom;
    let mark_center = pos2(inner.min.x + mark_r + 1.0, inner.center().y);
    ui.painter().circle_stroke(
        mark_center,
        mark_r,
        Stroke::new((1.5 * metrics.zoom).max(1.0), theme::PALETTE_GREEN()),
    );
    ui.painter()
        .circle_filled(mark_center, (1.7 * metrics.zoom).max(1.0), theme::PALETTE_GREEN());

    let text_x = inner.min.x + mark_r * 2.0 + 10.0 * metrics.zoom;
    let text_clip = Rect::from_min_max(pos2(text_x, inner.min.y), inner.max);
    if text_clip.width() > 4.0 {
        let status_font = FontId::proportional(12.5 * metrics.zoom);
        let status_color = theme::FG_SOFT();
        let status_context = LayoutInputs::from_params(LayoutKeyParams {
            tag: TAG_STATUS_LINE,
            content_hash: 0,
            wrap_width: text_clip.width(),
            font: &status_font,
            line_height: 0.0,
            text_color: status_color,
            bg_color: egui::Color32::TRANSPARENT,
            theme: metrics.theme,
            zoom: metrics.zoom,
            pixels_per_point: ui.ctx().pixels_per_point(),
            indent: 0.0,
            marker_width: 0.0,
            style_flags: weight_style_bits(Weight::Regular) | STYLE_FLAG_SINGLE_LINE_ELIDE,
        });
        let galley = if let Some(cached) = cached_status.as_ref()
            && cached.inputs.same_layout_context(&status_context)
            && cached.atlas_epoch == atlas_epoch
            && cached.text == status.text
        {
            Arc::clone(&cached.galley)
        } else {
            let mut status_inputs = status_context;
            status_inputs.content_hash = hash_tagged_str(TAG_STATUS_LINE, &status.text);
            lookup_or_layout_status_galley(
                ui,
                &status.text,
                text_clip.width(),
                &status_font,
                status_color,
                status_inputs,
                atlas_epoch,
                cached_status,
            )
            .0
        };
        let rows = galley.rows.len();
        let elided = galley.elided;
        ui.painter().with_clip_rect(ui.clip_rect().intersect(text_clip)).galley(
            pos2(text_x, inner.center().y - galley.size().y * 0.5),
            galley,
            status_color,
        );
        return (rows, elided);
    }
    (0, false)
}

#[allow(clippy::too_many_arguments)]
pub fn lookup_or_layout_status_galley(
    ui: &Ui,
    text: &str,
    wrap_width: f32,
    font: &FontId,
    color: egui::Color32,
    inputs: LayoutInputs,
    atlas_epoch: u64,
    cached_status: &mut Option<CachedStatusGalley>,
) -> (Arc<egui::Galley>, bool) {
    if let Some(cached) = cached_status
        && cached.inputs == inputs
        && cached.atlas_epoch == atlas_epoch
        && cached.text == text
    {
        return (Arc::clone(&cached.galley), true);
    }
    let single_line: String = text
        .chars()
        .map(|ch| if ch == '\n' || ch == '\r' { ' ' } else { ch })
        .collect();
    let mut job = egui::text::LayoutJob::single_section(single_line, egui::TextFormat::simple(font.clone(), color));
    job.wrap = egui::text::TextWrapping {
        max_width: wrap_width,
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let galley = ui.painter().layout_job(job);
    *cached_status = Some(CachedStatusGalley {
        text: text.to_owned(),
        inputs,
        atlas_epoch,
        galley: Arc::clone(&galley),
    });
    (galley, false)
}
