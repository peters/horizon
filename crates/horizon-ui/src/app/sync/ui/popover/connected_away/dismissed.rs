//! Dismissed mirrors row and foldable list for guided screen `A3`.

use egui::{
    Align, Align2, CornerRadius, CursorIcon, FontId, Id, Layout, Rect, RichText, Sense, Stroke, StrokeKind, Ui, Vec2,
};

use super::super::GUIDED_CONTENT_WIDTH;
use super::{AwayAction, paint_thin_divider, subtle_button};
use crate::app::sync::ui::DismissedMirrorRow;
use crate::theme;

/// One row for the dismissed mirrors. A click on its label, count pill, or chevron opens the list.
pub(super) fn render_dismissed_mirrors_row(ui: &mut Ui, rows: &[DismissedMirrorRow], action: &mut Option<AwayAction>) {
    if rows.is_empty() {
        return;
    }
    paint_thin_divider(ui);
    let open_id = Id::unique("a3_dismissed_mirrors_open");
    let mut open = ui.data(|data| data.get_temp::<bool>(open_id)).unwrap_or(false);
    ui.allocate_ui_with_layout(
        Vec2::new(GUIDED_CONTENT_WIDTH, 26.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            let toggle =
                egui::Button::new(RichText::new("Dismissed mirrors").size(12.0).color(theme::FG_SOFT())).frame(false);
            if ui.add(toggle).on_hover_cursor(CursorIcon::PointingHand).clicked() {
                open = !open;
            }
            if paint_count_pill(ui, rows.len()) {
                open = !open;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (chev_rect, chev_resp) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::click());
                let chev_resp = chev_resp.on_hover_cursor(CursorIcon::PointingHand);
                chev_resp.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::Role::Button,
                        true,
                        if open {
                            "Hide dismissed mirrors"
                        } else {
                            "Show dismissed mirrors"
                        },
                    )
                });
                paint_fold_mark(ui, chev_rect, open, chev_resp.hovered());
                if chev_resp.clicked() {
                    open = !open;
                }
                if ui
                    .add(subtle_button("Reopen all", 11.5))
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .clicked()
                {
                    *action = Some(AwayAction::ReopenAll);
                }
            });
        },
    );
    ui.data_mut(|data| data.insert_temp(open_id, open));
    if open {
        let mut reopen_one = None;
        egui::ScrollArea::vertical()
            .id_salt("a3_dismissed_mirrors")
            .max_height(140.0)
            .show(ui, |ui| {
                super::super::advanced::render_dismissed_mirror_rows(ui, rows, &mut reopen_one);
            });
        if let Some((nid, pid)) = reopen_one {
            *action = Some(AwayAction::ReopenOne(nid, pid));
        }
    }
}

pub(super) fn paint_count_pill(ui: &mut Ui, count: usize) -> bool {
    let label = count.to_string();
    let font = FontId::proportional(10.5);
    let text_w = ui
        .painter()
        .layout_no_wrap(label.clone(), font.clone(), theme::FG_SOFT())
        .size()
        .x;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(text_w + 14.0, 18.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(9), theme::PANEL_BG_ALT());
    p.rect_stroke(
        rect,
        CornerRadius::same(9),
        Stroke::new(1.0, theme::BORDER_SUBTLE()),
        StrokeKind::Inside,
    );
    p.text(rect.center(), Align2::CENTER_CENTER, label, font, theme::FG_SOFT());
    resp.clicked()
}

/// A chevron that points right on a closed list and down on an open list.
pub(super) fn paint_fold_mark(ui: &Ui, rect: Rect, open: bool, hovered: bool) {
    let c = rect.center();
    let stroke = Stroke::new(1.4, if hovered { theme::FG() } else { theme::FG_DIM() });
    let (a, tip, b) = if open {
        (Vec2::new(-3.5, -1.5), Vec2::new(0.0, 2.0), Vec2::new(3.5, -1.5))
    } else {
        (Vec2::new(-1.5, -3.5), Vec2::new(2.0, 0.0), Vec2::new(-1.5, 3.5))
    };
    ui.painter().line_segment([c + a, c + tip], stroke);
    ui.painter().line_segment([c + tip, c + b], stroke);
}
