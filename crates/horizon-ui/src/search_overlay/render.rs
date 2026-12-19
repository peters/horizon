use egui::{
    Align, Color32, CornerRadius, Id, Layout, Margin, Painter, Pos2, Rect, Sense, Stroke, StrokeKind, UiBuilder, Vec2,
};

use crate::app::util::usize_to_f32;
use crate::badge::{BadgeStyle, paint_badge};
use crate::text::truncate_chars;
use crate::theme;

use super::{BADGE_FONT, DETAIL_FONT, LABEL_FONT, ROW_HEIGHT, SECTION_HEADER_HEIGHT};

const TOOLBAR_INPUT_MARGIN: Margin = Margin::symmetric(42, 9);
const FIND_COUNT_RIGHT_PADDING: f32 = 12.0;

pub(super) fn toolbar_search_text_edit<'a>(
    query: &'a mut String,
    id: Id,
    count_label: Option<&str>,
) -> egui::TextEdit<'a> {
    let margin = match count_label {
        Some(label) => {
            let extra = label.len().saturating_mul(7).saturating_add(24).min(112);
            let right = i8::try_from(extra).unwrap_or(112).max(TOOLBAR_INPUT_MARGIN.right);
            Margin {
                right,
                ..TOOLBAR_INPUT_MARGIN
            }
        }
        None => TOOLBAR_INPUT_MARGIN,
    };
    egui::TextEdit::singleline(query)
        .id(id)
        .frame(egui::Frame::NONE.inner_margin(margin))
        .font(egui::FontId::monospace(13.0))
        .text_color(theme::FG())
        .align(egui::Align2::LEFT_CENTER)
        .hint_text(
            egui::RichText::new("Search across all terminals...")
                .color(theme::FG_DIM())
                .size(12.5),
        )
}

pub(super) fn paint_toolbar_find_count(ui: &egui::Ui, rect: Rect, label: &str) {
    ui.painter_at(rect).text(
        Pos2::new(rect.max.x - FIND_COUNT_RIGHT_PADDING, rect.center().y),
        egui::Align2::RIGHT_CENTER,
        label,
        DETAIL_FONT,
        theme::FG_SOFT(),
    );
}

pub(super) fn paint_toolbar_search_input(ui: &egui::Ui, rect: Rect, focused: bool, hovered: bool, has_query: bool) {
    let painter = ui.painter();
    let glow_alpha = if focused {
        34
    } else if hovered {
        20
    } else {
        10
    };
    let shell_fill = theme::blend(
        theme::PANEL_BG(),
        theme::ACCENT(),
        if focused {
            0.14
        } else if hovered {
            0.08
        } else {
            0.04
        },
    );
    let core_fill = theme::blend(
        theme::BG_ELEVATED(),
        theme::ACCENT(),
        if focused {
            0.16
        } else if hovered {
            0.09
        } else {
            0.05
        },
    );
    let border = theme::alpha(
        theme::blend(
            theme::BORDER_SUBTLE(),
            theme::ACCENT(),
            if focused {
                0.78
            } else if hovered {
                0.5
            } else {
                0.32
            },
        ),
        if focused { 240 } else { 210 },
    );
    let icon_fill = if focused || has_query {
        theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.4)
    } else {
        theme::alpha(theme::PANEL_BG_ALT(), 230)
    };
    let icon_stroke = if focused || hovered {
        theme::alpha(theme::blend(theme::BORDER_STRONG(), theme::ACCENT(), 0.58), 230)
    } else {
        theme::alpha(theme::BORDER_SUBTLE(), 220)
    };
    let icon_color = if focused || has_query {
        theme::FG()
    } else {
        theme::FG_SOFT()
    };

    painter.rect_stroke(
        rect.expand(3.0),
        CornerRadius::same(13),
        Stroke::new(3.0_f32, theme::alpha(theme::ACCENT(), glow_alpha)),
        StrokeKind::Outside,
    );
    painter.rect_filled(rect, CornerRadius::same(10), shell_fill);

    let core_rect = rect.shrink(1.0);
    painter.rect_filled(core_rect, CornerRadius::same(9), core_fill);
    painter.rect_stroke(
        core_rect,
        CornerRadius::same(9),
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );

    painter.line_segment(
        [
            Pos2::new(core_rect.min.x + 16.0, core_rect.min.y + 1.5),
            Pos2::new(core_rect.max.x - 16.0, core_rect.min.y + 1.5),
        ],
        Stroke::new(1.0_f32, theme::alpha(theme::FG(), if focused { 28 } else { 16 })),
    );

    let badge_rect = Rect::from_center_size(
        Pos2::new(core_rect.min.x + 24.0, core_rect.center().y),
        Vec2::new(22.0, 22.0),
    );
    painter.rect_filled(badge_rect, CornerRadius::same(7), icon_fill);
    painter.rect_stroke(
        badge_rect,
        CornerRadius::same(7),
        Stroke::new(1.0_f32, icon_stroke),
        StrokeKind::Inside,
    );
    paint_search_icon(painter, badge_rect.center(), icon_color);
}

pub(super) fn paint_dropdown_frame(ui: &egui::Ui, rect: Rect) {
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(14), theme::PANEL_BG());
    painter.rect_stroke(
        rect,
        CornerRadius::same(14),
        Stroke::new(1.0_f32, theme::alpha(theme::ACCENT(), 60)),
        StrokeKind::Outside,
    );
    painter.rect_stroke(
        rect.expand(1.5),
        CornerRadius::same(15),
        Stroke::new(1.5_f32, theme::alpha(theme::ACCENT(), 18)),
        StrokeKind::Outside,
    );
}

pub(super) fn paint_empty_results(ui: &mut egui::Ui, message: &str) {
    ui.add_space(12.0);
    ui.vertical_centered(|ui| {
        ui.label(egui::RichText::new(message).color(theme::FG_DIM()).size(11.0));
    });
}

pub(super) fn render_section_header(ui: &mut egui::Ui, width: f32, title: &str) {
    let rect = ui.allocate_space(Vec2::new(width, SECTION_HEADER_HEIGHT)).1;
    ui.painter_at(rect).text(
        Pos2::new(rect.min.x + 4.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        title,
        BADGE_FONT,
        theme::FG_DIM(),
    );
}

pub(super) struct MatchRowData<'a> {
    pub panel_title: &'a str,
    pub line_text: &'a str,
    pub match_count_label: Option<&'a str>,
}

pub(super) fn render_match_row(
    ui: &mut egui::Ui,
    width: f32,
    index: usize,
    data: &MatchRowData<'_>,
    is_selected: bool,
) -> bool {
    let row_rect = ui.allocate_space(Vec2::new(width, ROW_HEIGHT)).1;
    let mut clicked = false;

    if is_selected {
        ui.painter_at(row_rect).rect_filled(
            row_rect,
            CornerRadius::same(6),
            theme::alpha(theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.28), 200),
        );
    } else {
        let hover = ui
            .interact(row_rect, ui.make_persistent_id(("search_hover", index)), Sense::hover())
            .hovered();
        if hover {
            ui.painter_at(row_rect).rect_filled(
                row_rect,
                CornerRadius::same(6),
                theme::alpha(theme::PANEL_BG_ALT(), 160),
            );
        }
    }

    let click = ui.interact(row_rect, ui.make_persistent_id(("search_click", index)), Sense::click());
    if click.clicked() {
        clicked = true;
    }

    let text_y = row_rect.center().y;
    let label_x = row_rect.min.x + 8.0;

    if !data.panel_title.is_empty() {
        ui.painter_at(row_rect).text(
            Pos2::new(label_x, text_y),
            egui::Align2::LEFT_CENTER,
            data.panel_title,
            LABEL_FONT,
            if is_selected { theme::ACCENT() } else { theme::FG_SOFT() },
        );
    }

    let title_width = if data.panel_title.is_empty() {
        0.0
    } else {
        estimate_text_width(data.panel_title, 12.0) + 10.0
    };
    let detail_x = label_x + title_width;
    let max_detail_x = row_rect.max.x - badge_width(data.match_count_label) - 6.0;

    if detail_x < max_detail_x {
        let available = max_detail_x - detail_x;
        let truncated = truncate_to_width(data.line_text.trim(), available, 10.5);
        ui.painter_at(row_rect).text(
            Pos2::new(detail_x, text_y),
            egui::Align2::LEFT_CENTER,
            &truncated,
            DETAIL_FONT,
            theme::FG_DIM(),
        );
    }

    if let Some(count_label) = &data.match_count_label {
        paint_count_badge(ui, row_rect, text_y, count_label);
    }

    clicked
}

pub(super) fn render_toggle_button(ui: &mut egui::Ui, label: &str, active: bool, _id_salt: &str) -> bool {
    let (fg, bg) = if active {
        (theme::FG(), theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.35))
    } else {
        (theme::FG_DIM(), theme::BG_ELEVATED())
    };

    let size = Vec2::new(estimate_text_width(label, 11.0) + 14.0, 22.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());

    paint_badge(
        ui.painter(),
        rect,
        BadgeStyle {
            radius: 5,
            fill: bg,
            stroke: Stroke::new(0.5_f32, theme::alpha(theme::BORDER_SUBTLE(), 180)),
            stroke_kind: StrokeKind::Inside,
        },
    );
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(10.0),
        fg,
    );

    response.clicked()
}

pub(super) fn render_status_line(ui: &mut egui::Ui, total_matches: usize, panel_count: usize) {
    let text = if total_matches == 0 {
        "No matches".to_string()
    } else {
        let panels_word = if panel_count == 1 { "panel" } else { "panels" };
        let matches_word = if total_matches == 1 { "match" } else { "matches" };
        format!("{total_matches} {matches_word} in {panel_count} {panels_word}")
    };

    let mut child = ui.new_child(UiBuilder::new().layout(Layout::left_to_right(Align::Center)));
    child.label(egui::RichText::new(text).color(theme::FG_DIM()).size(10.0));
}

fn paint_count_badge(ui: &egui::Ui, row_rect: Rect, text_y: f32, label: &str) {
    let badge_w = estimate_text_width(label, 9.5) + 10.0;
    let badge_rect = Rect::from_min_size(
        Pos2::new(row_rect.max.x - badge_w - 6.0, text_y - 9.0),
        Vec2::new(badge_w, 18.0),
    );
    ui.painter_at(row_rect).rect_filled(
        badge_rect,
        CornerRadius::same(4),
        theme::alpha(theme::BG_ELEVATED(), 200),
    );
    ui.painter_at(row_rect).rect_stroke(
        badge_rect,
        CornerRadius::same(4),
        Stroke::new(0.5_f32, theme::alpha(theme::BORDER_SUBTLE(), 180)),
        StrokeKind::Inside,
    );
    ui.painter_at(row_rect).text(
        badge_rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        BADGE_FONT,
        theme::FG_DIM(),
    );
}

fn estimate_text_width(text: &str, font_size: f32) -> f32 {
    let char_width = font_size * 0.58;
    usize_to_f32(text.len()) * char_width
}

fn paint_search_icon(painter: &Painter, center: Pos2, color: Color32) {
    let loop_center = Pos2::new(center.x - 1.5, center.y - 1.5);
    painter.circle_stroke(loop_center, 4.5, Stroke::new(1.35_f32, color));
    painter.line_segment(
        [
            Pos2::new(loop_center.x + 3.5, loop_center.y + 3.5),
            Pos2::new(loop_center.x + 7.0, loop_center.y + 7.0),
        ],
        Stroke::new(1.35_f32, color),
    );
}

fn badge_width(label: Option<&str>) -> f32 {
    label.map_or(0.0, |s| estimate_text_width(s, 9.5) + 24.0)
}

fn truncate_to_width(text: &str, max_width: f32, font_size: f32) -> String {
    let char_width = font_size * 0.58;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let max_chars = (max_width / char_width) as usize;

    if max_chars == 0 {
        // Sub-character budget: keep the ellipsis placeholder so the row still
        // signals there is hidden content.
        return if text.is_empty() {
            String::new()
        } else {
            "…".to_string()
        };
    }

    truncate_chars(text, max_chars).into_owned()
}

#[cfg(test)]
mod tests {
    use crate::test_egui::DiscardTextures;
    use egui::{Context, Direction, Layout, Pos2, RawInput, Rect, UiBuilder, Vec2};

    use super::{TOOLBAR_INPUT_MARGIN, toolbar_search_text_edit};
    use crate::search_overlay::TOOLBAR_INPUT_HEIGHT;

    #[test]
    fn toolbar_search_text_is_inset_and_vertically_centered() {
        let ctx = Context::default();
        let input_rect = Rect::from_min_size(Pos2::new(10.0, 12.0), Vec2::new(420.0, TOOLBAR_INPUT_HEIGHT));
        let mut query = String::new();
        let mut response_rect = Rect::ZERO;
        let mut text_clip_rect = Rect::ZERO;
        let _ = ctx
            .run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 120.0))),
                    ..RawInput::default()
                },
                |ui| {
                    let output = ui
                        .scope_builder(
                            UiBuilder::new()
                                .max_rect(input_rect)
                                .layout(Layout::centered_and_justified(Direction::TopDown)),
                            |ui| toolbar_search_text_edit(&mut query, ui.scope_id(), None).show(ui),
                        )
                        .inner;
                    response_rect = output.response.rect;
                    text_clip_rect = output.text_clip_rect;
                },
            )
            .discard_textures();

        assert_eq!(response_rect, input_rect);
        let expected_left = response_rect.left() + TOOLBAR_INPUT_MARGIN.leftf();
        assert!(
            (text_clip_rect.left() - expected_left).abs() < 0.01,
            "text starts at {}, expected {expected_left}",
            text_clip_rect.left()
        );
        assert!(
            (text_clip_rect.center().y - response_rect.center().y).abs() < 0.01,
            "text center is {}, input center is {}",
            text_clip_rect.center().y,
            response_rect.center().y
        );
    }
}
