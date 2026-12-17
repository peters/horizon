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
const JUMP_TO_LIVE_STRIP_HEIGHT: f32 = 36.0;
const MIN_JUMP_HEIGHT: f32 = 16.0;
const JUMP_FONT_SIZE: f32 = 12.0;
const MIN_JUMP_FONT_SIZE: f32 = 11.0;
pub(super) const JUMP_DIVIDER_WIDTH: f32 = 1.0;

const STATUS_FONT_SIZE: f32 = 12.5;
const MIN_COMPACT_FONT_SIZE: f32 = 11.0;

/// Classification of egui's frame scroll delta (`InputState::smooth_scroll_delta`)
/// over the conversation transcript viewport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TranscriptScrollIntent {
    /// No upward vertical scroll applies to the transcript this frame.
    None,
    /// Horizontal component dominates or equals vertical (`|x| >= |y|` with `y != 0`).
    /// The caller suppresses `smooth_scroll_delta.y` before the outer vertical
    /// `ScrollArea` finishes so sideways touchpad swipes do not drift vertically
    /// or release follow mode while nested horizontal areas still receive `x`.
    HorizontalDominant,
    /// Real upward vertical scroll (`delta.y > 0.0 && delta.y > delta.x.abs()`)
    /// that can move the transcript up or request an older page when no
    /// nested scroll area consumes the vertical delta.
    UpwardVertical,
    /// Real downward vertical scroll (`delta.y < 0.0 && delta.y.abs() > delta.x.abs()`)
    /// over the transcript viewport (cancels an active scroll animation without
    /// altering tail-follow release semantics).
    DownwardVertical,
}

/// Classify the scroll delta that egui will actually apply this frame over
/// `scroll_rect` (in layer-local coordinates, respecting canvas zoom transforms).
///
/// Decides directly from `ui.input(|input| input.smooth_scroll_delta())`, the
/// same quantity consumed by `egui::ScrollArea`, instead of re-interpreting raw
/// `Event::MouseWheel` events. In egui 0.37 (`InputState::begin_pass` and
/// `WheelState::on_wheel_event` / `after_events`), `smooth_scroll_delta` has
/// already applied:
/// - `MouseWheelUnit::Point` (direct when `InTouch` or `delta.length() < 8.0`,
///   eased otherwise), `MouseWheelUnit::Line` (`line_scroll_speed * delta`), and
///   `MouseWheelUnit::Page` (`viewport_rect.height() * delta`).
/// - `InputOptions::horizontal_scroll_modifier` (`Shift`): remaps `(dx, dy)` to
///   `(dx + dy, 0.0)` on Linux and Windows (macOS already emits horizontal
///   events when Shift is held), leaving `smooth_scroll_delta.y == 0.0`.
/// - `InputOptions::vertical_scroll_modifier` (`Alt`): remaps `(dx, dy)` to
///   `(0.0, dx + dy)`.
/// - `InputOptions::zoom_modifier` (`Ctrl` / `Cmd` / `Command`): routes the
///   delta to `zoom_factor_delta` and leaves `smooth_scroll_delta == Vec2::ZERO`.
/// - `Event::Touch`: tracked in `touch_states`, leaving `smooth_scroll_delta`
///   at `Vec2::ZERO` (`ConversationView` enables `SCROLL_BAR | MOUSE_WHEEL` and
///   not `DRAG`).
///
/// After visible blocks render, [`super::ConversationView`] also checks whether
/// a nested horizontal `ScrollArea` (code block or table) consumed the vertical
/// delta before the outer vertical `ScrollArea` runs, and cancels follow-mode
/// release when `smooth_scroll_delta().y <= 0.0`.
///
/// Input decision table (`modifier x axis dominance x unit x nested horizontal
/// area x can scroll up -> releases follow mode`):
///
/// | Modifier | Axis dominance | Unit | Pointer over nested horizontal area | Can scroll up | Releases follow |
/// |---|---|---|---|---|---|
/// | None | Vertical up (`y > 0, x = 0`) | Point | No | Yes | Yes |
/// | None | Vertical up (`y > 0, x = 0`) | Line | No | Yes | Yes |
/// | None | Vertical up (`y > 0, x = 0`) | Page | No | Yes | Yes |
/// | None | Vertical-dominant diagonal (`y > \|x\| > 0`) | Point | No | Yes | Yes |
/// | None | Horizontal-dominant diagonal (`\|x\| >= y > 0`) | Point | No | Yes | No |
/// | None | Pure horizontal (`x != 0, y = 0`) | Point | No | Yes | No |
/// | None | Vertical down (`y < 0, x = 0`) | Point / Line | No | Yes | No |
/// | Shift | Remapped to horizontal (`smooth.y = 0`) | Line / Point | No | Yes | No |
/// | Shift | Remapped to horizontal (`smooth.y = 0`) | Line / Point | Yes (can scroll sideways) | Yes | No |
/// | Alt | Remapped to vertical up (`smooth.y > 0, x = 0`) | Line / Point | No | Yes | Yes |
/// | Ctrl / Cmd | Zoom (`smooth = (0, 0)`) | Line / Point | No | Yes | No |
/// | Touch | `Event::Touch` (`smooth = (0, 0)`) | N/A | No | Yes | No |
/// | None | Vertical up (`y > 0, x = 0`) | Point | Yes (nested does not consume `y`) | Yes | Yes |
/// | None | Vertical up (`y > 0, x = 0`) | Point | Yes (nested consumes event) | Yes | No |
/// | None | Horizontal-dominant diagonal (`\|x\| >= y > 0`) | Point | Yes (can scroll sideways) | Yes | No |
/// | None | Pure horizontal (`x != 0, y = 0`) | Point | Yes (can scroll sideways) | Yes | No |
/// | None | Vertical up (`y > 0, x = 0`) | Point / Line / Page | No | No (complete content fits) | No |
/// | None | Vertical up (`y > 0, x = 0`) | Point / Line / Page | No | Older history still available | Yes |
/// | None | Vertical up (`y > 0, x = 0`) | Point / Line | No | No (already at top) | No |
pub(super) fn classify_transcript_scroll_intent(
    ui: &Ui,
    scroll_rect: Rect,
    excluded_rect: Option<Rect>,
    can_scroll_up: bool,
) -> TranscriptScrollIntent {
    if !ui.rect_contains_pointer(scroll_rect) || excluded_rect.is_some_and(|rect| ui.rect_contains_pointer(rect)) {
        return TranscriptScrollIntent::None;
    }
    let delta = ui.input(egui::InputState::smooth_scroll_delta);
    if delta.y == 0.0 {
        return TranscriptScrollIntent::None;
    }
    if delta.x.abs() >= delta.y.abs() {
        return TranscriptScrollIntent::HorizontalDominant;
    }
    if delta.y > 0.0 {
        if can_scroll_up {
            TranscriptScrollIntent::UpwardVertical
        } else {
            TranscriptScrollIntent::None
        }
    } else {
        TranscriptScrollIntent::DownwardVertical
    }
}

/// Page steps and rendering must agree about the space for a result.
/// Leave at least a point above and below the smallest button.
pub(super) fn jump_strip_height(viewport: f32, zoom: f32) -> f32 {
    let strip = (JUMP_TO_LIVE_STRIP_HEIGHT * zoom).min(viewport * 0.35);
    if strip >= MIN_JUMP_HEIGHT + 2.0 { strip } else { 0.0 }
}

/// Keep normal text where possible, then fit the largest half-point step
/// with a pixel on each side for snapping the origin and drawing the border.
fn jump_scale(ui: &Ui, height: f32, zoom: f32) -> Option<f32> {
    let ppp = ui.ctx().pixels_per_point();
    let room = (height * ppp).floor() - 2.0;
    ui.fonts_mut(|fonts| {
        let mut fits = |size| (fonts.row_height(&FontId::proportional(size)) * ppp).round() <= room;
        let normal = JUMP_FONT_SIZE * zoom;
        if fits(normal) {
            return Some(zoom);
        }
        let mut low = MIN_JUMP_FONT_SIZE;
        if normal < low || !fits(low) {
            return None;
        }
        let mut high = (normal * 2.0).ceil() * 0.5;
        while high - low > 0.5 {
            let mid = (low + high).floor() * 0.5;
            if fits(mid) {
                low = mid;
            } else {
                high = mid;
            }
        }
        Some(low / JUMP_FONT_SIZE)
    })
}

/// Paint the non-overlapping `Jump to live` strip and return `(clicked, pill_rect)`.
pub(super) fn paint_jump_to_live_strip(
    ui: &mut Ui,
    strip_rect: Rect,
    metrics: &ConversationMetrics,
) -> Option<(bool, Rect)> {
    ui.painter().rect_filled(strip_rect, 0.0, theme::PANEL_BG());
    ui.painter().line_segment(
        [
            pos2(strip_rect.min.x, strip_rect.min.y),
            pos2(strip_rect.max.x, strip_rect.min.y),
        ],
        Stroke::new(JUMP_DIVIDER_WIDTH, theme::alpha(theme::BORDER_SUBTLE(), 160)),
    );

    let height = (28.0 * metrics.zoom).min((strip_rect.height() - 4.0).max(MIN_JUMP_HEIGHT));
    let scale = jump_scale(ui, height, metrics.zoom)?;
    let font = FontId::proportional(JUMP_FONT_SIZE * scale);
    let galley = ui
        .painter()
        .layout_no_wrap(JUMP_TO_LIVE_LABEL.to_owned(), font, theme::FG());
    let arrow_w = 12.0 * scale;
    let gap = 6.0 * scale;
    let pad_x = 12.0 * scale;
    let width = pad_x * 2.0 + arrow_w + gap + galley.size().x;

    let center_x = match metrics.wide {
        Some(wide) => strip_rect.min.x + wide.column_left + wide.column_width * 0.5,
        None => strip_rect.center().x,
    };
    let rect = Rect::from_center_size(pos2(center_x, strip_rect.center().y), Vec2::new(width, height));

    if !strip_rect.contains_rect(rect) {
        return None;
    }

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
    let r = 3.2 * scale;
    let stroke = Stroke::new((1.5 * scale).max(1.0), theme::FG());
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

    Some((exact_clicked(&response, rect), rect))
}

/// After reserving the draft and controls, a short panel may have less
/// than one line left for the status. Keep the rest of the panel at full size.
fn status_scale(ui: &Ui, height: f32, metrics: &ConversationMetrics) -> Option<f32> {
    if height >= metrics.status_height {
        return Some(metrics.zoom);
    }

    // One pixel on either side leaves room to snap the text origin. Use
    // font metrics so a changing activity label never changes the scale.
    let ppp = ui.ctx().pixels_per_point();
    let room = (height * ppp).floor() - 2.0;
    ui.fonts_mut(|fonts| {
        let mut fits = |size| (fonts.row_height(&FontId::proportional(size)) * ppp).round() <= room;
        let normal = STATUS_FONT_SIZE * metrics.zoom;
        if fits(normal) {
            return Some(metrics.zoom);
        }
        // Keep the largest half-point step that fits. Below the hint size
        // there is no legible line, and the composer owns the remaining space.
        let mut low = MIN_COMPACT_FONT_SIZE;
        if !fits(low) {
            return None;
        }
        let mut high = (normal * 2.0).ceil() * 0.5;
        while high - low > 0.5 {
            let mid = (low + high).floor() * 0.5;
            if fits(mid) {
                low = mid;
            } else {
                high = mid;
            }
        }
        Some(low / STATUS_FONT_SIZE)
    })
}

pub(super) fn paint_status_line(
    ui: &mut Ui,
    status_rect: Rect,
    status: &StatusLine,
    atlas_epoch: u64,
    metrics: &ConversationMetrics,
    cached_status: &mut Option<CachedStatusGalley>,
) -> (usize, bool, Option<Rect>) {
    let Some(zoom) = status_scale(ui, status_rect.height(), metrics) else {
        return (0, false, None);
    };
    let inner = if let Some(wide) = metrics.wide {
        Rect::from_min_size(
            pos2(status_rect.min.x + wide.column_left, status_rect.min.y),
            Vec2::new(wide.column_width, status_rect.height()),
        )
        .intersect(status_rect)
    } else {
        let pad_x = metrics.status_pad_x * (zoom / metrics.zoom);
        let max_w = (metrics.max_column_width + pad_x * 2.0).min(status_rect.width());
        let centered = Rect::from_min_size(
            pos2(status_rect.center().x - max_w * 0.5, status_rect.min.y),
            Vec2::new(max_w, status_rect.height()),
        );
        centered.shrink2(Vec2::new(pad_x, 0.0))
    };
    if inner.width() <= 8.0 {
        return (0, false, None);
    }

    let mark_r = 4.5 * zoom;
    let mark_center = pos2(inner.min.x + mark_r + 1.0, inner.center().y);
    if status.is_active_work() {
        ui.painter().circle_stroke(
            mark_center,
            mark_r,
            Stroke::new((1.5 * zoom).max(1.0), theme::PALETTE_GREEN()),
        );
        ui.painter()
            .circle_filled(mark_center, (1.7 * zoom).max(1.0), theme::PALETTE_GREEN());
    } else {
        ui.painter()
            .circle_filled(mark_center, (3.5 * zoom).max(1.0), theme::FG_DIM());
    }

    let text_x = inner.min.x + mark_r * 2.0 + 10.0 * zoom;
    let text_clip = Rect::from_min_max(pos2(text_x, inner.min.y), inner.max);
    if text_clip.width() > 4.0 {
        let status_font = FontId::proportional(STATUS_FONT_SIZE * zoom);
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
            zoom,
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
        return (rows, elided, Some(inner));
    }
    (0, false, Some(inner))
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
