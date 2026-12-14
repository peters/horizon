//! The location of the next project, above the first actions.

use egui::{CursorIcon, Id, Pos2, Rect, Role, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo};

use super::{FOCUS_RING, action_colour, heading_job};
use crate::theme;
use crate::typeface::Weight;

pub(super) const HEIGHT: f32 = 48.0;
const BUTTON_HEIGHT: f32 = 34.0;
const INSET: f32 = 14.0;

#[derive(Clone, Copy)]
pub(super) struct Location {
    pub local: bool,
    pub hosting: bool,
    pub saved: bool,
}

impl Location {
    fn action(self) -> &'static str {
        if !self.local {
            "Switch computer"
        } else if self.hosting {
            "Open home status"
        } else if self.saved {
            "Choose a home"
        } else {
            "Connect to a home"
        }
    }

    pub(super) fn paint(self, ui: &mut Ui, content: Rect, top: f32) -> bool {
        let caption = if self.local { "This computer" } else { "On a home" };
        let painter = ui.painter();
        let action = self.action();
        let label = painter.layout_job(heading_job(caption, 12.5, theme::FG(), Weight::Semibold));
        let link = painter.layout_job(heading_job(action, 12.5, action_colour(), Weight::Bold));
        let width = link.size().x + 2.0 * INSET + 12.0;
        let before = label.size().x + 2.0 * INSET + 13.0;
        let show_label = width + before <= content.width();
        let width = if show_label {
            width + before
        } else {
            width.min(content.width())
        };
        let center = Pos2::new(content.center().x, top + HEIGHT - BUTTON_HEIGHT * 0.5);
        let rect = Rect::from_center_size(center, Vec2::new(width, BUTTON_HEIGHT));
        let response = ui.interact(rect, Id::unique("welcome_location"), Sense::click());
        response.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("{caption}. {action}")));
        if response.gained_focus() {
            response.scroll_to_me(Some(egui::Align::Center));
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(rect.expand(6.0)));
        let active = response.hovered() || response.has_focus();
        let tint = if active { 0.16 } else { 0.07 };
        let fill = theme::blend(theme::PANEL_BG(), theme::ACCENT(), tint);
        let edge = if active {
            theme::ACCENT()
        } else {
            theme::BORDER_SUBTLE()
        };
        painter.rect_filled(rect, 10, fill);
        painter.rect_stroke(rect, 10, Stroke::new(1.0, edge), StrokeKind::Inside);
        if response.has_focus() {
            painter.rect_stroke(
                rect.expand(2.0),
                12,
                Stroke::new(FOCUS_RING, theme::FG()),
                StrokeKind::Outside,
            );
        }
        let mut x = rect.left();
        if show_label {
            let dot = Pos2::new(x + INSET + 3.0, center.y);
            painter.circle_filled(dot, 3.0, theme::PALETTE_GREEN());
            painter.galley(
                Pos2::new(x + INSET + 13.0, center.y - label.size().y * 0.5),
                label,
                theme::FG(),
            );
            x += before;
            painter.vline(
                x,
                center.y - 8.0..=center.y + 8.0,
                Stroke::new(1.0, theme::BORDER_SUBTLE()),
            );
        }
        let colour = action_colour();
        painter.galley(Pos2::new(x + INSET, center.y - link.size().y * 0.5), link, colour);
        let tip = Pos2::new(rect.right() - INSET, center.y);
        painter.line_segment([tip - Vec2::new(4.0, 4.0), tip], Stroke::new(1.5, colour));
        painter.line_segment([tip, tip + Vec2::new(-4.0, 4.0)], Stroke::new(1.5, colour));
        response.clicked()
    }
}
