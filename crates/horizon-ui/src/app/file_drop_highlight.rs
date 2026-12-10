use egui::{Context, CornerRadius, Order, Stroke, StrokeKind};

use crate::theme;

use super::HorizonApp;
use super::file_drop::FileDropHighlight;
use super::sync::paint_drop_hint;

impl HorizonApp {
    pub(super) fn render_file_drop_highlight(&mut self, ctx: &Context) {
        if super::panels::session_picker_panel(ctx).is_some_and(|panel| self.board.panel(panel).is_some()) {
            self.clear_file_drop_state(ctx);
            return;
        }
        let Some(highlight) = self.file_drop_highlight else {
            return;
        };

        let Some((rect, accent, corner_radius)) = (match highlight {
            FileDropHighlight::Browser(panel_id) => self
                .panel_render_caches
                .browser_ui_state
                .get(&panel_id)
                .and_then(|state| state.drop_geometry)
                .map(|(rect, _)| (rect, theme::ACCENT(), CornerRadius::same(12))),
            FileDropHighlight::Panel(panel_id) => self
                .panel_screen_rects
                .get(&panel_id)
                .copied()
                .map(|rect| (rect, theme::ACCENT(), CornerRadius::same(16))),
        }) else {
            return;
        };

        // A mirrored panel sends the files to its home: the hint says so, in the body of the panel.
        let home_hint = match highlight {
            FileDropHighlight::Panel(panel_id) if self.panel_takes_files_for_the_home(panel_id) => Some(
                self.terminal_body_screen_rects
                    .get(&panel_id)
                    .map_or(rect, |body| body.intersect(rect)),
            ),
            _ => None,
        };

        let allow_any = self.panel_upload_allows_any();
        egui::Area::new(egui::Id::unique("file_drop_highlight"))
            .order(Order::Foreground)
            .fixed_pos(rect.min)
            .show(ctx, |ui| {
                let (_, painter) = ui.allocate_painter(rect.size(), egui::Sense::hover());
                let local_rect = painter.clip_rect();
                if let Some(body) = home_hint {
                    paint_drop_hint(&painter, body, allow_any);
                    return;
                }
                let fill = theme::alpha(theme::blend(theme::PANEL_BG(), accent, 0.22), 48);
                let stroke = Stroke::new(2.5_f32, theme::alpha(accent, 180));
                painter.rect_filled(local_rect, corner_radius, fill);
                painter.rect_stroke(local_rect, corner_radius, stroke, StrokeKind::Inside);
                if matches!(highlight, FileDropHighlight::Browser(_)) {
                    let text = painter.layout_no_wrap(
                        "Drop files to upload".into(),
                        egui::FontId::proportional(16.0),
                        theme::FG(),
                    );
                    let card = egui::Rect::from_center_size(local_rect.center(), text.size() + egui::vec2(36.0, 24.0));
                    painter.rect_filled(card, 12, theme::PANEL_BG());
                    painter.rect_stroke(card, 12, Stroke::new(1.0, theme::ACCENT()), StrokeKind::Inside);
                    painter.galley(card.center() - text.size() * 0.5, text, theme::FG());
                }
            });
    }
}
