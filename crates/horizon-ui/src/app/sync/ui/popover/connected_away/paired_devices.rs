//! The other paired away devices of the home for guided screen `A3`, with **Remove** on each.

use std::time::Duration;

use egui::{
    Align, Button, Context, CornerRadius, CursorIcon, Frame, Id, Label, Layout, Margin, RichText, ScrollArea, Sense,
    Stroke, Ui, Vec2,
};
use horizon_core::sync::{HomeAwayDevice, PairedDevicesView};

use super::super::GUIDED_CONTENT_WIDTH;
use super::dismissed::{paint_count_pill, paint_fold_mark};
use super::{paint_thin_divider, subtle_button};
use crate::app::HorizonApp;
use crate::app::sync::home_ctrl::format_home_device_last_seen;
use crate::home_cli::format::role_label;
use crate::theme;

const REPLY_POLL: Duration = Duration::from_millis(100);
const LIST_POLL: Duration = Duration::from_secs(1);

pub(super) enum Choice {
    Ask(String, u64),
    Cancel,
    Remove(String, u64),
}

/// Shows the other devices of the connected home and keeps the list fresh while the popover is open.
pub(super) fn show(app: &HorizonApp, ui: &mut Ui, home_name: &str) -> Option<Choice> {
    let view = poll(app, ui.ctx())?;
    render(ui, &view, home_name, app.sync.away.confirm_remove_device.as_ref())
}

fn poll(app: &HorizonApp, ctx: &Context) -> Option<PairedDevicesView> {
    let sub = app.sync.pub_sub.1.as_ref()?;
    sub.refresh_paired_devices();
    let view = sub.paired_devices()?;
    let waits = view.list.is_none() || view.removing.is_some();
    ctx.request_repaint_after(if waits { REPLY_POLL } else { LIST_POLL });
    Some(view)
}

pub(super) fn apply(app: &mut HorizonApp, choice: Choice) {
    app.sync.away.confirm_remove_device = None;
    match choice {
        Choice::Ask(id, paired_at_ms) => app.sync.away.confirm_remove_device = Some((id, paired_at_ms)),
        Choice::Cancel => {}
        Choice::Remove(id, paired_at_ms) => {
            if let Some(sub) = &app.sync.pub_sub.1 {
                let _ = sub.remove_paired_device(&id, paired_at_ms);
            }
        }
    }
}

/// One row for the other devices. A click on its label, count pill, or chevron opens the list.
fn render(
    ui: &mut Ui,
    view: &PairedDevicesView,
    home_name: &str,
    confirming: Option<&(String, u64)>,
) -> Option<Choice> {
    let list = view.list.as_deref()?;
    let others: Vec<&HomeAwayDevice> = list.devices.iter().filter(|d| !d.this_device).collect();
    if others.is_empty() {
        return None;
    }
    paint_thin_divider(ui);
    let mut choice = None;
    if render_fold_row(ui, others.len()) {
        if let Some(problem) = view.problem {
            let text = RichText::new(problem.to_string())
                .size(11.5)
                .color(theme::PALETTE_RED());
            ui.add(Label::new(text).wrap());
        }
        ScrollArea::vertical()
            .id_salt("a3_paired_devices")
            .max_height(180.0)
            .show(ui, |ui| {
                ui.set_width(GUIDED_CONTENT_WIDTH);
                for device in others {
                    let picked = ui.push_id(&device.device_id, |ui| {
                        let asks =
                            confirming.is_some_and(|(id, at)| *id == device.device_id && *at == device.paired_at_ms);
                        if asks && view.removing.is_none() {
                            render_confirmation(ui, device, home_name)
                        } else {
                            render_device(ui, device, list.server_time_ms, view.removing.as_deref())
                        }
                    });
                    choice = picked.inner.or(choice.take());
                }
            });
    }
    choice
}

fn render_fold_row(ui: &mut Ui, count: usize) -> bool {
    let open_id = Id::unique("a3_paired_devices_open");
    let mut open = ui.data(|data| data.get_temp::<bool>(open_id)).unwrap_or(false);
    ui.allocate_ui_with_layout(
        Vec2::new(GUIDED_CONTENT_WIDTH, 26.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            let label = Button::new(RichText::new("Other devices").size(12.5).color(theme::FG_SOFT())).frame(false);
            open ^= ui.add(label).on_hover_cursor(CursorIcon::PointingHand).clicked();
            open ^= paint_count_pill(ui, count);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (rect, response) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::click());
                let response = response.on_hover_cursor(CursorIcon::PointingHand);
                let spoken = if open {
                    "Hide other devices"
                } else {
                    "Show other devices"
                };
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, spoken));
                paint_fold_mark(ui, rect, open, response.hovered());
                open ^= response.clicked();
            });
        },
    );
    ui.data_mut(|data| data.insert_temp(open_id, open));
    open
}

fn device_name(device: &HomeAwayDevice) -> &str {
    if device.display_name.is_empty() {
        &device.device_id
    } else {
        &device.display_name
    }
}

fn render_device(ui: &mut Ui, device: &HomeAwayDevice, now_ms: u64, removing: Option<&str>) -> Option<Choice> {
    let presence = if device.online {
        "Online".to_owned()
    } else {
        format_home_device_last_seen(now_ms, device.last_seen_ms)
    };
    let mut choice = None;
    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width(), 38.0),
        Layout::right_to_left(Align::Center),
        |ui| {
            let label = if removing == Some(device.device_id.as_str()) {
                "Removing…"
            } else {
                "Remove"
            };
            let button = ui
                .add_enabled(removing.is_none(), subtle_button(label, 11.5))
                .on_hover_cursor(CursorIcon::PointingHand);
            if button.clicked() {
                choice = Some(Choice::Ask(device.device_id.clone(), device.paired_at_ms));
            }
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.add_space(3.0);
                let name = RichText::new(device_name(device)).size(13.0).color(theme::FG());
                ui.add(Label::new(name).truncate());
                let line = format!("{} · {presence}", role_label(device.role));
                let color = if device.online {
                    theme::PALETTE_GREEN()
                } else {
                    theme::FG_DIM()
                };
                ui.add(Label::new(RichText::new(line).size(11.5).color(color)).truncate());
            });
        },
    );
    choice
}

fn render_confirmation(ui: &mut Ui, device: &HomeAwayDevice, home_name: &str) -> Option<Choice> {
    let red = theme::PALETTE_RED();
    let mut choice = None;
    Frame::new()
        .fill(theme::alpha(red, 22))
        .corner_radius(CornerRadius::same(10))
        .stroke(Stroke::new(1.0, theme::alpha(red, 90)))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(GUIDED_CONTENT_WIDTH - 20.0);
            ui.spacing_mut().item_spacing.y = 6.0;
            let title = format!("Remove {}?", device_name(device));
            ui.add(Label::new(RichText::new(title).size(13.0).strong().color(theme::FG())).wrap());
            let body = format!(
                "It loses access to {home_name} at once. Nothing on the device is deleted. \
                 To use it again, pair it with a new code."
            );
            ui.add(Label::new(RichText::new(body).size(12.5).color(theme::FG_SOFT())).wrap());
            let row = Vec2::new(ui.available_width(), ui.spacing().interact_size.y);
            ui.allocate_ui_with_layout(row, Layout::right_to_left(Align::Center), |ui| {
                let remove = Button::new(RichText::new("Remove device").size(12.5).strong().color(theme::BG()))
                    .fill(red)
                    .corner_radius(CornerRadius::same(8));
                if ui.add(remove).on_hover_cursor(CursorIcon::PointingHand).clicked() {
                    choice = Some(Choice::Remove(device.device_id.clone(), device.paired_at_ms));
                }
                let cancel = ui.add(subtle_button("Cancel", 12.0));
                if cancel.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                    choice = Some(Choice::Cancel);
                }
            });
        });
    choice
}
