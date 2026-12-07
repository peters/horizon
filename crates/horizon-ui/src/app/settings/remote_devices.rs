use egui::{Align, Layout, RichText, Sense, Stroke, Ui, Vec2};

use super::widgets;
use crate::theme;

const DEVICES_MAX_WIDTH: f32 = 760.0;
const DEVICES_INTRO_NOTE: &str = "Your Apple TVs are remembered here, ready for the next cast.";
const DEVICES_FOOTER_NOTE: &str = "One session per Apple TV. Each TV can be managed independently.";
const DEVICES_EMPTY_NOTE: &str =
    "Use the cast icon on a panel or workspace to pair an Apple TV. It will appear here automatically.";

pub(super) struct Device {
    pub id: String,
    pub name: String,
    pub available: bool,
    pub busy: bool,
}

pub(super) enum Action {
    Refresh,
    Forget(String),
}

#[derive(Default)]
pub(super) struct RemoteDevicesPanel {
    pub devices: Vec<Device>,
    pub error: Option<String>,
    pub store_error: Option<String>,
    pub loading: bool,
    pub action: Option<Action>,
    confirming: Option<String>,
}

impl RemoteDevicesPanel {
    pub(super) fn render(&mut self, ui: &mut Ui) {
        let content_width = ui.available_width().clamp(1.0, DEVICES_MAX_WIDTH);
        let mut refresh_clicked = false;

        ui.allocate_ui_with_layout(Vec2::new(content_width, 0.0), Layout::top_down(Align::LEFT), |ui| {
            ui.set_width(content_width);

            let mut header_action = |ui: &mut Ui| {
                if widgets::secondary_button(ui, "Refresh").clicked() {
                    refresh_clicked = true;
                }
            };

            widgets::card(ui, "PAIRED DEVICES", Some(&mut header_action), |ui, scope| {
                scope.note_row(ui, DEVICES_INTRO_NOTE);

                if let Some(error) = self.error.as_ref().or(self.store_error.as_ref()) {
                    scope.body_row(ui, |ui| {
                        ui.add(egui::Label::new(RichText::new(error).color(theme::PALETTE_RED()).size(12.0)).wrap());
                    });
                }

                if self.loading && self.devices.is_empty() {
                    scope.body_row(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.add(
                                egui::Label::new(
                                    RichText::new("Loading paired devices…")
                                        .color(theme::FG_SOFT())
                                        .size(12.0),
                                )
                                .wrap(),
                            );
                        });
                    });
                } else if self.devices.is_empty() {
                    render_empty_state(ui, scope);
                }

                for device in &self.devices {
                    render_device_row(ui, scope, device, &mut self.confirming, &mut self.action);
                }

                scope.note_row(ui, DEVICES_FOOTER_NOTE);
            });
        });

        if refresh_clicked {
            self.action = Some(Action::Refresh);
        }
    }
}

fn render_empty_state(ui: &mut Ui, scope: &mut widgets::CardScope) {
    scope.body_row(ui, |ui| {
        let inner_width = ui.available_width().max(1.0);
        ui.add_space(12.0);
        ui.vertical_centered(|ui| {
            tv_icon(ui, false);
            ui.add_space(10.0);
            ui.label(
                RichText::new("Your next big screen")
                    .size(15.0)
                    .strong()
                    .color(theme::FG()),
            );
        });
        ui.add_space(6.0);
        ui.allocate_ui_with_layout(Vec2::new(inner_width, 0.0), Layout::top_down(Align::LEFT), |ui| {
            ui.set_width(inner_width);
            ui.add(egui::Label::new(RichText::new(DEVICES_EMPTY_NOTE).color(theme::FG_SOFT()).size(12.0)).wrap());
        });
        ui.add_space(12.0);
    });
}

fn render_device_row(
    ui: &mut Ui,
    scope: &mut widgets::CardScope,
    device: &Device,
    confirming: &mut Option<String>,
    action: &mut Option<Action>,
) {
    scope.body_row(ui, |ui| {
        ui.push_id(&device.id, |ui| {
            let inner_width = ui.available_width().max(1.0);
            let confirming_this = confirming.as_deref() == Some(&device.id);

            if inner_width >= 420.0 && !confirming_this {
                ui.horizontal(|ui| {
                    ui.set_width(inner_width);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::danger_button_enabled(ui, "Forget pairing", !device.busy).clicked() {
                            *confirming = Some(device.id.clone());
                        }
                        let remaining = (ui.available_width() - 12.0).max(1.0);
                        ui.allocate_ui_with_layout(Vec2::new(remaining, 0.0), Layout::top_down(Align::LEFT), |ui| {
                            ui.set_width(remaining);
                            render_device_identity(ui, device);
                        });
                    });
                });
            } else {
                render_device_identity(ui, device);
                if !confirming_this {
                    ui.add_space(8.0);
                    if widgets::danger_button_enabled(ui, "Forget pairing", !device.busy).clicked() {
                        *confirming = Some(device.id.clone());
                    }
                }
            }

            if confirming_this {
                ui.add_space(10.0);
                ui.add(
                    egui::Label::new(
                        RichText::new("You will need the TV's code to pair again.")
                            .color(theme::FG_SOFT())
                            .size(12.0),
                    )
                    .wrap(),
                );
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                    if widgets::danger_button_enabled(ui, "Forget pairing", !device.busy).clicked() {
                        *action = Some(Action::Forget(device.id.clone()));
                        *confirming = None;
                    }
                    if widgets::secondary_button(ui, "Cancel").clicked() {
                        *confirming = None;
                    }
                });
            }

            if device.busy {
                ui.add_space(6.0);
                ui.add(
                    egui::Label::new(
                        RichText::new("Stop this TV's session before forgetting its pairing.")
                            .color(theme::FG_SOFT())
                            .size(12.0),
                    )
                    .wrap(),
                );
            }
        });
    });
}

fn render_device_identity(ui: &mut Ui, device: &Device) {
    ui.horizontal(|ui| {
        tv_icon(ui, device.busy);
        ui.add_space(8.0);
        ui.vertical(|ui| {
            ui.add(egui::Label::new(RichText::new(&device.name).size(13.0).strong().color(theme::FG())).wrap());
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                widgets::status_tag(ui, "Apple TV · Paired", theme::FG_SOFT());
                let (text, color) = if device.busy {
                    ("In use", theme::ACCENT())
                } else if device.available {
                    ("Discovered on network", theme::PALETTE_GREEN())
                } else {
                    ("Saved pairing", theme::FG_SOFT())
                };
                widgets::status_tag(ui, text, color);
            });
        });
    });
}

fn tv_icon(ui: &mut Ui, active: bool) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(36.0, 36.0), Sense::hover());
    let color = if active { theme::ACCENT() } else { theme::FG_SOFT() };
    let screen = egui::Rect::from_min_size(rect.min + Vec2::new(2.0, 5.0), Vec2::new(32.0, 22.0));
    ui.painter().rect(
        screen,
        4.0,
        theme::PANEL_BG_ALT(),
        Stroke::new(1.5, color),
        egui::StrokeKind::Inside,
    );
    ui.painter().line_segment(
        [
            rect.center() + Vec2::new(0.0, 10.0),
            rect.center() + Vec2::new(0.0, 15.0),
        ],
        Stroke::new(1.5, color),
    );
    ui.painter().line_segment(
        [
            rect.center() + Vec2::new(-6.0, 15.0),
            rect.center() + Vec2::new(6.0, 15.0),
        ],
        Stroke::new(1.5, color),
    );
}
