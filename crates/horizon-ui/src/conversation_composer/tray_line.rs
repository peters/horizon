//! The attachment tray in its small forms, for a panel that is too short
//! for the tiles: one line above the draft, or a count in the action row
//! when the line does not fit. A click on either opens the tiles.

use egui::{Align2, CursorIcon, FontId, Pos2, Rect, Response, Role, Sense, Stroke, Ui, WidgetInfo, pos2, vec2};

use super::paint::CTRL_SIZE;
use crate::theme;

/// Height of the tray line in logical points.
pub(super) const TRAY_LINE_HEIGHT: f32 = 18.0;
const COUNT_ICON_WIDTH: f32 = 14.0;
const COUNT_FONT_SIZE: f32 = 11.5;

pub(super) fn compact_count_width(ui: &Ui, count: usize) -> f32 {
    if count == 0 {
        0.0
    } else {
        count_width(ui, count.to_string())
    }
}

fn count_width(ui: &Ui, text: String) -> f32 {
    let number = ui
        .painter()
        .layout_no_wrap(text, FontId::proportional(COUNT_FONT_SIZE), theme::FG_SOFT());
    COUNT_ICON_WIDTH + 4.0 + number.size().x
}

/// Text of the tray line for `count` attachments. `open` is true while the
/// tiles are open below the line.
#[must_use]
pub(super) fn tray_line_label(count: usize, open: bool) -> String {
    let noun = if count == 1 { "attachment" } else { "attachments" };
    if open {
        format!("Hide {count} {noun}")
    } else {
        format!("{count} {noun}")
    }
}

fn count_color(response: &Response) -> egui::Color32 {
    if response.hovered() {
        theme::FG()
    } else {
        theme::FG_SOFT()
    }
}

/// Show the tray line. Returns the click and the rectangle of the line.
pub(super) fn show_tray_line(ui: &mut Ui, count: usize, open: bool, enabled: bool) -> (bool, Rect) {
    let label = tray_line_label(count, open);
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), TRAY_LINE_HEIGHT), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, &label));
    ui.painter().text(
        rect.left_center(),
        Align2::LEFT_CENTER,
        &label,
        FontId::proportional(12.0),
        count_color(&response),
    );
    (response.on_hover_cursor(CursorIcon::PointingHand).clicked(), rect)
}

/// Show the number of attachments in the action row: the icon and the words,
/// or the icon and the number when `max_width` is too small for the words.
/// The tooltip and the accessible name always carry the words. Returns the
/// click and the rectangle, or `None` when no attachment is staged.
pub(super) fn show_tray_count(ui: &mut Ui, count: usize, max_width: f32, enabled: bool) -> Option<(bool, Rect)> {
    if count == 0 {
        return None;
    }
    let label = tray_line_label(count, false);
    let font = FontId::proportional(COUNT_FONT_SIZE);
    let words = count_width(ui, label.clone());
    let (text, width) = if words + 8.0 <= max_width {
        (label.clone(), words)
    } else {
        (count.to_string(), compact_count_width(ui, count))
    };
    if width + 4.0 <= max_width {
        ui.add_space(4.0);
    }
    let (rect, response) = ui.allocate_exact_size(vec2(width, CTRL_SIZE), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, &label));
    if ui.is_rect_visible(rect) {
        let color = count_color(&response);
        paint_attachment_icon(
            ui.painter(),
            pos2(rect.left() + COUNT_ICON_WIDTH * 0.5, rect.center().y),
            color,
        );
        ui.painter().text(
            pos2(rect.left() + COUNT_ICON_WIDTH + 4.0, rect.center().y),
            Align2::LEFT_CENTER,
            text,
            font,
            color,
        );
    }
    let clicked = response
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(label)
        .clicked();
    Some((clicked, rect))
}

/// A paper clip: an outer loop and a shorter inner loop.
fn paint_attachment_icon(painter: &egui::Painter, center: Pos2, color: egui::Color32) {
    let stroke = Stroke::new(1.3, color);
    let outer = Rect::from_center_size(center, vec2(7.0, 13.0));
    painter.rect_stroke(outer, egui::CornerRadius::same(3), stroke, egui::StrokeKind::Middle);
    painter.line_segment([pos2(center.x, center.y - 3.0), pos2(center.x, center.y + 3.5)], stroke);
}
