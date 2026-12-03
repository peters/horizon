//! Shared guided Device Sync popover frame, header pills, status banners, and vector icons.

use egui::{
    Align, Color32, Context, CornerRadius, CursorIcon, FontId, Frame, Id, Label, Layout, Margin, Order, Painter, Pos2,
    Rect, RichText, Sense, Stroke, StrokeKind, Ui, Vec2,
};

use super::GUIDED_POPOVER_WIDTH;
use crate::app::{TOOLBAR_HEIGHT, util};
use crate::theme;

const POPOVER_PADDING: i8 = 18;
pub(super) const GUIDED_INNER_WIDTH: f32 = GUIDED_POPOVER_WIDTH - 36.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GuidedPillTone {
    Neutral,
    Success,
    Warning,
    Danger,
}

pub(super) fn paint_box(p: &Painter, rect: Rect, radius: u8, fill: Color32, border: Color32) {
    let r = CornerRadius::same(radius);
    p.rect_filled(rect, r, fill);
    p.rect_stroke(rect, r, Stroke::new(1.0, border), StrokeKind::Inside);
}

pub(super) fn elevated_card_frame(margin: Margin) -> Frame {
    Frame::new()
        .fill(theme::BG_ELEVATED())
        .corner_radius(CornerRadius::same(10))
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE()))
        .inner_margin(margin)
}

pub(super) fn show_guided_popover_frame(ctx: &Context, id_salt: &'static str, add_contents: impl FnOnce(&mut Ui)) {
    let vp = util::viewport_local_rect(ctx);
    let anchor_x = (vp.max.x - GUIDED_POPOVER_WIDTH - 14.0).max(vp.min.x + 12.0);
    let anchor = Pos2::new(anchor_x, vp.min.y + TOOLBAR_HEIGHT + 6.0);

    egui::Area::new(Id::unique(id_salt))
        .order(Order::Tooltip)
        .fixed_pos(anchor)
        .show(ctx, |ui| {
            let shadow = ui.style().visuals.popup_shadow;
            let card = Frame::new()
                .fill(theme::PANEL_BG())
                .corner_radius(CornerRadius::same(14))
                .shadow(shadow)
                .inner_margin(Margin::same(POPOVER_PADDING));
            let inner = card.show(ui, |ui| {
                ui.set_width(GUIDED_INNER_WIDTH);
                ui.spacing_mut().item_spacing.y = 12.0;
                add_contents(ui);
            });
            let rect = inner.response.rect;
            ui.painter().rect_stroke(
                rect,
                CornerRadius::same(14),
                Stroke::new(1.0, theme::alpha(theme::ACCENT(), 60)),
                StrokeKind::Outside,
            );
            ui.painter().rect_stroke(
                rect.expand(1.5),
                CornerRadius::same(15),
                Stroke::new(1.5, theme::alpha(theme::ACCENT(), 18)),
                StrokeKind::Outside,
            );
        });
}

pub(super) fn render_guided_header(ui: &mut Ui, pill_text: &str, tone: GuidedPillTone) -> bool {
    let mut close_clicked = false;
    ui.horizontal(|ui| {
        ui.label(RichText::new("Device Sync").size(15.0).strong().color(theme::FG()));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let (close_rect, close_resp) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
            let close_resp = close_resp.on_hover_cursor(CursorIcon::PointingHand);
            close_resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Close"));
            if close_resp.hovered() {
                ui.painter().rect_filled(
                    close_rect,
                    CornerRadius::same(6),
                    theme::blend(theme::PANEL_BG_ALT(), theme::FG(), 0.08),
                );
            }
            let x_col = if close_resp.hovered() {
                theme::FG()
            } else {
                theme::FG_DIM()
            };
            let c = close_rect.center();
            let s = 4.5;
            let st = Stroke::new(1.4, x_col);
            ui.painter()
                .line_segment([Pos2::new(c.x - s, c.y - s), Pos2::new(c.x + s, c.y + s)], st);
            ui.painter()
                .line_segment([Pos2::new(c.x + s, c.y - s), Pos2::new(c.x - s, c.y + s)], st);
            close_clicked = close_resp.clicked();

            paint_header_pill(ui, pill_text, tone);
        });
    });
    close_clicked
}

pub(super) fn paint_header_pill(ui: &mut Ui, text: &str, tone: GuidedPillTone) {
    let (fill, border, dot_col, text_col) = match tone {
        GuidedPillTone::Neutral => (
            theme::PANEL_BG_ALT(),
            Some(theme::BORDER_SUBTLE()),
            theme::FG_DIM(),
            theme::FG_SOFT(),
        ),
        GuidedPillTone::Success => {
            let c = theme::PALETTE_GREEN();
            (theme::alpha(c, 34), Some(theme::alpha(c, 90)), c, c)
        }
        GuidedPillTone::Warning => {
            let c = theme::PALETTE_YELLOW();
            (theme::alpha(c, 34), Some(theme::alpha(c, 90)), c, c)
        }
        GuidedPillTone::Danger => {
            let c = theme::PALETTE_RED();
            (theme::alpha(c, 34), Some(theme::alpha(c, 90)), c, c)
        }
    };
    let font = FontId::proportional(11.0);
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, text_col);
    let width = galley.size().x + 26.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 22.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(11), fill);
    if let Some(b_col) = border {
        p.rect_stroke(
            rect,
            CornerRadius::same(11),
            Stroke::new(1.0, b_col),
            StrokeKind::Inside,
        );
    }
    p.circle_filled(Pos2::new(rect.min.x + 9.5, rect.center().y), 3.0, dot_col);
    p.galley(
        Pos2::new(rect.min.x + 16.5, rect.center().y - galley.size().y * 0.5),
        galley,
        text_col,
    );
}

pub(super) fn paint_tag_pill(ui: &mut Ui, text: &str, color: Color32) {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), FontId::proportional(11.0), color);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(galley.size().x + 18.0, 22.0), Sense::hover());
    let p = ui.painter();
    paint_box(p, rect, 11, theme::alpha(color, 34), theme::alpha(color, 84));
    p.galley(rect.center() - galley.size() * 0.5, galley, color);
}

pub(super) fn render_status_banner(ui: &mut Ui, color: Color32, title: &str, body: &str) {
    Frame::new()
        .fill(theme::alpha(color, 24))
        .corner_radius(CornerRadius::same(8))
        .stroke(Stroke::new(1.0, theme::alpha(color, 90)))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let (icon_rect, _) = ui.allocate_exact_size(Vec2::new(16.0, 32.0), Sense::hover());
                paint_warning_triangle(
                    ui.painter(),
                    Pos2::new(icon_rect.center().x, icon_rect.min.y + 9.0),
                    color,
                );
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(RichText::new(title).size(13.0).strong().color(color));
                    ui.add(Label::new(RichText::new(body).size(12.0).color(theme::FG_SOFT())).wrap());
                });
            });
        });
}

pub(super) fn paint_dashed_rect(painter: &Painter, rect: Rect, radius: f32, stroke: Stroke) {
    let b = rect.shrink(0.5);
    let r = radius.min(b.width() * 0.25).min(b.height() * 0.25);
    let edges = [
        (Pos2::new(b.min.x + r, b.min.y), Pos2::new(b.max.x - r, b.min.y)),
        (Pos2::new(b.min.x + r, b.max.y), Pos2::new(b.max.x - r, b.max.y)),
        (Pos2::new(b.min.x, b.min.y + r), Pos2::new(b.min.x, b.max.y - r)),
        (Pos2::new(b.max.x, b.min.y + r), Pos2::new(b.max.x, b.max.y - r)),
    ];
    for (from, to) in edges {
        paint_dashed_line(painter, from, to, stroke);
    }
}

pub(super) fn paint_dashed_line(painter: &Painter, from: Pos2, to: Pos2, stroke: Stroke) {
    let delta = to - from;
    let total = delta.length();
    if total <= 0.5 {
        return;
    }
    let dir = delta / total;
    let (dash, gap) = (4.0_f32, 3.5_f32);
    let mut pos = 0.0_f32;
    while pos < total {
        let end = (pos + dash).min(total);
        painter.line_segment([from + dir * pos, from + dir * end], stroke);
        pos += dash + gap;
    }
}

pub(super) fn paint_home_icon(painter: &Painter, center: Pos2, scale: f32, color: Color32) {
    let st = Stroke::new(1.5, color);
    let top = Pos2::new(center.x, center.y - 6.5 * scale);
    let left_eave = Pos2::new(center.x - 7.5 * scale, center.y - 0.5 * scale);
    let right_eave = Pos2::new(center.x + 7.5 * scale, center.y - 0.5 * scale);
    painter.line_segment([left_eave, top], st);
    painter.line_segment([top, right_eave], st);

    let wall_min = Pos2::new(center.x - 5.2 * scale, center.y - 1.0 * scale);
    let wall_max = Pos2::new(center.x + 5.2 * scale, center.y + 6.5 * scale);
    painter.line_segment([wall_min, Pos2::new(wall_min.x, wall_max.y)], st);
    painter.line_segment([Pos2::new(wall_max.x, wall_min.y), wall_max], st);
    painter.line_segment([Pos2::new(wall_min.x, wall_max.y), wall_max], st);

    let door = Rect::from_min_max(
        Pos2::new(center.x - 1.8 * scale, center.y + 1.8 * scale),
        Pos2::new(center.x + 1.8 * scale, wall_max.y),
    );
    painter.rect_stroke(door, CornerRadius::same(1), st, StrokeKind::Inside);
}

pub(super) fn paint_laptop_icon(painter: &Painter, center: Pos2, scale: f32, color: Color32) {
    let st = Stroke::new(1.4, color);
    let screen = Rect::from_center_size(
        Pos2::new(center.x, center.y - 1.2 * scale),
        Vec2::new(12.0 * scale, 8.2 * scale),
    );
    painter.rect_stroke(screen, CornerRadius::same(2), st, StrokeKind::Inside);
    let base_y = center.y + 4.8 * scale;
    painter.line_segment(
        [
            Pos2::new(center.x - 8.0 * scale, base_y),
            Pos2::new(center.x + 8.0 * scale, base_y),
        ],
        st,
    );
}

pub(super) fn paint_desktop_icon(painter: &Painter, center: Pos2, scale: f32, color: Color32) {
    let st = Stroke::new(1.4, color);
    let screen = Rect::from_center_size(
        Pos2::new(center.x, center.y - 1.8 * scale),
        Vec2::new(13.0 * scale, 8.8 * scale),
    );
    painter.rect_stroke(screen, CornerRadius::same(2), st, StrokeKind::Inside);
    let stand_top = screen.max.y;
    let stand_bot = center.y + 5.2 * scale;
    painter.line_segment([Pos2::new(center.x, stand_top), Pos2::new(center.x, stand_bot)], st);
    painter.line_segment(
        [
            Pos2::new(center.x - 4.2 * scale, stand_bot),
            Pos2::new(center.x + 4.2 * scale, stand_bot),
        ],
        st,
    );
}

pub(super) fn paint_server_node_icon(painter: &Painter, center: Pos2, color: Color32) {
    let st = Stroke::new(1.4, color);
    for dy in [-3.8_f32, 3.8_f32] {
        let blade = Rect::from_center_size(Pos2::new(center.x, center.y + dy), Vec2::new(15.0, 5.6));
        painter.rect_stroke(blade, CornerRadius::same(2), st, StrokeKind::Inside);
        painter.circle_filled(Pos2::new(blade.min.x + 3.2, blade.center().y), 1.1, color);
        painter.line_segment(
            [
                Pos2::new(blade.min.x + 6.4, blade.center().y),
                Pos2::new(blade.max.x - 2.8, blade.center().y),
            ],
            Stroke::new(1.1, color),
        );
    }
}

pub(super) fn paint_link_icon(painter: &Painter, center: Pos2, color: Color32) {
    let st = Stroke::new(1.5, color);
    let a = Rect::from_center_size(Pos2::new(center.x - 2.2, center.y + 2.2), Vec2::new(8.2, 5.2));
    let b = Rect::from_center_size(Pos2::new(center.x + 2.2, center.y - 2.2), Vec2::new(8.2, 5.2));
    painter.rect_stroke(a, CornerRadius::same(3), st, StrokeKind::Inside);
    painter.rect_stroke(b, CornerRadius::same(3), st, StrokeKind::Inside);
}

pub(super) fn paint_shield_icon(painter: &Painter, center: Pos2, color: Color32) {
    let st = Stroke::new(1.2, color);
    let pts = [
        Pos2::new(center.x, center.y - 5.5),
        Pos2::new(center.x + 4.6, center.y - 3.6),
        Pos2::new(center.x + 4.2, center.y + 1.2),
        Pos2::new(center.x, center.y + 5.5),
        Pos2::new(center.x - 4.2, center.y + 1.2),
        Pos2::new(center.x - 4.6, center.y - 3.6),
    ];
    for idx in 0..pts.len() {
        painter.line_segment([pts[idx], pts[(idx + 1) % pts.len()]], st);
    }
}

pub(super) fn paint_copy_icon(painter: &Painter, center: Pos2, color: Color32) {
    let back = Rect::from_center_size(Pos2::new(center.x - 1.6, center.y - 1.6), Vec2::splat(7.6));
    let front = Rect::from_center_size(Pos2::new(center.x + 1.8, center.y + 1.8), Vec2::splat(7.6));
    painter.rect_stroke(back, CornerRadius::same(2), Stroke::new(1.3, color), StrokeKind::Inside);
    paint_box(painter, front, 2, theme::PANEL_BG_ALT(), color);
}

pub(super) fn paint_refresh_icon(painter: &Painter, center: Pos2, color: Color32) {
    let st = Stroke::new(1.4, color);
    let (r, steps) = (5.0_f32, 10_u8);
    let (start, sweep) = (-std::f32::consts::FRAC_PI_2, std::f32::consts::TAU * 0.78);
    for i in 0..steps {
        let a0 = start + sweep * (f32::from(i) / f32::from(steps));
        let a1 = start + sweep * (f32::from(i + 1) / f32::from(steps));
        painter.line_segment(
            [
                Pos2::new(center.x + r * a0.cos(), center.y + r * a0.sin()),
                Pos2::new(center.x + r * a1.cos(), center.y + r * a1.sin()),
            ],
            st,
        );
    }
    let tip = Pos2::new(center.x, center.y - r);
    painter.line_segment([tip, Pos2::new(tip.x + 3.0, tip.y - 2.2)], st);
    painter.line_segment([tip, Pos2::new(tip.x + 2.6, tip.y + 2.5)], st);
}

pub(super) fn paint_chevron_right(painter: &Painter, center: Pos2, color: Color32) {
    let st = Stroke::new(1.5, color);
    painter.line_segment(
        [
            Pos2::new(center.x - 2.2, center.y - 4.2),
            Pos2::new(center.x + 2.2, center.y),
        ],
        st,
    );
    painter.line_segment(
        [
            Pos2::new(center.x + 2.2, center.y),
            Pos2::new(center.x - 2.2, center.y + 4.2),
        ],
        st,
    );
}

fn paint_warning_triangle(painter: &Painter, center: Pos2, color: Color32) {
    let st = Stroke::new(1.4, color);
    let top = Pos2::new(center.x, center.y - 6.2);
    let left = Pos2::new(center.x - 6.8, center.y + 5.6);
    let right = Pos2::new(center.x + 6.8, center.y + 5.6);
    painter.line_segment([top, right], st);
    painter.line_segment([right, left], st);
    painter.line_segment([left, top], st);
    painter.line_segment(
        [Pos2::new(center.x, center.y - 2.0), Pos2::new(center.x, center.y + 1.8)],
        st,
    );
    painter.circle_filled(Pos2::new(center.x, center.y + 3.8), 0.9, color);
}
