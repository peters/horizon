//! A person can watch the same one-shot desktop on the board or through Sync.
use super::{DeviceUiState, Status};
use appctl_vnc::InputEvent;
use egui::{ColorImage, Context, Ui};
use horizon_core::{AttendedDesktop, DesktopTarget, DeviceInput, DeviceInputCommand, DevicePanelState};
use std::sync::Arc;

const LOCAL_FPS: u32 = 30;

impl DeviceUiState {
    pub(super) fn begin_attended(&mut self, ctx: &Context, device: &DevicePanelState, target: DesktopTarget) {
        self.initialized = true;
        self.connection_generation = 1;
        self.status = Status::Connecting;
        let ctx = ctx.clone();
        let wake = Arc::new(move || ctx.request_repaint());
        self.attended = Some(AttendedDesktop::start(
            target,
            device.input == DeviceInput::Accepted,
            Arc::clone(device.bridge()),
            wake,
        ));
    }

    pub(super) fn sync_attended_status(&mut self) -> bool {
        let Some(session) = self.attended.as_ref() else {
            return false;
        };
        if session.stopped() {
            let error = session.error();
            self.disconnect();
            if let Some(message) = error {
                self.status = Status::disconnected(message);
            }
            return true;
        }
        if session.connected() && !matches!(self.status, Status::Connected) {
            self.status = Status::Connected;
            return true;
        }
        false
    }

    pub(super) fn forget_attended_frame(&mut self) {
        self.texture = None;
        self.desktop = None;
        self.image.received = false;
        self.image.displayed = false;
        self.image.previous_displayed = false;
        self.interact = false;
        self.release_input();
    }

    fn upload_attended(&mut self, ctx: &Context) {
        let Some(session) = &self.attended else { return };
        if !self.previous_rendered {
            session.set_local_fps(LOCAL_FPS);
        }
        let Some(frame) = session.latest_frame() else {
            if self.texture.is_some() {
                self.forget_attended_frame();
            }
            return;
        };
        if self.texture.is_some() && self.image.sequence == frame.seq {
            return;
        }
        let size = [frame.width as usize, frame.height as usize];
        let image = ColorImage::from_rgba_unmultiplied(size, &frame.rgba);
        if self.upload_displayed(ctx, image) {
            self.empty_desktop = false;
            self.desktop = Some(size);
            self.image.received = true;
            self.image.sequence = frame.seq;
            self.image.received_sequence = frame.seq;
            self.image.last_uploaded = Some(std::time::Instant::now());
        }
    }

    pub(super) fn show_attended(
        &mut self,
        ui: &mut Ui,
        device: &DevicePanelState,
        interactive: bool,
        pointer_interactive: bool,
    ) {
        self.sync_attended_status();
        self.upload_attended(ui.ctx());
        let managed = matches!(device.desktop_target, Some(DesktopTarget::Managed(_)));
        ui.horizontal_wrapped(|ui| {
            ui.strong(if managed {
                "Managed desktop"
            } else {
                device
                    .display_name(self.server.name.as_deref())
                    .unwrap_or("Shared desktop")
            });
            if self.attended.is_some() && ui.add_enabled(interactive, egui::Button::new("Stop sharing")).clicked() {
                self.disconnect();
            }
        });
        match &self.status {
            Status::Connecting => {
                ui.label(if managed {
                    "Connecting to the managed desktop…"
                } else {
                    "Waiting for the person at the computer to share a screen…"
                });
            }
            Status::Disconnected { message, .. } => {
                ui.label(message.as_str());
            }
            Status::Stopped => {
                ui.label("Sharing stopped. Request a new session to connect again.");
            }
            Status::Connected if self.texture.is_none() => {
                ui.label("Screen shared. Waiting for the first frame…");
            }
            Status::Connected => {
                ui.add_enabled_ui(interactive, |ui| {
                    ui.horizontal(|ui| {
                        self.controls.zoom_dropdown(ui, true);
                        if device.input == DeviceInput::Accepted {
                            self.interact_toggle(ui, device.input);
                        } else {
                            ui.label("View only");
                        }
                    });
                });
                ui.separator();
                let view = self.show_image(ui, self.interact && interactive, pointer_interactive);
                if pointer_interactive {
                    self.handle_zoom_gesture(ui, view);
                }
            }
        }
    }
}

pub(super) fn input_command(event: InputEvent) -> DeviceInputCommand {
    match event {
        InputEvent::Key { keysym, down } => DeviceInputCommand::Key { keysym, down },
        InputEvent::Pointer { x, y, buttons } => {
            let delta_x = i32::from(buttons & 32 != 0) - i32::from(buttons & 64 != 0);
            let delta_y = i32::from(buttons & 8 != 0) - i32::from(buttons & 16 != 0);
            if delta_x == 0 && delta_y == 0 {
                DeviceInputCommand::Pointer {
                    x,
                    y,
                    button_mask: buttons & 7,
                }
            } else {
                DeviceInputCommand::Scroll { x, y, delta_x, delta_y }
            }
        }
    }
}
