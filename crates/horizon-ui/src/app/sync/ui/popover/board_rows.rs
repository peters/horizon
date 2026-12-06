//! The list **Show in this window**: one row for each board that the window can show.

use egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, Vec2,
};

use super::{DeviceGlyphKind, paint_device_badge, paint_radio_indicator};
use crate::app::HorizonApp;
use crate::app::sync::board_mode::BoardViewMode;
use crate::app::sync::ui::latency::paint_reading;
use crate::theme;

pub(super) const BOARD_LIST_LABEL: &str = "SHOW IN THIS WINDOW";
pub(super) const LOCAL_BOARD_TITLE: &str = "Local";

const ROW_HEIGHT: f32 = 56.0;

pub(super) struct BoardRow<'a> {
    pub glyph: DeviceGlyphKind,
    pub title: &'a str,
    /// The state dot before the second line. The Local row has none.
    pub dot: Option<Color32>,
    pub subtitle: &'a str,
    /// A latency reading at the right of the row.
    pub reading: Option<(&'a str, Color32)>,
    /// The window shows this board.
    pub selected: bool,
    pub spoken: String,
}

pub(super) fn section_label(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(10.5).strong().color(theme::FG_DIM()));
}

/// Paints one board row over the width of `ui` and returns `true` on a click.
pub(super) fn board_row(ui: &mut Ui, row: &BoardRow<'_>) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_HEIGHT), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, row.selected, row.spoken.clone()));

    let fill = if row.selected {
        theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.14)
    } else if resp.hovered() {
        theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.08)
    } else {
        theme::PANEL_BG_ALT()
    };
    let stroke = if resp.has_focus() {
        Stroke::new(2.0, theme::FG())
    } else if row.selected {
        Stroke::new(1.0, theme::ACCENT())
    } else if resp.hovered() {
        Stroke::new(1.0, theme::FG_DIM())
    } else {
        Stroke::new(1.0, theme::BORDER_SUBTLE())
    };
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(10), fill);
    p.rect_stroke(rect, CornerRadius::same(10), stroke, StrokeKind::Inside);

    let badge = Rect::from_center_size(Pos2::new(rect.min.x + 29.0, rect.center().y), Vec2::splat(34.0));
    paint_device_badge(p, badge, row.selected, row.glyph);

    let radio = Pos2::new(rect.max.x - 20.0, rect.center().y);
    paint_radio_indicator(p, radio, row.selected);
    let mut text_right = radio.x - 16.0;
    if let Some((reading, color)) = row.reading {
        paint_reading(p, Pos2::new(text_right, rect.center().y), reading, color, 11.5);
        text_right -= 64.0;
    }

    let text_x = badge.max.x + 12.0;
    let clip = Rect::from_min_max(Pos2::new(text_x, rect.min.y), Pos2::new(text_right, rect.max.y));
    let tp = ui.painter_at(clip);
    tp.text(
        Pos2::new(text_x, rect.center().y - 8.5),
        Align2::LEFT_CENTER,
        row.title,
        FontId::proportional(13.5),
        theme::FG(),
    );
    let subtitle_x = match row.dot {
        Some(color) => {
            tp.circle_filled(Pos2::new(text_x + 3.5, rect.center().y + 9.0), 3.0, color);
            text_x + 11.0
        }
        None => text_x,
    };
    tp.text(
        Pos2::new(subtitle_x, rect.center().y + 9.0),
        Align2::LEFT_CENTER,
        row.subtitle,
        FontId::proportional(11.5),
        theme::FG_SOFT(),
    );
    resp.clicked()
}

/// The row of the board of this device. Returns `true` on a click.
pub(super) fn local_board_row(ui: &mut Ui, device_name: &str, selected: bool) -> bool {
    let subtitle = format!("This device · {device_name}");
    board_row(
        ui,
        &BoardRow {
            glyph: DeviceGlyphKind::Laptop,
            title: LOCAL_BOARD_TITLE,
            dot: None,
            subtitle: &subtitle,
            reading: None,
            selected,
            spoken: String::from("Show the Local board"),
        },
    )
}

/// A dashed row that adds one more home. Returns `true` on a click.
pub(super) fn add_home_row(ui: &mut Ui) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 30.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Add a home"));
    let hot = resp.hovered() || resp.has_focus();
    let p = ui.painter();
    if hot {
        p.rect_filled(
            rect,
            CornerRadius::same(10),
            theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.08),
        );
    }
    let edge = if hot { theme::ACCENT() } else { theme::BORDER_STRONG() };
    let dash = Stroke::new(1.0, edge);
    let inner = rect.shrink(0.5);
    let corners = [
        inner.left_top(),
        inner.right_top(),
        inner.right_bottom(),
        inner.left_bottom(),
        inner.left_top(),
    ];
    p.extend(egui::Shape::dashed_line(&corners, dash, 4.0, 3.0));
    let plus = Pos2::new(rect.min.x + 18.0, rect.center().y);
    let mark = Stroke::new(1.5, theme::ACCENT());
    p.line_segment([plus - Vec2::new(4.0, 0.0), plus + Vec2::new(4.0, 0.0)], mark);
    p.line_segment([plus - Vec2::new(0.0, 4.0), plus + Vec2::new(0.0, 4.0)], mark);
    p.text(
        Pos2::new(plus.x + 12.0, rect.center().y),
        Align2::LEFT_CENTER,
        "Add a home",
        FontId::proportional(12.0),
        theme::ACCENT(),
    );
    resp.clicked()
}

/// The board list for a popover without saved homes: one row for each synced node,
/// then Local. It shows nothing when there is no other board. Returns the board that
/// the person chose.
pub(super) fn node_board_rows(app: &HorizonApp, ui: &mut Ui) -> Option<BoardViewMode> {
    if !app.sync_board_switcher_visible() {
        return None;
    }
    let (local_nid, _, device_name) = app.template_config.sync.effective_identity();
    let targets = app.sync.remote_board_targets(&local_nid);
    let mut chosen = None;
    let shown = app.board_view_mode().clone();
    section_label(ui, BOARD_LIST_LABEL);
    for (node_id, name, online) in &targets {
        let selected = matches!(&shown, BoardViewMode::RemoteNode(id) if id == node_id);
        let (dot, subtitle) = if *online {
            (theme::PALETTE_GREEN(), "Online")
        } else {
            (theme::FG_DIM(), "Offline")
        };
        let row = BoardRow {
            glyph: DeviceGlyphKind::from_name(name),
            title: name,
            dot: Some(dot),
            subtitle,
            reading: None,
            selected,
            spoken: format!("Show the board of {name}"),
        };
        if board_row(ui, &row) && !selected {
            chosen = Some(BoardViewMode::RemoteNode(node_id.clone()));
        }
    }
    let local = shown == BoardViewMode::Local;
    if local_board_row(ui, &device_name, local) && !local {
        chosen = Some(BoardViewMode::Local);
    }
    chosen
}
