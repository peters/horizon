use egui::{CornerRadius, Pos2, Rect, StrokeKind, Vec2};

use crate::theme;

use super::layout::{SCROLLBAR_MIN_TRACK_HEIGHT, f32_to_usize, quantize_visible_rows, usize_to_f32};

const SCROLLBAR_MIN_THUMB_HEIGHT: f32 = 18.0;

pub(super) fn render_scrollbar(
    ui: &egui::Ui,
    rect: Rect,
    scrollback: usize,
    visible_rows: usize,
    scrollback_limit: usize,
    highlighted: bool,
) {
    if rect.height() < SCROLLBAR_MIN_TRACK_HEIGHT {
        return;
    }

    let painter = ui.painter_at(rect.expand2(Vec2::new(2.0, 0.0)));
    let track_fill = if highlighted {
        theme::alpha(theme::PANEL_BG_ALT(), 220)
    } else {
        theme::alpha(theme::PANEL_BG_ALT(), 170)
    };
    painter.rect_filled(rect, CornerRadius::same(u8::MAX), track_fill);
    painter.rect_stroke(
        rect,
        CornerRadius::same(u8::MAX),
        egui::Stroke::new(1.0_f32, theme::alpha(theme::BORDER_SUBTLE(), 180)),
        StrokeKind::Outside,
    );

    let thumb_height = scrollbar_thumb_height(rect.height(), quantize_visible_rows(visible_rows), scrollback_limit);
    let thumb_rect = scrollbar_thumb_rect(rect, thumb_height, scrollback, scrollback_limit);
    painter.rect_filled(
        thumb_rect,
        CornerRadius::same(u8::MAX),
        if scrollback > 0 || highlighted {
            theme::alpha(theme::ACCENT(), 210)
        } else {
            theme::alpha(theme::FG_DIM(), 140)
        },
    );
}

pub(super) fn scrollbar_thumb_height(track_height: f32, visible_rows: u16, scrollback_limit: usize) -> f32 {
    if track_height <= SCROLLBAR_MIN_THUMB_HEIGHT {
        return track_height.max(0.0);
    }

    let visible_rows = f32::from(visible_rows.max(1));
    let total_rows = visible_rows + usize_to_f32(scrollback_limit.max(1));
    (track_height * (visible_rows / total_rows)).clamp(SCROLLBAR_MIN_THUMB_HEIGHT, track_height)
}

fn scrollbar_thumb_rect(track_rect: Rect, thumb_height: f32, scrollback: usize, scrollback_limit: usize) -> Rect {
    let max_scrollback = usize_to_f32(scrollback_limit.max(1));
    let scroll_ratio = (usize_to_f32(scrollback).min(max_scrollback) / max_scrollback).clamp(0.0, 1.0);
    let travel = (track_rect.height() - thumb_height).max(0.0);
    let thumb_top = track_rect.max.y - thumb_height - (travel * scroll_ratio);

    Rect::from_min_size(
        Pos2::new(track_rect.min.x + 1.0, thumb_top),
        Vec2::new((track_rect.width() - 2.0).max(4.0), thumb_height),
    )
}

pub(super) fn scrollbar_pointer_to_scrollback(
    pointer_position: Pos2,
    track_rect: Rect,
    thumb_height: f32,
    scrollback_limit: usize,
) -> usize {
    let clamped_y = pointer_position.y.clamp(track_rect.min.y, track_rect.max.y);
    let travel = (track_rect.height() - thumb_height).max(1.0);
    let relative = (track_rect.max.y - thumb_height - clamped_y).clamp(0.0, travel);
    let ratio = (relative / travel).clamp(0.0, 1.0);
    f32_to_usize((ratio * usize_to_f32(scrollback_limit.max(1))).round())
}

pub(super) fn render_horizontal_scrollbar(
    ui: &egui::Ui,
    rect: Rect,
    col0: u16,
    visible_cols: u16,
    max_col0: u16,
    highlighted: bool,
) {
    if max_col0 == 0 || rect.width() < SCROLLBAR_MIN_TRACK_HEIGHT {
        return;
    }

    let painter = ui.painter_at(rect.expand2(Vec2::new(0.0, 2.0)));
    let track_fill = if highlighted {
        theme::alpha(theme::PANEL_BG_ALT(), 220)
    } else {
        theme::alpha(theme::PANEL_BG_ALT(), 170)
    };
    painter.rect_filled(rect, CornerRadius::same(u8::MAX), track_fill);
    painter.rect_stroke(
        rect,
        CornerRadius::same(u8::MAX),
        egui::Stroke::new(1.0_f32, theme::alpha(theme::BORDER_SUBTLE(), 180)),
        StrokeKind::Outside,
    );

    let thumb_width = horizontal_scrollbar_thumb_width(rect.width(), visible_cols, max_col0);
    let thumb_rect = horizontal_scrollbar_thumb_rect(rect, thumb_width, col0, max_col0);
    painter.rect_filled(
        thumb_rect,
        CornerRadius::same(u8::MAX),
        if col0 > 0 || highlighted {
            theme::alpha(theme::ACCENT(), 210)
        } else {
            theme::alpha(theme::FG_DIM(), 140)
        },
    );
}

pub(super) fn horizontal_scrollbar_thumb_width(track_width: f32, visible_cols: u16, max_col0: u16) -> f32 {
    if track_width <= SCROLLBAR_MIN_THUMB_HEIGHT {
        return track_width.max(0.0);
    }

    let visible = f32::from(visible_cols.max(1));
    let total = visible + f32::from(max_col0.max(1));
    (track_width * (visible / total)).clamp(SCROLLBAR_MIN_THUMB_HEIGHT, track_width)
}

fn horizontal_scrollbar_thumb_rect(track_rect: Rect, thumb_width: f32, col0: u16, max_col0: u16) -> Rect {
    let max_offset = f32::from(max_col0.max(1));
    let scroll_ratio = (f32::from(col0.min(max_col0)) / max_offset).clamp(0.0, 1.0);
    let travel = (track_rect.width() - thumb_width).max(0.0);
    let thumb_left = track_rect.min.x + (travel * scroll_ratio);

    Rect::from_min_size(
        Pos2::new(thumb_left, track_rect.min.y + 1.0),
        Vec2::new(thumb_width, (track_rect.height() - 2.0).max(4.0)),
    )
}

pub(super) fn horizontal_scrollbar_pointer_to_col0(
    pointer_position: Pos2,
    track_rect: Rect,
    thumb_width: f32,
    max_col0: u16,
) -> u16 {
    if max_col0 == 0 {
        return 0;
    }
    let clamped_x = pointer_position.x.clamp(track_rect.min.x, track_rect.max.x);
    let travel = (track_rect.width() - thumb_width).max(1.0);
    let relative = (clamped_x - track_rect.min.x - (thumb_width * 0.5)).clamp(0.0, travel);
    let ratio = (relative / travel).clamp(0.0, 1.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let offset = (ratio * f32::from(max_col0)).round() as u16;
    offset.min(max_col0)
}

#[cfg(test)]
mod tests {
    use super::{
        horizontal_scrollbar_pointer_to_col0, horizontal_scrollbar_thumb_width, scrollbar_pointer_to_scrollback,
        scrollbar_thumb_height, scrollbar_thumb_rect, usize_to_f32,
    };
    use egui::{Pos2, Rect, Vec2};

    #[test]
    fn thumb_height_stays_within_track_bounds() {
        assert!((scrollbar_thumb_height(12.0, 50, 0) - 12.0).abs() <= f32::EPSILON);

        let thumb_height = scrollbar_thumb_height(120.0, 24, 240);

        assert!(thumb_height >= 18.0);
        assert!(thumb_height <= 120.0);
    }

    #[test]
    fn pointer_position_maps_to_expected_scrollback_extremes() {
        let track_rect = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(12.0, 100.0));
        let thumb_height = 20.0;

        assert_eq!(
            scrollbar_pointer_to_scrollback(Pos2::new(16.0, track_rect.max.y), track_rect, thumb_height, 200),
            0
        );
        assert_eq!(
            scrollbar_pointer_to_scrollback(Pos2::new(16.0, track_rect.min.y), track_rect, thumb_height, 200),
            200
        );
    }

    #[test]
    fn horizontal_scrollbar_thumb_and_pointer_map_cleanly() {
        let track_rect = Rect::from_min_size(Pos2::new(10.0, 200.0), Vec2::new(200.0, 10.0));
        let thumb_width = horizontal_scrollbar_thumb_width(track_rect.width(), 74, 46);
        assert!(thumb_width >= 18.0 && thumb_width <= track_rect.width());

        assert_eq!(
            horizontal_scrollbar_pointer_to_col0(Pos2::new(track_rect.min.x, 205.0), track_rect, thumb_width, 46),
            0
        );
        assert_eq!(
            horizontal_scrollbar_pointer_to_col0(Pos2::new(track_rect.max.x, 205.0), track_rect, thumb_width, 46),
            46
        );
        assert_eq!(
            horizontal_scrollbar_pointer_to_col0(Pos2::new(track_rect.center().x, 205.0), track_rect, thumb_width, 46),
            23
        );
    }

    #[test]
    fn vertical_scrollbar_thumb_size_and_position_over_combined_range() {
        let track_rect = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(12.0, 200.0));
        for history in [0_usize, 15, 10_000] {
            for visible_rows in [1_u16, 12, 29, 30, 31] {
                let grid_rows = visible_rows.max(30);
                let max_row0 = grid_rows - visible_rows;
                let limit = history + usize::from(max_row0);
                let thumb_h = scrollbar_thumb_height(track_rect.height(), visible_rows, limit);
                assert!(
                    thumb_h >= 18.0 && thumb_h <= track_rect.height(),
                    "thumb height out of bounds for history={history} vis={visible_rows}"
                );
                if limit > 0 {
                    let expected = (track_rect.height()
                        * (f32::from(visible_rows) / (f32::from(visible_rows) + usize_to_f32(limit))))
                    .clamp(18.0, track_rect.height());
                    assert!(
                        (thumb_h - expected).abs() <= 0.1,
                        "thumb height mismatch for history={history} vis={visible_rows}: got {thumb_h} expected {expected}"
                    );
                }

                let bottom = scrollbar_thumb_rect(track_rect, thumb_h, 0, limit);
                let top = scrollbar_thumb_rect(track_rect, thumb_h, limit, limit);
                assert!((bottom.max.y - track_rect.max.y).abs() <= 1e-3);
                if limit > 0 {
                    assert!((top.min.y - track_rect.min.y).abs() <= 1e-3);
                    let boundary = scrollbar_thumb_rect(track_rect, thumb_h, usize::from(max_row0), limit);
                    assert!(boundary.min.y >= top.min.y - 1e-3 && boundary.max.y <= bottom.max.y + 1e-3);
                    // Pointer extremes map to 0 (bottom) and limit (top).
                    assert_eq!(
                        scrollbar_pointer_to_scrollback(Pos2::new(16.0, track_rect.max.y), track_rect, thumb_h, limit),
                        0
                    );
                    assert_eq!(
                        scrollbar_pointer_to_scrollback(Pos2::new(16.0, track_rect.min.y), track_rect, thumb_h, limit),
                        limit
                    );
                }
            }
        }
    }
}
