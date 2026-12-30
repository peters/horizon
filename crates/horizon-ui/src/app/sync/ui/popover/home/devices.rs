//! Paired away-device rows, empty dashed card, secondary icon buttons, and `Stop being home` footer (`H2`/`H3`).

use std::sync::Arc;

use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Frame, Galley, Id, Label, Layout, Margin, Pos2, RichText,
    ScrollArea, Sense, Stroke, Ui, Vec2,
};
use horizon_core::sync::HomePairedDevice;

use super::HomePopoverActions;
use crate::app::sync::home_ctrl::{HomeUiState, format_home_device_last_seen};
use crate::app::sync::ui::popover::widgets::{
    GUIDED_INNER_WIDTH, elevated_card_frame, paint_box, paint_copy_icon, paint_dashed_rect, paint_desktop_icon,
    paint_laptop_icon, paint_refresh_icon,
};
use crate::home_cli::format::role_label;
use crate::theme;

pub(super) fn paint_secondary_icon_button(
    ui: &mut Ui,
    id_salt: &'static str,
    width: f32,
    label: &'static str,
    is_copy: bool,
    enabled: bool,
    highlight_green: bool,
) -> bool {
    let (_, rect) = ui.allocate_space(Vec2::new(width, 32.0));
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let mut resp = ui.interact(rect, Id::unique(id_salt), sense);
    if enabled {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));

    let hovered = resp.hovered();
    let fill = if enabled && hovered {
        theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.16)
    } else {
        theme::PANEL_BG_ALT()
    };
    let fg = match (highlight_green, enabled, hovered) {
        (true, _, _) => theme::PALETTE_GREEN(),
        (_, false, _) => theme::FG_DIM(),
        (_, true, true) => theme::FG(),
        (_, true, false) => theme::FG_SOFT(),
    };
    let p = ui.painter();
    paint_box(p, rect, 8, fill, theme::BORDER_SUBTLE());
    let galley = p.layout_no_wrap(label.to_owned(), FontId::proportional(12.5), fg);
    let x = rect.center().x - f32::midpoint(16.0, galley.size().x);
    let icon_c = Pos2::new(x + 5.0, rect.center().y);
    if is_copy {
        paint_copy_icon(p, icon_c, fg);
    } else {
        paint_refresh_icon(p, icon_c, fg);
    }
    p.galley(Pos2::new(x + 16.0, rect.center().y - galley.size().y * 0.5), galley, fg);
    enabled && resp.clicked()
}

pub(super) fn render_devices_section(
    ui: &mut Ui,
    home: &HomeUiState,
    show_add: bool,
    actions: &mut HomePopoverActions,
) {
    let devices: &[HomePairedDevice] = home.snapshot.as_ref().map_or(&[], |s| s.devices.as_slice());
    let now_ms = home.snapshot.as_ref().map_or(0, |s| s.now_ms);
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 8.0;
        ui.horizontal(|ui| {
            let hdr = RichText::new(format!("DEVICES  {}", devices.len()))
                .size(10.5)
                .strong()
                .color(theme::FG_DIM());
            ui.label(hdr);
            if !show_add {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    actions.open_add_device |= render_add_device_button(ui);
                });
            }
        });
        if devices.is_empty() {
            let empty_h = if show_add { 54.0 } else { 74.0 };
            let (r, _) = ui.allocate_exact_size(Vec2::new(GUIDED_INNER_WIDTH, empty_h), Sense::hover());
            let p = ui.painter();
            p.rect_filled(r, CornerRadius::same(10), theme::alpha(theme::BG_ELEVATED(), 140));
            paint_dashed_rect(p, r, 10.0, Stroke::new(1.0, theme::BORDER_STRONG()));
            let c = r.center();
            for (dy, text, sz, col) in [
                (-9.0, "No devices yet", 13.0, theme::FG_SOFT()),
                (10.0, "A device shows here when it pairs.", 12.0, theme::FG_DIM()),
            ] {
                p.text(
                    Pos2::new(c.x, c.y + dy),
                    Align2::CENTER_CENTER,
                    text,
                    FontId::proportional(sz),
                    col,
                );
            }
            return;
        }
        elevated_card_frame(Margin::ZERO).show(ui, |ui| {
            ui.set_width(GUIDED_INNER_WIDTH);
            ScrollArea::vertical()
                .id_salt("sync_home_devices_scroll")
                .max_height(if show_add { 144.0 } else { 228.0 })
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for (idx, dev) in devices.iter().enumerate() {
                        if idx > 0 {
                            let (sep, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
                            ui.painter().line_segment(
                                [
                                    Pos2::new(sep.min.x, sep.center().y),
                                    Pos2::new(sep.max.x, sep.center().y),
                                ],
                                Stroke::new(0.5, theme::alpha(theme::BORDER_SUBTLE(), 180)),
                            );
                        }
                        let revoking = home.revoking_ids.contains(&dev.device_id);
                        ui.push_id(&dev.device_id, |ui| {
                            if render_paired_device_row(ui, dev, now_ms, revoking) {
                                actions.revoke_device = Some(dev.device_id.clone());
                            }
                        });
                    }
                });
        });
    });
}

fn render_add_device_button(ui: &mut Ui) -> bool {
    let accent = theme::ACCENT();
    let galley = ui
        .painter()
        .layout_no_wrap("Add a device".to_owned(), FontId::proportional(12.5), accent);
    let (_, rect) = ui.allocate_space(Vec2::new(galley.size().x + 34.0, 28.0));
    let resp = ui
        .interact(rect, Id::unique("sync_home_open_add_device"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Add a device"));

    let tint = if resp.hovered() { 0.18 } else { 0.08 };
    let p = ui.painter();
    paint_box(
        p,
        rect,
        8,
        theme::blend(theme::PANEL_BG_ALT(), accent, tint),
        theme::blend(theme::BORDER_SUBTLE(), accent, 0.35),
    );
    let (c, st) = (Pos2::new(rect.min.x + 13.0, rect.center().y), Stroke::new(1.4, accent));
    p.line_segment([Pos2::new(c.x - 4.0, c.y), Pos2::new(c.x + 4.0, c.y)], st);
    p.line_segment([Pos2::new(c.x, c.y - 4.0), Pos2::new(c.x, c.y + 4.0)], st);
    p.galley(
        Pos2::new(rect.min.x + 22.0, rect.center().y - galley.size().y * 0.5),
        galley,
        accent,
    );
    resp.clicked()
}

fn rounded_button(text: RichText, fill: Option<Color32>, border: Option<Color32>, size: Vec2) -> egui::Button<'static> {
    let mut btn = egui::Button::new(text)
        .corner_radius(CornerRadius::same(8))
        .min_size(size);
    if let Some(f) = fill {
        btn = btn.fill(f);
    }
    if let Some(b) = border {
        btn = btn.stroke(Stroke::new(1.0, b));
    }
    btn
}

/// The role and the presence on one line, or on two lines when one line does not fit.
fn device_detail(ui: &Ui, role: &str, presence: &str) -> Arc<Galley> {
    let layout = |text| {
        ui.painter()
            .layout_no_wrap(text, FontId::proportional(12.5), theme::FG_SOFT())
    };
    let line = layout(format!("{role} · {presence}"));
    if line.size().x <= ui.available_width() {
        line
    } else {
        layout(format!("{role}\n{presence}"))
    }
}

/// The width that the text of a device row leaves free for **Revoke** and the gap before it.
const REVOKE_SPACE: f32 = 84.0;

fn render_paired_device_row(ui: &mut Ui, dev: &HomePairedDevice, now_ms: u64, revoking: bool) -> bool {
    let mut revoke_clicked = false;
    let name = if dev.display_name.trim().is_empty() {
        dev.device_id.as_str()
    } else {
        dev.display_name.as_str()
    };
    let lower = name.to_ascii_lowercase();
    let is_desktop = ["desktop", "studio", "mini", "workstation"]
        .iter()
        .any(|k| lower.contains(k));
    let presence = if dev.online {
        "Online".to_owned()
    } else {
        format_home_device_last_seen(now_ms, dev.last_seen_ms)
    };
    let dot_col = if dev.online {
        theme::PALETTE_GREEN()
    } else {
        theme::FG_DIM()
    };

    Frame::new().inner_margin(Margin::symmetric(12, 10)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            let (badge, _) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::hover());
            let p = ui.painter();
            paint_box(p, badge, 8, theme::PANEL_BG_ALT(), theme::BORDER_SUBTLE());
            if is_desktop {
                paint_desktop_icon(p, badge.center(), 0.95, theme::ACCENT());
            } else {
                paint_laptop_icon(p, badge.center(), 0.95, theme::ACCENT());
            }
            ui.vertical(|ui| {
                ui.set_max_width((ui.available_width() - REVOKE_SPACE).max(0.0));
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.add(Label::new(RichText::new(name).size(14.0).strong().color(theme::FG())).truncate());
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let (dot_r, _) = ui.allocate_exact_size(Vec2::new(7.0, 15.0), Sense::hover());
                    ui.painter().circle_filled(dot_r.center(), 3.0, dot_col);
                    ui.label(device_detail(ui, role_label(dev.role), &presence));
                });
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let btn = rounded_button(
                    RichText::new("Revoke").size(12.5).color(theme::FG_SOFT()),
                    Some(theme::PANEL_BG_ALT()),
                    Some(theme::BORDER_SUBTLE()),
                    Vec2::new(66.0, 28.0),
                );
                revoke_clicked = ui
                    .add_enabled(!revoking, btn)
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .clicked();
            });
        });
    });
    revoke_clicked
}

pub(super) fn render_stop_home_footer(
    ui: &mut Ui,
    confirm_stop: bool,
    online_count: usize,
    actions: &mut HomePopoverActions,
) {
    let red = theme::PALETTE_RED();
    if !confirm_stop {
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let btn =
                    egui::Button::new(RichText::new("Stop being home").size(12.5).strong().color(red)).frame(false);
                actions.ask_stop_home |= ui.add(btn).on_hover_cursor(CursorIcon::PointingHand).clicked();
            });
        });
        return;
    }
    let noun = if online_count == 1 { "device is" } else { "devices are" };
    let tail = if online_count == 0 { "" } else { " and will disconnect" };
    let prompt = format!("Stop being home? {online_count} {noun} online{tail}. Paired devices stay saved.");
    Frame::new()
        .fill(theme::alpha(red, 22))
        .corner_radius(CornerRadius::same(8))
        .stroke(Stroke::new(1.0, theme::alpha(red, 95)))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.add(Label::new(RichText::new(prompt).size(12.5).color(theme::FG())).wrap());
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let stop_btn = rounded_button(
                        RichText::new("Stop home").size(12.5).strong().color(theme::FG()),
                        Some(theme::blend(theme::PANEL_BG_ALT(), red, 0.24)),
                        Some(theme::blend(theme::BORDER_STRONG(), red, 0.68)),
                        Vec2::new(82.0, 26.0),
                    );
                    actions.confirm_stop_home |= ui.add(stop_btn).on_hover_cursor(CursorIcon::PointingHand).clicked();
                    let cancel_btn =
                        rounded_button(RichText::new("Cancel").size(12.5), None, None, Vec2::new(62.0, 26.0));
                    actions.cancel_stop_home |= ui.add(cancel_btn).on_hover_cursor(CursorIcon::PointingHand).clicked();
                });
            });
        });
}

#[cfg(test)]
mod tests {
    use egui::epaint::{ClippedShape, Shape};
    use egui::{CentralPanel, Context, Rect};
    use horizon_sync_protocol::pb::DeviceRole;

    use super::*;
    use crate::app::bootstrap::configure_fonts;
    use crate::app::sync::ui::popover::GUIDED_CONTENT_WIDTH;
    use crate::app::test_support::raw_input;

    fn text_rect(shapes: &[ClippedShape], part: &str) -> (Rect, bool) {
        shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                Shape::Text(text) if text.galley.job.text.contains(part) => {
                    Some((text.visual_bounding_rect(), text.galley.elided))
                }
                _ => None,
            })
            .expect("the row draws the text")
    }

    #[test]
    fn the_text_of_a_device_row_stays_clear_of_revoke() {
        let minute = 60_000;
        for (name, elided) in [
            ("work-laptop", false),
            ("a synthetic device with a very long name for one row", true),
        ] {
            let device = HomePairedDevice {
                device_id: "dev-synthetic".to_owned(),
                display_name: name.to_owned(),
                role: DeviceRole::ViewAndApprove,
                online: false,
                created_at_ms: minute,
                last_seen_ms: minute,
            };
            let ctx = Context::default();
            ctx.set_fonts(configure_fonts());
            let mut shapes = Vec::new();
            for _ in 0..2 {
                let mut out = ctx.run_ui(raw_input([GUIDED_CONTENT_WIDTH, 200.0], None), |ui| {
                    CentralPanel::no_frame().show(ui, |ui| {
                        render_paired_device_row(ui, &device, 60 * minute, false);
                    });
                });
                out.textures_delta.clear();
                shapes = out.shapes;
            }
            let (button, _) = text_rect(&shapes, "Revoke");
            let (seen, seen_elided) = text_rect(&shapes, "View & approve\nLast seen 59 minutes ago");
            let (title, title_elided) = text_rect(&shapes, name);
            assert!(!seen_elided, "the longest time shows in full");
            assert_eq!(title_elided, elided);
            for text in [seen, title] {
                assert!(text.right() + 12.0 <= button.left(), "{text:?} is clear of {button:?}");
            }
        }
    }
}
