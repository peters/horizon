//! Rendering and opt-in input for shared desktops and VNC panels on an away device.
use std::sync::Arc;

use appctl_vnc::{InputEvent, InputState, SCROLL_NOTCH_POINTS};
use egui::{ColorImage, Context, Label, RichText, TextureOptions, Ui, vec2};
use horizon_core::sync::SyncDeviceRole;
use horizon_core::{DevicePanelState, DirectView, SyncDeviceMirrorHandle};

use super::keys::{self, button_bit};
use super::{DeviceUiState, visible_image};
use crate::theme;

const MAX_SCROLL_NOTCHES_PER_FRAME: i32 = 8;
const MIRROR_MOVE_DEDUP_PX: f32 = 0.5;
const ROLE_VIEW_ONLY_REASON: &str = "View only: device role is View & approve";
const REMOTE_VIEW_ONLY_REASON: &str = "View only: home device panel is read-only";

fn direct_view_text(view: DirectView) -> &'static str {
    match view {
        DirectView::Open => "Opening the direct connection…",
        DirectView::Ended => {
            "This desktop is not open here now. The connection ended, or another device has the desktop open."
        }
        DirectView::Closed | DirectView::Relayed => {
            "Open here to see this desktop. Only one device can show it at a time."
        }
    }
}

impl DeviceUiState {
    pub(super) fn show_sync_mirror(
        &mut self,
        ui: &mut Ui,
        device: &DevicePanelState,
        mirror: &SyncDeviceMirrorHandle,
        interactive: bool,
        pointer_interactive: bool,
    ) {
        self.mirror_handle = Some(mirror.clone());
        if mirror.needs_waker() {
            let ctx = ui.ctx().clone();
            let viewport = ui.ctx().viewport_id();
            mirror.set_waker(Arc::new(move || ctx.request_repaint_of(viewport)));
        }
        let _ = mirror.take_dirty();
        let meta = mirror.meta().unwrap_or_default();
        let desktop = mirror.is_desktop_stream().then_some(&meta);
        self.sync_mirror_texture(ui.ctx(), device, desktop);

        let role_allows = mirror.role() == SyncDeviceRole::Full;
        let policy_allows = role_allows && !meta.view_only;

        self.mirror_header(ui, &meta, mirror, interactive);
        ui.separator();

        let body = ui.available_rect_before_wrap();
        let Some(texture) = self.texture.as_ref() else {
            self.release_mirror_input(mirror);
            let msg = match (desktop.is_some(), meta.connected) {
                (true, _) if mirror.direct_view() != DirectView::Relayed => direct_view_text(mirror.direct_view()),
                (true, false) => "The screen is hidden and control is off.",
                (true, true) => "Waiting for a fresh desktop image…",
                (false, true) => "Waiting for device frames from home…",
                (false, false) => "The remote device desktop is not connected.",
            };
            ui.label(RichText::new(msg).color(theme::FG_SOFT()));
            return;
        };

        let size = texture.resolution_vec2();
        let available = body.size().max(egui::Vec2::ZERO);
        let scale = if size.x > 0.0 && size.y > 0.0 {
            (available.x / size.x).min(available.y / size.y).max(0.0)
        } else {
            0.0
        };
        let allow_input = interactive && policy_allows && mirror.can_interact();
        let (image_visible, response) = visible_image(ui, texture, size * scale, allow_input && pointer_interactive);
        let visible_rect = response.rect.intersect(ui.clip_rect());

        self.image.displayed = image_visible;
        if image_visible {
            self.image.last_displayed = Some(std::time::Instant::now());
        }
        if allow_input && image_visible {
            self.forward_mirror_input(ui, &response, visible_rect, mirror, pointer_interactive);
        } else {
            self.release_mirror_input(mirror);
        }
    }

    /// Upload the latest decoded frame from [`horizon_core::DeviceFrameSlot`] only when
    /// its sequence number changes so steady-state static frames perform zero allocations.
    fn sync_mirror_texture(
        &mut self,
        ctx: &Context,
        device: &DevicePanelState,
        desktop: Option<&horizon_core::sync::SyncDevicePanelMeta>,
    ) {
        let frame = device.bridge().frame_slot().latest();
        // An offline-to-online transition can finish between paints, before a fresh frame arrives.
        if desktop.is_some_and(|meta| !meta.connected || frame.is_none()) {
            self.texture = None;
            self.desktop = None;
            self.image = super::ImageDisplay::default();
            self.mirror_frame_seq = 0;
            return;
        }
        let Some(frame) = frame else { return };
        if frame.seq == self.mirror_frame_seq && self.texture.is_some() {
            return;
        }
        let Ok(width) = usize::try_from(frame.width) else {
            return;
        };
        let Ok(height) = usize::try_from(frame.height) else {
            return;
        };
        let limit = ctx.input(|input| input.max_texture_side);
        if width == 0 || height == 0 || width > limit || height > limit {
            return;
        }
        let image = ColorImage::from_rgba_unmultiplied([width, height], &frame.rgba);
        if let Some(texture) = &mut self.texture {
            texture.set(image, TextureOptions::LINEAR);
        } else {
            self.texture = Some(ctx.load_texture("device-mirror", image, TextureOptions::LINEAR));
        }
        self.desktop = Some([width, height]);
        self.mirror_frame_seq = frame.seq;
        self.image.received = true;
        self.image.sequence = frame.seq;
        self.image.last_uploaded = Some(std::time::Instant::now());
    }

    fn mirror_header(
        &mut self,
        ui: &mut Ui,
        meta: &horizon_core::sync::SyncDevicePanelMeta,
        mirror: &SyncDeviceMirrorHandle,
        interactive: bool,
    ) {
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.add_space(4.0);
            let title = if meta.desktop_name.trim().is_empty() {
                "Remote device"
            } else {
                meta.desktop_name.trim()
            };
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                ui.add(Label::new(RichText::new(title).size(15.0).strong()).truncate());
                if matches!(mirror.direct_view(), DirectView::Closed | DirectView::Ended) {
                    return;
                }
                let (dot_color, status_text) = if meta.connected {
                    (theme::PALETTE_GREEN(), "Connected")
                } else {
                    (theme::FG_SOFT(), "Disconnected")
                };
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    let (rect, _) = ui.allocate_exact_size(vec2(8.0, 12.0), egui::Sense::hover());
                    ui.painter().circle_filled(rect.center(), 3.0, dot_color);
                    ui.label(RichText::new(status_text).size(12.0).color(dot_color));
                });
                if meta.framebuffer_width > 0 && meta.framebuffer_height > 0 {
                    ui.label(
                        RichText::new(format!("{} × {}", meta.framebuffer_width, meta.framebuffer_height))
                            .size(12.0)
                            .color(theme::FG_SOFT()),
                    );
                }
            });
            self.direct_view_row(ui, mirror, interactive);
            if !mirror.is_desktop_stream() || self.texture.is_some() {
                self.mirror_interact_row(ui, meta, mirror, interactive);
            }
            ui.add_space(4.0);
        });
    }

    /// Only one device can show a direct desktop, so the person selects this one.
    fn direct_view_row(&mut self, ui: &mut Ui, mirror: &SyncDeviceMirrorHandle, interactive: bool) {
        match mirror.direct_view() {
            DirectView::Relayed => {}
            DirectView::Open => {
                if ui.add_enabled(interactive, egui::Button::new("Close here")).clicked() {
                    self.release_mirror_input(mirror);
                    let _ = mirror.set_interactive(false);
                    mirror.close_direct_view();
                    ui.ctx().request_repaint();
                }
            }
            DirectView::Closed | DirectView::Ended => {
                if ui.add_enabled(interactive, egui::Button::new("Open here")).clicked() {
                    mirror.open_direct_view();
                    ui.ctx().request_repaint();
                }
            }
        }
    }

    fn mirror_interact_row(
        &mut self,
        ui: &mut Ui,
        meta: &horizon_core::sync::SyncDevicePanelMeta,
        mirror: &SyncDeviceMirrorHandle,
        interactive: bool,
    ) {
        let role_allows = mirror.role() == SyncDeviceRole::Full;
        let policy_allows = role_allows && !meta.view_only;
        ui.horizontal_wrapped(|ui| {
            if !policy_allows {
                if mirror.interactive_enabled() {
                    self.release_mirror_input(mirror);
                    let _ = mirror.set_interactive(false);
                }
                let reason = if !role_allows {
                    ROLE_VIEW_ONLY_REASON
                } else if mirror.is_desktop_stream() {
                    "This desktop is shared for viewing only."
                } else {
                    REMOTE_VIEW_ONLY_REASON
                };
                ui.add_enabled_ui(false, |ui| ui.toggle_value(&mut false, "Interact"))
                    .inner
                    .on_disabled_hover_text(reason);
                ui.add(Label::new(RichText::new(reason).size(12.0).color(theme::FG_SOFT())).wrap());
                return;
            }
            let was = mirror.interactive_enabled();
            let mut active = was;
            if interactive {
                ui.toggle_value(&mut active, "Interact").on_hover_text(
                    "Send your mouse and keyboard to the remote desktop while the image has focus. \
                     View only by default; turn off or click outside the image to stop.",
                );
                if active != was {
                    if !active {
                        // Release held keys/buttons while the handle still accepts actions.
                        self.release_mirror_input(mirror);
                    }
                    let _ = mirror.set_interactive(active);
                }
            } else {
                // Transiently non-interactive frame (e.g., canvas pan or modal overlay):
                // release held input without clearing the user's Interact toggle.
                self.release_mirror_input(mirror);
                ui.add_enabled_ui(false, |ui| ui.toggle_value(&mut active, "Interact"));
            }
            let status = if mirror.can_interact() {
                if self.captured {
                    "Keyboard captured, Escape included; click outside the image to release"
                } else {
                    "Interactive: click the image to type into it"
                }
            } else {
                "View only"
            };
            ui.add(Label::new(RichText::new(status).size(12.0).color(theme::FG_SOFT())).wrap());
        });
    }

    fn forward_mirror_input(
        &mut self,
        ui: &Ui,
        response: &egui::Response,
        visible_rect: egui::Rect,
        mirror: &SyncDeviceMirrorHandle,
        pointer_interactive: bool,
    ) {
        if pointer_interactive {
            let press = ui.input(|input| {
                input
                    .pointer
                    .any_pressed()
                    .then(|| input.pointer.interact_pos())
                    .flatten()
            });
            if let Some(position) = press {
                let local = ui
                    .ctx()
                    .layer_transform_from_global(response.layer_id)
                    .map_or(position, |transform| transform * position);
                if visible_rect.contains(local) && ui.ctx().layer_id_at(position) == Some(response.layer_id) {
                    response.request_focus();
                } else {
                    response.surrender_focus();
                }
            }
            self.forward_mirror_pointer(ui, response, visible_rect, mirror);
        }

        let window_focused = ui.input(|input| input.viewport().focused.unwrap_or(true));
        if window_focused && response.has_focus() {
            self.forward_mirror_keyboard(ui, response, mirror);
            self.captured = true;
        } else if self.captured {
            self.release_mirror_keys(mirror);
            self.captured = false;
        }
    }

    fn flush_pending_mirror_move(
        &mut self,
        mirror: &SyncDeviceMirrorHandle,
        pending: &mut Option<(egui::Pos2, [f32; 2], u8)>,
    ) {
        if let Some((local, [nx, ny], buttons)) = pending.take() {
            self.mirror_last_local = Some(local);
            self.mirror_last_norm = Some([nx, ny]);
            let _ = mirror.send_pointer(nx, ny, buttons);
        }
    }

    fn apply_mirror_pointer_button(
        &mut self,
        mirror: &SyncDeviceMirrorHandle,
        rect: egui::Rect,
        local: egui::Pos2,
        inside_on_top: Option<[f32; 2]>,
        button: egui::PointerButton,
        pressed: bool,
    ) {
        let Some(bit) = button_bit(button) else {
            return;
        };
        let start = pressed && inside_on_top.is_some();
        if !(start || (!pressed && self.mirror_buttons & bit != 0)) {
            return;
        }
        if pressed {
            self.mirror_buttons |= bit;
        } else {
            self.mirror_buttons &= !bit;
        }
        let norm = if pressed {
            inside_on_top
        } else {
            normalize_point(rect, local).or(self.mirror_last_norm)
        };
        if let Some([nx, ny]) = norm {
            self.mirror_last_local = Some(local);
            self.mirror_last_norm = Some([nx, ny]);
            let _ = mirror.send_pointer(nx, ny, self.mirror_buttons);
        }
    }

    fn forward_mirror_pointer(
        &mut self,
        ui: &Ui,
        response: &egui::Response,
        visible_rect: egui::Rect,
        mirror: &SyncDeviceMirrorHandle,
    ) {
        let pointer_events: Vec<egui::Event> = ui.input(|input| {
            input
                .events
                .iter()
                .filter(|event| {
                    matches!(
                        event,
                        egui::Event::PointerMoved(_)
                            | egui::Event::PointerButton { .. }
                            | egui::Event::PointerGone
                            | egui::Event::MouseWheel { .. }
                    )
                })
                .cloned()
                .collect()
        });
        let from_global = ui.ctx().layer_transform_from_global(ui.layer_id());
        let to_local = |pos: egui::Pos2| from_global.map_or(pos, |transform| transform * pos);
        let this_layer = ui.layer_id();
        let on_top_at =
            |global: egui::Pos2| ui.ctx().layer_id_at(global).unwrap_or_else(egui::LayerId::background) == this_layer;
        let norm_visible = |pos: egui::Pos2| {
            let local = to_local(pos);
            visible_rect
                .contains(local)
                .then(|| normalize_point(response.rect, local))
                .flatten()
        };
        if self.pointer_global.is_none() {
            self.pointer_global = ui.input(|input| input.pointer.latest_pos());
        }
        let mut pending_move: Option<(egui::Pos2, [f32; 2], u8)> = None;
        for event in pointer_events {
            if let egui::Event::PointerMoved(pos) | egui::Event::PointerButton { pos, .. } = event {
                self.pointer_global = Some(pos);
            }
            match event {
                egui::Event::PointerMoved(pos) => {
                    let local = to_local(pos);
                    let norm = ((visible_rect.contains(local) && on_top_at(pos)) || self.mirror_buttons != 0)
                        .then(|| normalize_point(response.rect, local))
                        .flatten();
                    if let Some([nx, ny]) = norm {
                        if self
                            .mirror_last_local
                            .is_none_or(|last| (last - local).length() >= MIRROR_MOVE_DEDUP_PX)
                        {
                            pending_move = Some((local, [nx, ny], self.mirror_buttons));
                        } else {
                            pending_move = None;
                        }
                    }
                }
                egui::Event::PointerButton {
                    pos, button, pressed, ..
                } => {
                    self.flush_pending_mirror_move(mirror, &mut pending_move);
                    self.apply_mirror_pointer_button(
                        mirror,
                        response.rect,
                        to_local(pos),
                        norm_visible(pos).filter(|_| on_top_at(pos)),
                        button,
                        pressed,
                    );
                }
                egui::Event::PointerGone => {
                    self.flush_pending_mirror_move(mirror, &mut pending_move);
                    self.pointer_global = None;
                    self.mirror_last_local = None;
                    if self.mirror_buttons != 0 {
                        self.mirror_buttons = 0;
                        if let Some([nx, ny]) = self.mirror_last_norm {
                            let _ = mirror.send_pointer(nx, ny, 0);
                        }
                    }
                }
                egui::Event::MouseWheel { unit, delta, .. } => {
                    self.flush_pending_mirror_move(mirror, &mut pending_move);
                    let at = self.pointer_global.filter(|pos| on_top_at(*pos)).and_then(norm_visible);
                    if let Some([nx, ny]) = at {
                        self.mirror_last_norm = Some([nx, ny]);
                        let (dx, dy) = self.consume_mirror_scroll_notches(unit, delta);
                        if dx != 0 || dy != 0 {
                            let _ = mirror.send_scroll(nx, ny, dx, dy);
                        }
                    }
                }
                _ => {}
            }
        }
        self.flush_pending_mirror_move(mirror, &mut pending_move);
        if let Some(latest) = ui.input(|input| input.pointer.latest_pos()) {
            self.pointer_global = Some(latest);
        }
    }

    fn consume_mirror_scroll_notches(&mut self, unit: egui::MouseWheelUnit, delta: egui::Vec2) -> (i32, i32) {
        let points = match unit {
            egui::MouseWheelUnit::Point => delta,
            egui::MouseWheelUnit::Line => delta * SCROLL_NOTCH_POINTS,
            egui::MouseWheelUnit::Page => delta * SCROLL_NOTCH_POINTS * 3.0,
        };
        self.mirror_scroll_rem[0] += points.x;
        self.mirror_scroll_rem[1] += points.y;
        let mut out = [0i32; 2];
        for axis in 0..2 {
            let whole = (self.mirror_scroll_rem[axis] / SCROLL_NOTCH_POINTS).trunc();
            if whole != 0.0 {
                self.mirror_scroll_rem[axis] -= whole * SCROLL_NOTCH_POINTS;
                #[allow(clippy::cast_possible_truncation)]
                let notches = (whole as i32).clamp(-MAX_SCROLL_NOTCHES_PER_FRAME, MAX_SCROLL_NOTCHES_PER_FRAME);
                out[axis] = notches;
            }
        }
        (out[0], out[1])
    }

    fn forward_mirror_keyboard(&mut self, ui: &Ui, response: &egui::Response, mirror: &SyncDeviceMirrorHandle) {
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                response.id,
                egui::EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: true,
                },
            );
        });
        publish_mirror_ime_output(ui, response.rect);
        let (modifiers, raw_events) = ui.input(|input| (input.modifiers, input.events.clone()));
        for event in raw_events {
            let clipboard_letter = match &event {
                egui::Event::Copy => Some('c'),
                egui::Event::Cut => Some('x'),
                egui::Event::Paste(_) => Some('v'),
                _ => None,
            };
            if let Some(letter) = clipboard_letter {
                send_key_events(mirror, self.input.clipboard_chord(letter));
                continue;
            }
            match event {
                egui::Event::Key {
                    key,
                    pressed,
                    modifiers,
                    ..
                } => {
                    send_key_events(mirror, self.input.modifiers(keys::modifiers(modifiers)));
                    send_key_events(mirror, keys::key(&mut self.input, key, pressed, modifiers));
                }
                egui::Event::Text(text) | egui::Event::Ime(egui::ImeEvent::Commit(text)) if !text.is_empty() => {
                    let _ = mirror.send_text(text);
                }
                _ => {}
            }
        }
        send_key_events(mirror, self.input.modifiers(keys::modifiers(modifiers)));
    }

    fn release_mirror_keys(&mut self, mirror: &SyncDeviceMirrorHandle) {
        let events = self.input.release_all();
        if mirror.can_interact() {
            send_key_events(mirror, events);
        }
    }

    pub(super) fn release_mirror_input(&mut self, mirror: &SyncDeviceMirrorHandle) {
        self.release_mirror_keys(mirror);
        if self.mirror_buttons != 0 {
            self.mirror_buttons = 0;
            if mirror.can_interact()
                && let Some([nx, ny]) = self.mirror_last_norm
            {
                let _ = mirror.send_pointer(nx, ny, 0);
            }
        }
        self.captured = false;
        self.pointer_global = None;
        self.mirror_last_local = None;
        self.mirror_scroll_rem = [0.0; 2];
        self.input = InputState::default();
    }
}

fn send_key_events(mirror: &SyncDeviceMirrorHandle, events: Vec<InputEvent>) {
    for event in events {
        if let InputEvent::Key { keysym, down } = event {
            let _ = mirror.send_key(keysym, down);
        }
    }
}

fn normalize_point(rect: egui::Rect, local: egui::Pos2) -> Option<[f32; 2]> {
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return None;
    }
    let nx = ((local.x - rect.min.x) / rect.width()).clamp(0.0, 1.0);
    let ny = ((local.y - rect.min.y) / rect.height()).clamp(0.0, 1.0);
    (nx.is_finite() && ny.is_finite()).then_some([nx, ny])
}

fn publish_mirror_ime_output(ui: &Ui, image: egui::Rect) {
    let to_global = ui.ctx().layer_transform_to_global(ui.layer_id()).unwrap_or_default();
    let cursor = egui::Rect::from_min_size(image.min, vec2(1.0, 1.0));
    ui.ctx().output_mut(|output| {
        output.ime = Some(egui::output::IMEOutput {
            purpose: egui::IMEPurpose::Normal,
            rect: to_global * image,
            cursor_rect: to_global * cursor,
            should_interrupt_composition: false,
        });
    });
}

#[cfg(test)]
mod tests {
    mod desktop;

    use std::sync::Mutex;

    use egui::TextureHandle;
    use horizon_core::sync::{SyncDeviceAction, SyncDeviceActionKind, SyncDevicePanelMeta, SyncDeviceRole};

    use super::*;
    use crate::test_egui::DiscardTextures;

    fn run_mirror_pass_with_interactive(
        ctx: &Context,
        state: &mut DeviceUiState,
        device: &DevicePanelState,
        raw: egui::RawInput,
        interactive: bool,
    ) -> egui::Rect {
        let mut rect = egui::Rect::NOTHING;
        let _ = ctx
            .run_ui(raw, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    state.show(ui, device, interactive);
                    rect = ui.min_rect();
                });
            })
            .discard_textures();
        rect
    }

    fn run_mirror_pass(
        ctx: &Context,
        state: &mut DeviceUiState,
        device: &DevicePanelState,
        raw: egui::RawInput,
    ) -> egui::Rect {
        run_mirror_pass_with_interactive(ctx, state, device, raw, true)
    }

    fn meta(view_only: bool) -> SyncDevicePanelMeta {
        SyncDevicePanelMeta {
            framebuffer_width: 640,
            framebuffer_height: 480,
            connected: true,
            desktop_name: "Lab VNC".into(),
            desktop_control: false,
            view_only,
        }
    }

    #[test]
    fn synced_device_mirror_defaults_to_view_only_and_gates_interact_by_role_and_remote_view_only() {
        let ctx = Context::default();
        let (device, mirror) = DevicePanelState::synced_mirror(Some(&meta(false)), SyncDeviceRole::Full);
        let actions: Arc<Mutex<Vec<SyncDeviceAction>>> = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&actions);
        mirror.set_action_sink(Some(Arc::new(move |action| {
            recorded.lock().unwrap().push(action);
            true
        })));
        assert!(device.bridge().frame_slot().store_rgba(8, 8, vec![200u8; 8 * 8 * 4]));

        let mut state = DeviceUiState::default();
        assert!(!mirror.interactive_enabled() && !mirror.can_interact());

        // Clicking while in default View only mode must send zero DeviceAction messages.
        let click_raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(400.0, 300.0))),
            events: vec![
                egui::Event::PointerMoved(egui::pos2(120.0, 180.0)),
                egui::Event::PointerButton {
                    pos: egui::pos2(120.0, 180.0),
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::Text("hello".into()),
            ],
            ..Default::default()
        };
        let _ = run_mirror_pass(&ctx, &mut state, &device, click_raw.clone());
        assert!(actions.lock().unwrap().is_empty());

        // Enabling Interact allows pointer and text forwarding.
        assert!(mirror.set_interactive(true));
        assert!(mirror.can_interact());
        let _ = run_mirror_pass(&ctx, &mut state, &device, click_raw.clone());
        let sent = actions.lock().unwrap().clone();
        assert!(
            sent.iter()
                .any(|a| matches!(a.action, Some(SyncDeviceActionKind::Pointer(_))))
        );
        assert!(
            sent.iter()
                .any(|a| matches!(a.action, Some(SyncDeviceActionKind::Text(_))))
        );

        // Transiently non-interactive frames (e.g., canvas pan or open dialog) release
        // held input and suppress forwarding, but preserve the user's Interact toggle.
        actions.lock().unwrap().clear();
        let _ = run_mirror_pass_with_interactive(&ctx, &mut state, &device, click_raw.clone(), false);
        assert!(mirror.interactive_enabled() && mirror.can_interact());
        assert!(
            !actions
                .lock()
                .unwrap()
                .iter()
                .any(|a| matches!(a.action, Some(SyncDeviceActionKind::Text(_))))
        );
        actions.lock().unwrap().clear();
        let _ = run_mirror_pass_with_interactive(&ctx, &mut state, &device, click_raw.clone(), false);
        assert!(mirror.interactive_enabled() && mirror.can_interact());
        assert!(actions.lock().unwrap().is_empty());

        // Returning to interactive=true immediately resumes forwarding without re-enabling Interact.
        let _ = run_mirror_pass(&ctx, &mut state, &device, click_raw);
        let resumed = actions.lock().unwrap().clone();
        assert!(
            resumed
                .iter()
                .any(|a| matches!(a.action, Some(SyncDeviceActionKind::Pointer(_))))
        );
        assert!(
            resumed
                .iter()
                .any(|a| matches!(a.action, Some(SyncDeviceActionKind::Text(_))))
        );

        // Remote view_only = true forces View only back on and blocks further actions.
        mirror.apply_synced_meta(meta(true));
        assert!(!mirror.interactive_enabled() && !mirror.can_interact());
        actions.lock().unwrap().clear();
        let _ = run_mirror_pass(
            &ctx,
            &mut state,
            &device,
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(400.0, 300.0))),
                events: vec![egui::Event::PointerMoved(egui::pos2(140.0, 180.0))],
                ..Default::default()
            },
        );
        assert!(actions.lock().unwrap().is_empty());

        // ViewAndApprove viewer can never enable Interact.
        let (_ro_dev, ro_mirror) = DevicePanelState::synced_mirror(Some(&meta(false)), SyncDeviceRole::ViewAndApprove);
        assert!(!ro_mirror.set_interactive(true));
        assert!(!ro_mirror.can_interact());
    }

    #[test]
    fn synced_device_mirror_uploads_texture_only_when_frame_seq_advances() {
        let ctx = Context::default();
        let (device, _mirror) = DevicePanelState::synced_mirror(Some(&meta(false)), SyncDeviceRole::Full);
        let mut state = DeviceUiState::default();
        let raw = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(400.0, 300.0))),
            ..Default::default()
        };

        let _ = run_mirror_pass(&ctx, &mut state, &device, raw());
        assert!(state.texture.is_none() && state.mirror_frame_seq == 0);

        assert!(device.bridge().frame_slot().store_rgba(8, 6, vec![128u8; 8 * 6 * 4]));
        let _ = run_mirror_pass(&ctx, &mut state, &device, raw());
        assert_eq!(state.mirror_frame_seq, 1);
        assert_eq!(state.texture.as_ref().map(TextureHandle::resolution), Some([8, 6]));
        let uploaded_at = state.image.last_uploaded;

        // Same sequence number skips re-upload.
        let _ = run_mirror_pass(&ctx, &mut state, &device, raw());
        assert_eq!(state.mirror_frame_seq, 1);
        assert_eq!(state.image.last_uploaded, uploaded_at);

        // Advancing sequence uploads the new frame dimensions.
        assert!(device.bridge().frame_slot().store_rgba(16, 12, vec![64u8; 16 * 12 * 4]));
        let _ = run_mirror_pass(&ctx, &mut state, &device, raw());
        assert_eq!(state.mirror_frame_seq, 2);
        assert_eq!(state.texture.as_ref().map(TextureHandle::resolution), Some([16, 12]));
    }

    #[test]
    fn mirror_pointer_coalesces_moves_per_frame_and_dedups_sub_half_pixel_jitter() {
        let ctx = Context::default();
        let (device, mirror) = DevicePanelState::synced_mirror(Some(&meta(false)), SyncDeviceRole::Full);
        assert!(mirror.set_interactive(true));
        let actions: Arc<Mutex<Vec<SyncDeviceAction>>> = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&actions);
        mirror.set_action_sink(Some(Arc::new(move |action| {
            recorded.lock().unwrap().push(action);
            true
        })));
        assert!(device.bridge().frame_slot().store_rgba(8, 8, vec![200u8; 8 * 8 * 4]));

        let mut state = DeviceUiState::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(400.0, 300.0));
        // Seed layout & texture on frame 0.
        let _ = run_mirror_pass(
            &ctx,
            &mut state,
            &device,
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
        );
        actions.lock().unwrap().clear();

        // 20 PointerMoved events in one frame must coalesce to a single Pointer action at the final point.
        let sweep: Vec<egui::Event> = (0u8..20)
            .map(|i| egui::Event::PointerMoved(egui::pos2(60.0 + f32::from(i) * 4.0, 150.0)))
            .collect();
        let _ = run_mirror_pass(
            &ctx,
            &mut state,
            &device,
            egui::RawInput {
                screen_rect: Some(screen),
                events: sweep,
                ..Default::default()
            },
        );
        let sent = actions.lock().unwrap().clone();
        assert_eq!(sent.len(), 1, "20 moves in one frame must coalesce to 1: {sent:?}");
        let Some(SyncDeviceActionKind::Pointer(first_ptr)) = &sent[0].action else {
            panic!("expected Pointer action");
        };
        assert_eq!(first_ptr.button_mask, 0);

        // Sub-0.5 px jitter on the next frame sends zero actions.
        actions.lock().unwrap().clear();
        let _ = run_mirror_pass(
            &ctx,
            &mut state,
            &device,
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![egui::Event::PointerMoved(egui::pos2(136.3, 150.0))],
                ..Default::default()
            },
        );
        assert!(actions.lock().unwrap().is_empty(), "sub-0.5 px move must be deduped");

        // Cumulative motion past 0.5 px (136.6 - 136.0 = 0.6 px) forwards 1 action.
        let _ = run_mirror_pass(
            &ctx,
            &mut state,
            &device,
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![egui::Event::PointerMoved(egui::pos2(136.6, 150.0))],
                ..Default::default()
            },
        );
        assert_eq!(actions.lock().unwrap().len(), 1);
    }

    #[test]
    fn mirror_finish_frame_releases_held_keys_and_buttons_when_hidden() {
        let ctx = Context::default();
        let (device, mirror) = DevicePanelState::synced_mirror(Some(&meta(false)), SyncDeviceRole::Full);
        assert!(mirror.set_interactive(true));
        let actions: Arc<Mutex<Vec<SyncDeviceAction>>> = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&actions);
        mirror.set_action_sink(Some(Arc::new(move |action| {
            recorded.lock().unwrap().push(action);
            true
        })));
        assert!(device.bridge().frame_slot().store_rgba(8, 8, vec![200u8; 8 * 8 * 4]));

        let mut state = DeviceUiState::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(400.0, 300.0));
        // Frame 1: seed texture so the image is rendered and clickable.
        state.begin_frame();
        let _ = run_mirror_pass(
            &ctx,
            &mut state,
            &device,
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
        );
        state.finish_frame(&ctx);

        // Frame 2: press mouse button and hold a key on the mirror image while rendered.
        state.begin_frame();
        let _ = run_mirror_pass(
            &ctx,
            &mut state,
            &device,
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![
                    egui::Event::PointerMoved(egui::pos2(120.0, 180.0)),
                    egui::Event::PointerButton {
                        pos: egui::pos2(120.0, 180.0),
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                    egui::Event::Key {
                        key: egui::Key::Escape,
                        physical_key: Some(egui::Key::Escape),
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
        );
        state.finish_frame(&ctx);
        assert!(state.keyboard_captured());
        assert_ne!(state.mirror_buttons, 0);

        // Frame 3: panel is hidden/culled (show is NOT called) -> finish_frame must release both!
        actions.lock().unwrap().clear();
        state.begin_frame();
        state.finish_frame(&ctx);
        let released = actions.lock().unwrap().clone();
        assert!(
            released
                .iter()
                .any(|a| matches!(a.action, Some(SyncDeviceActionKind::Key(ref k)) if !k.down)),
            "hidden mirror must release held keys: {released:?}"
        );
        assert!(
            released
                .iter()
                .any(|a| matches!(a.action, Some(SyncDeviceActionKind::Pointer(ref p)) if p.button_mask == 0)),
            "hidden mirror must release held pointer buttons: {released:?}"
        );
        assert!(!state.keyboard_captured());
        assert_eq!(state.mirror_buttons, 0);

        // Frame 4: staying hidden sends no duplicate release actions.
        actions.lock().unwrap().clear();
        state.begin_frame();
        state.finish_frame(&ctx);
        assert!(actions.lock().unwrap().is_empty());
    }
}
