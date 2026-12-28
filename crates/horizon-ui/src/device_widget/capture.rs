//! Interact: forwarding a person's pointer and keyboard to the desktop while
//! the image has focus, and letting go of everything when it does not.
use appctl_vnc::{ImageLayout, InputEvent, InputState, SCROLL_NOTCH_POINTS};
use egui::Ui;
use horizon_core::DeviceInput;

use super::DeviceUiState;
use super::keys::{self, button_bit, desktop_point};

pub(super) const VIEW_ONLY_REASON: &str = "View only: the VNC server of this desktop ignores mouse and keyboard input";

impl DeviceUiState {
    pub(super) fn interact_toggle(&mut self, ui: &mut Ui, input: DeviceInput) {
        ui.horizontal(|ui| {
            if input == DeviceInput::ViewOnly {
                ui.add_enabled_ui(false, |ui| ui.toggle_value(&mut false, "Interact"))
                    .inner
                    .on_disabled_hover_text(VIEW_ONLY_REASON);
                // Wrapped, so a narrow viewer does not grow to fit the reason.
                ui.add(egui::Label::new(egui::RichText::new(VIEW_ONLY_REASON).weak()).wrap());
                return;
            }
            let was = self.interact;
            ui.toggle_value(&mut self.interact, "Interact").on_hover_text(
                "Send your mouse and keyboard to the desktop while the image has focus. \
                 Click the image to start; click outside it or turn this off to stop. \
                 Off by default, and never turned on by agents.",
            );
            if was && !self.interact {
                self.release_input();
            }
            if self.interact {
                let hint = if self.captured {
                    "Keyboard captured, including Escape. Click outside to release."
                } else {
                    "Click the image to type into it"
                };
                ui.add(egui::Label::new(egui::RichText::new(hint).weak()).wrap());
            }
        });
    }

    /// The crop and scale the current image was made with, for mapping points.
    fn image_layout(&self) -> Option<ImageLayout> {
        let desktop = self.desktop?;
        self.controls.options.for_desktop(desktop).layout(desktop).ok()
    }

    pub(super) fn forward_input(
        &mut self,
        ui: &Ui,
        response: &egui::Response,
        visible_rect: egui::Rect,
        pointer_interactive: bool,
    ) {
        let Some(layout) = self.image_layout() else {
            return;
        };
        let mut events = if pointer_interactive {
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
            self.pointer_input(ui, response, visible_rect, &layout)
        } else {
            Vec::new()
        };
        // Widget focus survives the window losing OS focus (Alt-Tab), after
        // which no key-up is guaranteed; treat that as the end of capture.
        let window_focused = ui.input(|input| input.viewport().focused.unwrap_or(true));
        if window_focused && response.has_focus() {
            events.extend(self.keyboard_input(ui, response));
            self.captured = true;
        } else if self.captured {
            events.extend(self.input.release_all());
            self.captured = false;
        }
        if let Some(session) = &self.session {
            session.send_input(events);
        } else if let Some(viewer) = &self.local_viewer
            && events
                .into_iter()
                .any(|event| !viewer.input(super::attended::input_command(event)))
        {
            // A rejected edge could leave a held key. End only this local grant.
            viewer.close();
            self.interact = false;
            self.release_input();
        }
    }

    /// Pointer input is replayed per event rather than sampled once per frame:
    /// a click whose press and release land in one frame, or several moves
    /// coalesced by a slow repaint, must all reach the desktop.
    fn pointer_input(
        &mut self,
        ui: &Ui,
        response: &egui::Response,
        visible_rect: egui::Rect,
        layout: &ImageLayout,
    ) -> Vec<InputEvent> {
        let frame_wheel_zooms = crate::panel_zoom::frame_wheel_zooms(ui);
        let zoom_modifier = ui.ctx().options(|options| options.input_options.zoom_modifier);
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
        // Event positions are global; the image rect lives in this panel's
        // layer, which the canvas pans and zooms.
        let from_global = ui.ctx().layer_transform_from_global(ui.layer_id());
        let to_local = |pos: egui::Pos2| from_global.map_or(pos, |transform| transform * pos);
        let mapped_visible = |pos: egui::Pos2| {
            let local = to_local(pos);
            visible_rect
                .contains(local)
                .then(|| desktop_point(response.rect, layout, local))
                .flatten()
        };
        // Each event is judged by the layer on top where it happened: this
        // panel's layer, not a popup, modal or overlapping panel. egui's own
        // response state describes where the pointer ended the frame, which
        // can differ from where a press or wheel event occurred.
        let this_layer = ui.layer_id();
        let on_top_at =
            |global: egui::Pos2| ui.ctx().layer_id_at(global).unwrap_or_else(egui::LayerId::background) == this_layer;
        let mut events = Vec::new();
        if self.pointer_global.is_none() {
            // First frame of a capture (Interact just turned on, or the viewer
            // drawn again): the best known position is the current one.
            self.pointer_global = ui.input(|input| input.pointer.latest_pos());
        }
        for event in pointer_events {
            if let egui::Event::PointerMoved(pos) | egui::Event::PointerButton { pos, .. } = event {
                self.pointer_global = Some(pos);
            }
            match event {
                egui::Event::PointerMoved(pos) => {
                    // Over the image only while this panel is on top there, so
                    // hovering a popup or panel on top does not move the desktop.
                    let inside = mapped_visible(pos).filter(|_| on_top_at(pos));
                    if inside.is_some() || self.input.buttons() != 0 {
                        let buttons = self.input.buttons();
                        events.extend(self.input.pointer(inside, buttons));
                    }
                }
                egui::Event::PointerButton {
                    pos, button, pressed, ..
                } => {
                    let Some(bit) = button_bit(button) else {
                        continue;
                    };
                    let inside = mapped_visible(pos);
                    // Presses start on the visible image and only when no other
                    // layer or widget is on top of it; releases end a drag anywhere.
                    let press = pressed && inside.is_some() && on_top_at(pos);
                    if press || (!pressed && self.input.buttons() & bit != 0) {
                        let buttons = if pressed {
                            self.input.buttons() | bit
                        } else {
                            self.input.buttons() & !bit
                        };
                        let at = if pressed {
                            inside
                        } else {
                            desktop_point(response.rect, layout, to_local(pos))
                        };
                        events.extend(self.input.pointer(at, buttons));
                    }
                }
                // The pointer left the window; a release there never reaches
                // us, so end any drag at the last position the desktop saw.
                egui::Event::PointerGone => {
                    self.pointer_global = None;
                    if self.input.buttons() != 0 {
                        events.extend(self.input.pointer(None, 0));
                    }
                }
                // A wheel event belongs to whatever was under the pointer when
                // it happened, not where the pointer ended the frame. Wheels
                // spent on panel zoom stay local so the remote desktop does
                // not zoom or scroll a second time.
                egui::Event::MouseWheel {
                    unit, delta, modifiers, ..
                } => {
                    if crate::panel_zoom::wheel_is_zoom(modifiers, zoom_modifier, frame_wheel_zooms) {
                        continue;
                    }
                    // The notch goes where the pointer is now; the desktop may
                    // still hold an older position if no move preceded it.
                    let at = self
                        .pointer_global
                        .filter(|pos| on_top_at(*pos))
                        .and_then(mapped_visible);
                    if let Some(point) = at {
                        let buttons = self.input.buttons();
                        events.extend(self.input.pointer(Some(point), buttons));
                        events.extend(self.input.scroll(wheel_points(unit, delta)));
                    }
                }
                _ => {}
            }
        }
        // The next frame's first wheel may arrive without a move; start it
        // from where the pointer is now.
        if let Some(latest) = ui.input(|input| input.pointer.latest_pos()) {
            self.pointer_global = Some(latest);
        }
        events
    }

    /// Every key belongs to the desktop while it is captured, Escape
    /// included; clicking outside the image or turning Interact off gives the
    /// keyboard back.
    fn keyboard_input(&mut self, ui: &Ui, response: &egui::Response) -> Vec<InputEvent> {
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
        publish_ime_output(ui, response.rect);
        let (modifiers, raw_events) = ui.input(|input| (input.modifiers, input.events.clone()));
        let mut events = Vec::new();
        for event in raw_events {
            // egui-winit turns the Ctrl or Command press of C, X and V into
            // these instead of a key event (the release still arrives as a
            // key). Send the chord so the remote application runs its own
            // clipboard action; the local clipboard text in Paste is never
            // typed into the remote desktop.
            let clipboard_letter = match &event {
                egui::Event::Copy => Some('c'),
                egui::Event::Cut => Some('x'),
                egui::Event::Paste(_) => Some('v'),
                _ => None,
            };
            if let Some(letter) = clipboard_letter {
                events.extend(self.input.clipboard_chord(letter));
                continue;
            }
            match event {
                egui::Event::Key {
                    key,
                    pressed,
                    modifiers,
                    ..
                } => {
                    // The key's own modifier snapshot comes first, so a chord
                    // reaches the desktop with its modifier already down.
                    events.extend(self.input.modifiers(keys::modifiers(modifiers)));
                    events.extend(keys::key(&mut self.input, key, pressed, modifiers));
                }
                egui::Event::Text(text) | egui::Event::Ime(egui::ImeEvent::Commit(text)) => {
                    events.extend(InputState::text(&text));
                }
                _ => {}
            }
        }
        events.extend(self.input.modifiers(keys::modifiers(modifiers)));
        events
    }

    /// Let go of every key and button the desktop still thinks are held.
    pub(super) fn release_input(&mut self) {
        let events = self.input.release_all();
        self.captured = false;
        self.pointer_global = None;
        if events.is_empty() {
            return;
        }
        if let Some(session) = &self.session {
            session.send_input(events);
        } else if let Some(viewer) = &self.local_viewer
            && events
                .into_iter()
                .any(|event| !viewer.input(super::attended::input_command(event)))
        {
            viewer.close();
        }
    }
}

/// Enable the platform input method over the captured image, so composed
/// text (CJK and similar) arrives as a commit instead of being unavailable.
fn publish_ime_output(ui: &Ui, image: egui::Rect) {
    let to_global = ui.ctx().layer_transform_to_global(ui.layer_id()).unwrap_or_default();
    let cursor = egui::Rect::from_min_size(image.min, egui::vec2(1.0, 1.0));
    ui.ctx().output_mut(|output| {
        output.ime = Some(egui::output::IMEOutput {
            purpose: egui::IMEPurpose::Normal,
            rect: to_global * image,
            cursor_rect: to_global * cursor,
            should_interrupt_composition: false,
        });
    });
}

/// One wheel event's travel in points, from raw events rather than egui's
/// smoothed delta, which hands out only a fraction of it per repaint.
fn wheel_points(unit: egui::MouseWheelUnit, delta: egui::Vec2) -> [f32; 2] {
    let points = match unit {
        egui::MouseWheelUnit::Point => delta,
        egui::MouseWheelUnit::Line => delta * SCROLL_NOTCH_POINTS,
        egui::MouseWheelUnit::Page => delta * SCROLL_NOTCH_POINTS * 3.0,
    };
    [points.x, points.y]
}
