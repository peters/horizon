use std::time::{Duration, Instant};

use egui::{
    Align2, Color32, ColorImage, Context, Frame, Label, RichText, Stroke, TextureHandle, TextureOptions, Ui, Vec2,
};
use horizon_core::personal_desktop::{Command, Failure, MAX_DEVICES, Mode, valid_name};
use horizon_core::sync::PairingQrMatrix;

use super::super::widgets;
use super::{Confirmation, Phase, Problem, RemoteDesktop};
use crate::theme;

#[cfg(target_os = "linux")]
const PERMISSIONS: &str = "In GNOME on Wayland, select one screen and choose Remember This Selection. For control, also allow the keyboard and pointer.";
#[cfg(target_os = "macos")]
const PERMISSIONS: &str = "This Mac shares its main display. In System Settings → Privacy & Security, allow screen recording and, for control, Accessibility.";

const NETWORK: &str =
    "Connect both devices to your own Tailscale network. You can get Tailscale at tailscale.com/download.";

impl Problem {
    fn message(self) -> &'static str {
        match self {
            Self::Missing => "Horizon could not start the desktop helper. Reinstall the complete Horizon app.",
            Self::Closed => "The desktop helper stopped. Check this computer before you try again.",
            Self::Host(reason) => match reason {
                Failure::Network => "Check your Tailscale connection. Make sure no other app is using TCP port 33589.",
                Failure::Busy => "Another session is open. Close it before you try again.",
                #[cfg(target_os = "linux")]
                Failure::Permission => {
                    "Check that the desktop is unlocked. If GNOME lost the saved screen choice, turn off Remote Desktop, turn it on again and pair your devices again."
                }
                #[cfg(target_os = "macos")]
                Failure::Permission => PERMISSIONS,
                Failure::Storage => {
                    "Check the saved desktop identity and permission to read and write private files in your home folder."
                }
                Failure::Expired => "This invitation expired. Create a new QR code.",
                Failure::Invalid => "The request was invalid. Check the name or create a new invitation.",
                Failure::Unavailable => "Desktop sharing is unavailable. Check your desktop session and permissions.",
                Failure::Full => "Remove a paired device before you add another one.",
            },
        }
    }
}

fn note(ui: &mut Ui, message: &str) {
    ui.add(Label::new(RichText::new(message).size(13.0).color(theme::FG_SOFT())).wrap());
}

fn access(mode: Mode) -> &'static str {
    match mode {
        Mode::View => "View only",
        Mode::Control => "View and control",
    }
}

impl RemoteDesktop {
    pub(in crate::app::settings) fn render(&mut self, ui: &mut Ui) {
        if matches!(self.phase, Phase::Dormant) {
            self.start(ui.ctx(), false);
        }
        let width = ui.available_width().clamp(1.0, 680.0);
        ui.vertical(|ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 14.0;
            if let Some(problem) = self.problem {
                ui.add(Label::new(RichText::new(problem.message()).color(theme::PALETTE_RED())).wrap());
            }
            match &self.phase {
                Phase::Dormant | Phase::Starting => note(ui, "Checking this computer…"),
                Phase::Offline => {
                    if widgets::secondary_button(ui, "Try again").clicked() {
                        self.start(ui.ctx(), false);
                    }
                }
                Phase::Enabling(_) => {
                    widgets::card(ui, "ALLOW SCREEN SHARING", None, |ui, scope| {
                        scope.note_row(ui, PERMISSIONS);
                        scope.note_row(ui, "Cancel in the system dialog if you want to stop.");
                    });
                }
                Phase::Inviting | Phase::Scan(..) | Phase::Compare(..) => self.invitation(ui),
                Phase::Waiting => note(ui, "Updating access…"),
                Phase::Idle => {
                    if let Some(mode) = self.mode {
                        self.enabled(ui, mode);
                    } else {
                        self.setup(ui);
                    }
                }
            }
        });
    }

    fn setup(&mut self, ui: &mut Ui) {
        let mut status = |ui: &mut Ui| widgets::status_tag(ui, "Off", theme::FG_SOFT());
        widgets::card(ui, "THIS COMPUTER", Some(&mut status), |ui, scope| {
            scope.note_row(ui, NETWORK);
            scope.setting_row(
                ui,
                "Allow control",
                "Off means view only. Turn this on to also allow keyboard and pointer input.",
                None,
                40.0,
                |ui| {
                    widgets::toggle_switch(ui, &mut self.control, "Allow control");
                },
            );
            scope.body_row(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 10.0;
                note(ui, PERMISSIONS);
                note(
                    ui,
                    "Paired devices can reconnect while Horizon runs and this computer is unlocked. \
                     They can see all windows on the selected screen.",
                );
                if widgets::primary_button(ui, "Turn on", true).clicked() {
                    self.send(Command::Enable(if self.control { Mode::Control } else { Mode::View }));
                }
            });
        });
    }

    fn enabled(&mut self, ui: &mut Ui, mode: Mode) {
        let mut status = |ui: &mut Ui| widgets::status_tag(ui, "On", theme::PALETTE_GREEN());
        widgets::card(ui, "THIS COMPUTER", Some(&mut status), |ui, scope| {
            if matches!(self.confirmation, Some(Confirmation::Disable)) {
                scope.body_row(ui, |ui| {
                    note(ui, "Turn off Remote Desktop? This stops sharing, removes all pairings and clears saved permission.");
                    ui.add_space(10.0);
                    self.confirm(ui, "Turn off and remove all", Command::Disable);
                });
            } else {
                scope.setting_row(
                    ui,
                    access(mode),
                    "To change access, turn off Remote Desktop and pair your devices again.",
                    None,
                    84.0,
                    |ui| {
                        if widgets::danger_button(ui, "Turn off").clicked() {
                            self.confirmation = Some(Confirmation::Disable);
                        }
                    },
                );
            }
        });
        if matches!(self.confirmation, Some(Confirmation::Disable)) {
            return;
        }
        if self.active.is_none() && self.devices.len() < MAX_DEVICES {
            widgets::card(ui, "PAIR A DEVICE", None, |ui, scope| {
                scope.body_row(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;
                    let title = ui.label("Computer name");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.name)
                            .char_limit(48)
                            .desired_width(ui.available_width()),
                    )
                    .labelled_by(title.id);
                    let valid = valid_name(self.name.trim());
                    if !valid {
                        note(ui, "Use a name of 1–48 bytes without control characters.");
                    }
                    if widgets::primary_button(ui, "Create QR code", valid).clicked() {
                        self.send(Command::Invite(self.name.trim().to_owned()));
                    }
                });
            });
        }
        self.device_list(ui);
    }

    fn device_list(&mut self, ui: &mut Ui) {
        widgets::card(ui, "PAIRED DEVICES", None, |ui, scope| {
            if self.devices.is_empty() {
                scope.note_row(ui, "No devices yet. Scan a QR code to add your first device.");
            }
            let mut remove = None;
            for id in &self.devices {
                let active = self.active.as_ref() == Some(id);
                let label = if active { "Sharing now" } else { "Paired" };
                ui.push_id(id, |ui| {
                    scope.setting_row(ui, id, label, None, 84.0, |ui| {
                        if widgets::danger_button(ui, "Remove").clicked() {
                            remove = Some(id.clone());
                        }
                    });
                });
            }
            if let Some(id) = remove {
                self.confirmation = Some(Confirmation::Remove(id));
            }
            if let Some(Confirmation::Remove(id)) = &self.confirmation {
                let id = id.clone();
                scope.body_row(ui, |ui| {
                    note(ui, &format!("Remove {id}? This device must pair again to reconnect."));
                    ui.add_space(10.0);
                    self.confirm(ui, "Remove device", Command::Revoke(id));
                });
            }
        });
    }

    fn confirm(&mut self, ui: &mut Ui, label: &str, action: Command) {
        ui.horizontal_wrapped(|ui| {
            if widgets::danger_button(ui, label).clicked() {
                self.send(action);
            }
            if widgets::secondary_button(ui, "Cancel").clicked() {
                self.confirmation = None;
            }
        });
    }

    fn invitation(&mut self, ui: &mut Ui) {
        let comparing = matches!(self.phase, Phase::Compare(..));
        let title = if comparing {
            "COMPARE THE NUMBERS"
        } else {
            "SCAN WITH YOUR DEVICE"
        };
        widgets::card(ui, title, None, |ui, scope| {
            scope.body_row(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 10.0;
                let mut action = None;
                match &self.phase {
                    Phase::Scan(texture, _) => {
                        note(
                            ui,
                            "On your phone or tablet, open My computers → Add computer. Scan this private QR code.",
                        );
                        ui.vertical_centered(|ui| {
                            let side = texture.resolution_vec2().x;
                            let width = ui.available_width().min(248.0);
                            let scale = (width / side).floor().max(1.0);
                            let response = ui.image((texture.id(), Vec2::splat(side * scale)));
                            response
                                .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, "Desktop QR code"));
                        });
                    }
                    Phase::Compare(number, _) => {
                        note(
                            ui,
                            "Allow this device only if both screens show the same number. Otherwise, select Cancel.",
                        );
                        ui.label(RichText::new(number.as_str()).monospace().size(32.0).strong());
                        if let Some(mode) = self.mode {
                            widgets::status_tag(ui, access(mode), theme::ACCENT());
                        }
                    }
                    _ => note(ui, "Creating a private invitation…"),
                }
                if let Some(end) = self.phase.expires() {
                    let remaining = end.saturating_duration_since(Instant::now());
                    ui.ctx().request_repaint_after(remaining.min(Duration::from_secs(1)));
                    note(ui, &format!("Expires in {} s", remaining.as_secs() + 1));
                }
                ui.horizontal_wrapped(|ui| {
                    if let Phase::Compare(number, end) = &self.phase
                        && widgets::primary_button(ui, "Allow", Instant::now() < *end).clicked()
                    {
                        action = Some(Command::Allow(number.clone()));
                    }
                    if widgets::secondary_button(ui, "Cancel").clicked() {
                        action = Some(Command::Cancel);
                    }
                });
                if let Some(command) = action {
                    self.send(command);
                }
            });
        });
    }

    pub(in crate::app) fn show_status(&mut self, ctx: &Context, settings: Option<egui::Rect>) {
        if self.active.is_none() {
            return;
        }
        let compact = settings.is_some_and(|panel| panel.left() - crate::app::SIDEBAR_WIDTH < 230.0);
        let area = egui::Area::new(egui::Id::unique(("remote_desktop_active", compact)));
        let top = crate::app::TOOLBAR_HEIGHT + 6.0;
        let area = if let Some(panel) = settings {
            area.pivot(Align2::RIGHT_TOP)
                .fixed_pos(egui::pos2(panel.left() - 4.0, top))
        } else {
            area.anchor(Align2::CENTER_TOP, [0.0, top])
        };
        area.fade_in(false).order(egui::Order::Tooltip).show(ctx, |ui| {
            Frame::NONE
                .fill(theme::PANEL_BG())
                .stroke(Stroke::new(1.0, theme::PALETTE_RED()))
                .corner_radius(10)
                .inner_margin(if compact { 0 } else { 6 })
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if !compact {
                            ui.label(RichText::new("Sharing screen").color(theme::FG()).strong());
                        }
                        if widgets::danger_button(ui, "Stop sharing").clicked() {
                            self.send(Command::Stop);
                        }
                    });
                });
        });
    }
}

/// Upload only once, without the invitation in the texture name or an egui ID.
pub(super) fn texture(ctx: &Context, matrix: &PairingQrMatrix) -> TextureHandle {
    let side = matrix.total_size();
    let mut image = ColorImage::filled([side, side], Color32::WHITE);
    for y in 0..side {
        for x in 0..side {
            if matrix.is_dark_with_quiet_zone(x, y) {
                image[(x, y)] = Color32::BLACK;
            }
        }
    }
    ctx.load_texture("desktop_invitation", image, TextureOptions::NEAREST)
}
