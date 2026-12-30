//! The owner holds the approval. Only an explicit local watch can receive pixels.
use super::{DeviceUiState, ImageDisplay, Status};
use appctl_vnc::InputEvent;
use egui::{ColorImage, Context, Ui};
use horizon_core::{
    DesktopTarget, DeviceEventWaker, DeviceInput, DeviceInputCommand, DevicePanelState, DirectDesktop,
    DirectDesktopHandle, DirectDesktopProgress, LocalDirectDesktop,
};
use std::sync::Arc;

enum OwnerAction {
    Open,
    Close,
    Stop,
}

fn waker(ctx: &Context) -> DeviceEventWaker {
    let viewport = ctx.viewport_id();
    let ctx = ctx.clone();
    Arc::new(move || ctx.request_repaint_of(viewport))
}

fn owner_controls(
    ui: &mut Ui,
    device: &DevicePanelState,
    interactive: bool,
    owner: Option<DirectDesktopProgress>,
    here: bool,
) -> Option<OwnerAction> {
    let mut action = None;
    ui.horizontal_wrapped(|ui| {
        if let Some(DesktopTarget::Managed(id)) = &device.desktop_target {
            ui.strong("Managed desktop");
            ui.monospace(id.as_str());
        } else {
            ui.strong(device.display_name(None).unwrap_or("Shared desktop"));
        }
        let Some(owner) = owner else {
            return;
        };
        if owner.connected {
            if here {
                if ui.add_enabled(interactive, egui::Button::new("Close here")).clicked() {
                    action = Some(OwnerAction::Close);
                }
            } else if ui
                .add_enabled(interactive && !owner.granted, egui::Button::new("Open here"))
                .clicked()
            {
                action = Some(OwnerAction::Open);
            }
        }
        if ui.add_enabled(interactive, egui::Button::new("Stop sharing")).clicked() {
            action = Some(OwnerAction::Stop);
        }
    });
    action
}

impl DeviceUiState {
    pub(super) fn begin_attended(&mut self, ctx: &Context, device: &DevicePanelState, target: DesktopTarget) {
        self.initialized = true;
        self.connection_generation = 1;
        self.status = Status::Connecting;
        self.attended = Some(DirectDesktop::connect(
            target,
            device.input == DeviceInput::Accepted,
            waker(ctx),
        ));
    }

    pub(crate) fn direct_desktop_handle(&self) -> Option<DirectDesktopHandle> {
        self.attended
            .as_ref()
            .filter(|s| !s.stopped())
            .map(DirectDesktop::handle)
    }

    pub(super) fn sync_attended_status(&mut self) -> bool {
        let Some(owner) = self.attended.as_ref() else {
            return false;
        };
        if owner.stopped() {
            let error = owner.error();
            self.disconnect();
            if let Some(message) = error {
                self.status = Status::disconnected(message);
            }
            return true;
        }
        let connected = owner.connected();
        if self.local_viewer.as_ref().is_some_and(LocalDirectDesktop::stopped) {
            self.close_here();
            self.local_view_failed = true;
        }
        if connected && !matches!(self.status, Status::Connected) {
            self.status = Status::Connected;
            return true;
        }
        false
    }

    fn open_here(&mut self, ctx: &Context, control: bool) {
        if self.local_viewer.is_some() {
            return;
        }
        let (Some(owner), Some(video)) = (&self.attended, &self.local_video) else {
            return;
        };
        let progress = owner.progress();
        if !progress.connected || progress.granted {
            return;
        }
        self.local_view_failed = false;
        self.local_viewer = Some(LocalDirectDesktop::start(
            owner.handle(),
            control && progress.control,
            video.clone(),
            waker(ctx),
        ));
    }

    pub(super) fn close_here(&mut self) {
        self.release_input();
        if let Some(viewer) = self.local_viewer.take() {
            viewer.close();
        }
        self.texture = None;
        self.desktop = None;
        self.image = ImageDisplay::default();
        self.interact = false;
        self.pending_scroll = None;
        self.zoom_anchor = None;
        self.image_body = None;
    }

    fn upload_local(&mut self, ctx: &Context) {
        let Some(viewer) = &self.local_viewer else {
            return;
        };
        let Some(frame) = viewer.latest_frame() else {
            if self.texture.is_some() {
                self.close_here();
                self.local_view_failed = true;
            }
            return;
        };
        if self.texture.is_some() && self.image.sequence == frame.seq {
            return;
        }
        let size = [frame.width as usize, frame.height as usize];
        let image = ColorImage::from_rgba_premultiplied(size, &frame.rgba);
        if self.upload_displayed(ctx, image) {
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
        if ui.is_sizing_pass() {
            return;
        }
        if !ui.is_rect_visible(ui.available_rect_before_wrap()) || ui.input(|i| i.viewport().minimized.unwrap_or(false))
        {
            if self.local_viewer.is_some() {
                self.close_here();
            }
            return;
        }
        let owner = self.attended.as_ref().map(DirectDesktop::progress);
        let control = device.input == DeviceInput::Accepted && owner.is_some_and(|s| s.control);
        if owner.is_some_and(|s| s.connected) && std::mem::take(&mut self.open_when_ready) {
            self.open_here(ui.ctx(), control);
        }
        match owner_controls(ui, device, interactive, owner, self.local_viewer.is_some()) {
            Some(OwnerAction::Open) => self.open_here(ui.ctx(), control),
            Some(OwnerAction::Close) => self.close_here(),
            Some(OwnerAction::Stop) => self.disconnect(),
            None => {}
        }
        self.upload_local(ui.ctx());
        match &self.status {
            Status::Connecting => {
                ui.label(if matches!(device.desktop_target, Some(DesktopTarget::Managed(_))) {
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
            Status::Connected if self.local_viewer.is_none() => {
                ui.label(if owner.is_some_and(|s| s.granted) {
                    "The direct connection is reserved for another viewer."
                } else if self.local_view_failed {
                    "Could not open this desktop here. Check the private connection and try again."
                } else {
                    "Ready to share. Open here or use a paired device."
                });
            }
            Status::Connected if self.texture.is_none() => {
                ui.label("Opening the direct connection…");
            }
            Status::Connected => {
                ui.add_enabled_ui(interactive, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        self.controls.zoom_dropdown(ui, true);
                        if control {
                            self.interact_toggle(ui, device.input);
                        } else {
                            self.interact = false;
                            ui.label("View only");
                        }
                    });
                });
                ui.separator();
                let view = self.show_image(ui, self.interact && interactive && control, pointer_interactive);
                if !self.image.displayed && !ui.ctx().will_discard() {
                    self.close_here();
                } else if pointer_interactive {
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

#[cfg(test)]
mod tests;
