use std::mem;

use alacritty_terminal::term::TermMode;
use egui::{Context, Event, Key, Modifiers, Rect, Vec2};
use horizon_core::{PanelId, WorkspaceId};

use super::super::super::input::{GridPoint, TerminalInputEvent, WheelAction, terminal_input_events, wheel_action};
use super::super::canvas_drag::canvas_drag_delta;
use super::super::canvas_scroll::{
    ScrollTarget, WheelStep, canvas_zoom_delta, conversation_owns_scroll, reset_canvas_scroll, route_canvas_scroll,
};
use super::super::panels::{PanelScreenGeometry, panel_layer_salt};
use super::super::shortcuts::shortcut_pressed;
use super::super::{CanvasPanSpaceKeyState, HorizonApp};
use super::support::fullscreen_panel_is_renderable;

// These layers are covered by current dialog state, never their retained hit map.
fn is_state_owned_dialog_layer(id: egui::Id) -> bool {
    [
        "palette_backdrop",
        "palette_modal",
        "remote_hosts_backdrop",
        "remote_hosts_modal",
        "session_manager_backdrop",
        "session_manager_modal",
        "ssh_upload_backdrop",
        "ssh_upload_modal",
    ]
    .into_iter()
    .any(|name| id == egui::Id::unique(name))
        || ["dir_picker", "ssh_upload_destination_picker"].into_iter().any(|name| {
            ["backdrop", "modal"]
                .into_iter()
                .any(|part| id == egui::Id::unique((name, part)))
        })
}

impl CanvasPanSpaceKeyState {
    fn filter_terminal_events(
        &mut self,
        events: &[TerminalInputEvent],
        space_drag_claimed: bool,
    ) -> Vec<TerminalInputEvent> {
        let mut filtered = Vec::with_capacity(events.len());

        if space_drag_claimed && matches!(self, Self::Pending(_)) {
            *self = Self::Consumed;
        }

        for event in events {
            if self.handle_space_event(event, space_drag_claimed, &mut filtered) {
                continue;
            }

            if matches!(self, Self::Pending(_)) {
                filtered.extend(self.flush_pending());
            }

            filtered.push(event.clone());
        }

        filtered
    }

    fn handle_space_event(
        &mut self,
        event: &TerminalInputEvent,
        space_drag_claimed: bool,
        filtered: &mut Vec<TerminalInputEvent>,
    ) -> bool {
        match self {
            Self::Idle => {
                if is_space_pan_start_event(&event.event) {
                    if space_drag_claimed {
                        *self = Self::Consumed;
                    } else {
                        *self = Self::Pending(vec![event.clone()]);
                    }
                    return true;
                }
            }
            Self::Pending(pending) => {
                if is_space_pan_related_event(&event.event) {
                    pending.push(event.clone());
                    if space_drag_claimed {
                        *self = Self::Consumed;
                    } else if is_space_key_release(&event.event) {
                        filtered.extend(self.flush_pending());
                    }
                    return true;
                }
            }
            Self::Consumed => {
                if is_space_pan_related_event(&event.event) {
                    if is_space_key_release(&event.event) {
                        *self = Self::Idle;
                    }
                    return true;
                }
            }
        }

        false
    }

    fn flush_pending(&mut self) -> Vec<TerminalInputEvent> {
        match mem::take(self) {
            Self::Pending(events) => events,
            state => {
                *self = state;
                Vec::new()
            }
        }
    }
}

fn is_space_pan_start_event(event: &Event) -> bool {
    matches!(
        event,
        Event::Key {
            key: Key::Space,
            pressed: true,
            repeat: false,
            modifiers,
            ..
        } if space_drag_modifier_active(*modifiers)
    )
}

fn is_space_pan_related_event(event: &Event) -> bool {
    matches!(event, Event::Key { key: Key::Space, .. })
        || matches!(event, Event::Text(text) | Event::Ime(egui::ImeEvent::Commit(text)) if text == " ")
}

fn is_space_key_release(event: &Event) -> bool {
    matches!(
        event,
        Event::Key {
            key: Key::Space,
            pressed: false,
            ..
        }
    )
}

fn space_drag_modifier_active(modifiers: Modifiers) -> bool {
    !modifiers.ctrl && !modifiers.command && !modifiers.alt
}

impl HorizonApp {
    pub(in super::super) fn handle_fullscreen_toggle(&mut self, ctx: &Context) {
        if self.host_dialog_open()
            || super::super::panels::session_picker_panel(ctx).is_some_and(|panel| self.board.panel(panel).is_some())
        {
            return;
        }
        let (panel_toggle, window_toggle, exit_fullscreen) = ctx.input(|input| {
            (
                shortcut_pressed(input, self.shortcuts.fullscreen_panel),
                shortcut_pressed(input, self.shortcuts.fullscreen_window),
                shortcut_pressed(input, self.shortcuts.exit_fullscreen_panel),
            )
        });

        if window_toggle {
            self.consume_navigation_key(ctx, self.shortcuts.fullscreen_window);
            let is_fullscreen = ctx.input(|input| input.viewport().fullscreen.unwrap_or(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!is_fullscreen));
        } else if panel_toggle {
            self.consume_navigation_key(ctx, self.shortcuts.fullscreen_panel);
            self.fullscreen_panel = if self.fullscreen_panel.is_some() {
                None
            } else {
                self.board.focused
            };
        } else if exit_fullscreen
            && self.fullscreen_panel.is_some()
            && self.command_palette.is_none()
            && !self.fullscreen_device_captures_escape()
        {
            self.consume_navigation_key(ctx, self.shortcuts.exit_fullscreen_panel);
            self.fullscreen_panel = None;
        }

        if let Some(panel_id) = self.fullscreen_panel
            && !fullscreen_panel_is_renderable(&self.board, &self.detached_workspaces, panel_id)
        {
            self.fullscreen_panel = None;
        }
    }

    fn fullscreen_device_captures_escape(&self) -> bool {
        if self.shortcuts.exit_fullscreen_panel.key != horizon_core::ShortcutKey::Escape {
            return false;
        }
        let Some(panel_id) = self.fullscreen_panel else {
            return false;
        };
        let is_device = self
            .board
            .panel(panel_id)
            .is_some_and(|panel| panel.kind == horizon_core::PanelKind::Device && panel.device().is_some());
        is_device
            && self
                .panel_render_caches
                .device_ui_state
                .get(&panel_id)
                .is_some_and(crate::device_widget::DeviceUiState::keyboard_captured)
    }

    /// The panel under the pointer that zooms its own content, ignoring
    /// anything covered by a fixed overlay. Panels are resolved with the
    /// paint order the current viewport's renderer will use, so an overlapping
    /// panel on top keeps the gesture, and the rectangle is the panel body the
    /// widget itself tests.
    pub(in crate::app) fn zoom_gesture_panel(
        &self,
        ctx: &Context,
        visible_workspace: Option<WorkspaceId>,
        panel_geometry: &[(PanelId, PanelScreenGeometry)],
        pointer: Option<egui::Pos2>,
    ) -> Option<PanelId> {
        let pointer = pointer?;
        // Fixed overlays paint above every panel: a pinch on the minimap or
        // the settings panel must not reach the panel behind it. Only the
        // overlays this viewport actually paints count.
        if self
            .overlay_exclusion_zones_for(ctx, visible_workspace)
            .contains(pointer)
            || ctx
                .layer_id_at(pointer)
                .is_some_and(|layer| self.is_workspace_header_layer(layer.id))
        {
            return None;
        }
        // Input precedes Area rendering. Predict its stack from egui's
        // retained layer order, the current focus, and Area's promotion of
        // newly visible layers. Missing layers enter in renderer call order.
        let (topmost, geometry) = ctx.memory(|memory| {
            let layer_count = memory.layer_ids().len();
            panel_geometry
                .iter()
                .enumerate()
                .filter(|(_, (_, geometry))| geometry.screen_rect.contains(pointer))
                .max_by_key(|(index, (panel_id, _))| {
                    let focused = Some(*panel_id) == self.board.focused;
                    let layer = egui::LayerId::new(
                        if focused {
                            egui::Order::Foreground
                        } else {
                            egui::Order::Middle
                        },
                        panel_layer_salt(*panel_id),
                    );
                    let paint_index = memory
                        .layer_ids()
                        .position(|candidate| candidate == layer)
                        .unwrap_or_else(|| {
                            let index = visible_workspace
                                .and_then(|workspace| self.board.workspace(workspace))
                                .and_then(|workspace| {
                                    workspace.panels.iter().position(|candidate| candidate == panel_id)
                                })
                                .unwrap_or(*index);
                            layer_count + index
                        });
                    (focused, !memory.areas().visible_last_frame(&layer), paint_index)
                })
                .map(|(_, panel)| panel)
        })?;
        // Fixed browsers forward modifier-wheel input, but have no handler
        // for native pinch. Keep that gesture on the canvas, without routing
        // through this topmost panel to content underneath it.
        if crate::panel_zoom::is_native_pinch(ctx)
            && self
                .board
                .panel(*topmost)
                .and_then(|panel| panel.browser())
                .is_some_and(|browser| {
                    !crate::browser_widget::supports_panel_zoom(browser)
                        && browser.frame_slot.native_select_popup().is_none()
                })
        {
            return None;
        }
        geometry
            .zoom_body
            .is_some_and(|body| body.contains(pointer))
            .then_some(*topmost)
    }

    fn is_workspace_header_layer(&self, id: egui::Id) -> bool {
        self.board.workspaces.iter().any(|workspace| {
            id == egui::Id::unique(("workspace_label", workspace.id.0))
                || id == egui::Id::unique(("workspace_layout_toolbar", workspace.id.0))
        })
    }

    pub(in crate::app) fn zoom_gesture_blocker(&self, ctx: &Context) -> Option<egui::Id> {
        if let Some(dialog) = self.current_dialog_zoom_blocker(ctx) {
            return Some(dialog);
        }
        let panel_layers = self
            .board
            .panels
            .iter()
            .map(|panel| panel.id)
            .chain(self.panel_screen_order.iter().copied())
            .flat_map(|id| [panel_layer_salt(id), egui::Id::unique(("panel_resize_layer", id.0))]);
        let workspace_layers = self.board.workspaces.iter().flat_map(|workspace| {
            [
                egui::Id::unique(("workspace_label", workspace.id.0)),
                egui::Id::unique(("workspace_layout_toolbar", workspace.id.0)),
                crate::app::minimap::minimap_area_id(Some(&workspace.local_id)),
            ]
        });
        let canvas_layers = [
            crate::app::minimap::minimap_area_id(None),
            egui::Id::unique("welcome_page"),
        ];
        crate::panel_zoom::blocking_layer(
            ctx,
            panel_layers.chain(workspace_layers).chain(canvas_layers),
            is_state_owned_dialog_layer,
        )
    }

    pub(in crate::app) fn fullscreen_zoom_gesture_blocker(
        &self,
        ctx: &Context,
        view_changed: bool,
    ) -> Option<egui::Id> {
        if !view_changed {
            return self.zoom_gesture_blocker(ctx);
        }
        self.current_dialog_zoom_blocker(ctx)
    }

    fn current_dialog_zoom_blocker(&self, ctx: &Context) -> Option<egui::Id> {
        // Root dialogs have interactive backdrops; uploads and session pickers
        // belong to one viewport. Current state is authoritative even before a
        // new dialog has painted.
        let root_dialog = ctx.viewport_id() == egui::ViewportId::ROOT
            && (self.command_palette.is_some()
                || self.dir_picker.is_some()
                || self.remote_hosts_overlay.is_some()
                || self.session_manager.is_some()
                || self.host_content_dialog_open());
        let dialog_blocks = root_dialog
            || super::super::panels::session_picker_panel(ctx).is_some_and(|panel| self.board.panel(panel).is_some())
            || self
                .ssh_upload_flow
                .as_ref()
                .is_some_and(|flow| flow.targets_viewport(ctx.viewport_id()));
        dialog_blocks.then(|| egui::Id::unique("active_dialog_zoom"))
    }

    pub(in crate::app) fn panel_zoom_owner(&self, panel_id: PanelId, layer: egui::Id) -> egui::Id {
        let menu_open = self
            .board
            .panel(panel_id)
            .and_then(|panel| panel.browser())
            .is_some_and(|browser| browser.frame_slot.native_select_popup().is_some());
        crate::panel_zoom::content_owner(layer, menu_open)
    }

    #[profiling::function]
    pub(in super::super) fn handle_canvas_pan(&mut self, ctx: &Context) {
        self.handle_canvas_pan_in_rect(ctx, self.canvas_rect(ctx), None);
    }

    #[profiling::function]
    pub(in super::super) fn handle_canvas_pan_in_rect(
        &mut self,
        ctx: &Context,
        canvas_rect: Rect,
        visible_workspace: Option<WorkspaceId>,
    ) {
        // Every frame's wheel phases count, including frames where nothing
        // zooms, or a gesture's end could be missed before the next starts.
        crate::panel_zoom::gesture_generation(ctx);
        if self.host_dialog_open()
            || super::super::panels::session_picker_panel(ctx).is_some_and(|panel| self.board.panel(panel).is_some())
            || self.preset_picker_rect(ctx).is_some_and(|rect| {
                ctx.input(|input| {
                    input
                        .pointer
                        .hover_pos()
                        .is_some_and(|position| rect.contains(position))
                })
            })
        {
            reset_canvas_scroll(ctx);
            self.terminal_keyboard_events.clear();
            self.frame_keyboard_events.remove(&ctx.viewport_id());
            return;
        }
        let (events, pointer_position, middle_down, primary_down, space_down, modifiers, pointer_delta) =
            ctx.input(|input| {
                (
                    input.events.clone(),
                    input.pointer.interact_pos().or_else(|| input.pointer.hover_pos()),
                    input.pointer.middle_down(),
                    input.pointer.primary_down(),
                    input.key_down(egui::Key::Space),
                    input.modifiers,
                    input.pointer.delta(),
                )
            });
        let panel_geometry = self.visible_panel_geometry_for_canvas_view(canvas_rect, visible_workspace);
        #[cfg(target_os = "linux")]
        let pointer_over_cast_controls = ctx.viewport_id() == egui::ViewportId::ROOT
            && pointer_position.is_some_and(|position| {
                self.cast_control_screen_rects(ctx)
                    .iter()
                    .any(|rect| rect.contains(position))
            });
        #[cfg(not(target_os = "linux"))]
        let pointer_over_cast_controls = false;
        let page_owns_scroll = visible_workspace.is_none() && self.welcome_page_visible();
        let pointer_over_overlay = pointer_over_cast_controls
            || pointer_position.is_some_and(|position| {
                self.panel_render_caches
                    .open_text_size_menu
                    .as_ref()
                    .is_some_and(|menu| menu.contains_pointer(ctx, position))
                    || (visible_workspace.is_none()
                        && self
                            .work_resume_overlay_rect(ctx)
                            .is_some_and(|rect| rect.contains(position)))
            });
        let pointer_in_canvas =
            !pointer_over_overlay && pointer_position.is_some_and(|position| canvas_rect.contains(position));
        let zoom_delta = canvas_zoom_delta(ctx, pointer_in_canvas && !page_owns_scroll);
        let space_drag_claimed =
            pointer_in_canvas && primary_down && space_down && space_drag_modifier_active(modifiers);
        let ctrl_or_cmd = modifiers.ctrl || modifiers.command;
        let pointer_over_terminal_body = primary_selection_routing_active()
            && pointer_position.is_some_and(|position| {
                panel_geometry
                    .iter()
                    .filter_map(|(_, geometry)| geometry.terminal_body_screen_rect)
                    .any(|rect| rect.contains(position))
            });
        let terminal_events = self.terminal_events_for_viewport(ctx, &events);
        // Delay plain Space forwarding until we know whether the key becomes
        // the canvas-pan modifier or an actual terminal keystroke.
        self.terminal_keyboard_events = self
            .pending_space_pan_key
            .filter_terminal_events(&terminal_events, space_drag_claimed);
        let target = if !pointer_in_canvas {
            MiddlePanTarget::OutsideCanvas
        } else if pointer_over_terminal_body {
            MiddlePanTarget::TerminalBody
        } else {
            MiddlePanTarget::EmptyCanvas
        };
        let mode = if ctrl_or_cmd {
            MiddlePanMode::Forced
        } else {
            MiddlePanMode::Default
        };
        self.middle_pan_active =
            next_middle_pan_active(self.middle_pan_active, middle_down, target, mode, pointer_delta);
        let primary_canvas_drag = canvas_drag_delta(
            ctx,
            canvas_rect,
            &panel_geometry.iter().map(|(_, geometry)| geometry.screen_rect),
            &events,
        );
        self.canvas_pan_input_claimed =
            pointer_in_canvas && (self.middle_pan_active || space_drag_claimed || primary_canvas_drag.is_some());
        // Zoom and pan come from different wheel events, so a frame can do
        // both: plain wheels still route below. A panel that zooms its own
        // content owns the gesture over its body, and the first owner keeps
        // the whole gesture while egui smooths it.
        let zooming = (zoom_delta - 1.0).abs() > f32::EPSILON;
        let pointer_over_panel_zoom = zooming && {
            let candidate = self.zoom_gesture_blocker(ctx).or_else(|| {
                self.zoom_gesture_panel(ctx, visible_workspace, &panel_geometry, pointer_position)
                    .map(|panel_id| self.panel_zoom_owner(panel_id, panel_layer_salt(panel_id)))
            });
            crate::panel_zoom::gesture_owner(ctx, candidate).is_some()
        };
        if pointer_in_canvas && !pointer_over_panel_zoom && zooming {
            let anchor = pointer_position.unwrap_or_else(|| canvas_rect.center());
            if self.zoom_canvas_at(canvas_rect, anchor, self.canvas_view.zoom * zoom_delta) {
                self.clear_terminal_selections();
            }
            self.canvas_pan_input_claimed = false;
        }

        let drag_panning = self.canvas_pan_input_claimed;
        // Focused panels are Foreground. Other overlapping panels follow
        // egui's persisted Middle-layer order, with board order as a fallback
        // before egui has registered their areas.
        let panel_under_pointer = pointer_position.and_then(|position| {
            let hits = |id: PanelId| {
                panel_geometry
                    .iter()
                    .any(|(candidate, geometry)| *candidate == id && geometry.screen_rect.contains(position))
            };
            self.board.focused.filter(|id| hits(*id)).or_else(|| {
                if let Some(layer) = ctx.layer_id_at(position)
                    && let Some((id, _)) = panel_geometry.iter().find(|(id, geometry)| {
                        layer.id == panel_layer_salt(*id) && geometry.screen_rect.contains(position)
                    })
                {
                    return Some(*id);
                }
                panel_geometry
                    .iter()
                    .rev()
                    .find(|(_, geometry)| geometry.screen_rect.contains(position))
                    .map(|(id, _)| *id)
            })
        });
        let scroll_target = panel_under_pointer.map_or(ScrollTarget::Canvas, ScrollTarget::Panel);
        let terminal_under_pointer = panel_under_pointer.filter(|panel| {
            panel_geometry.iter().any(|(id, geometry)| {
                id == panel
                    && geometry
                        .terminal_body_screen_rect
                        .is_some_and(|body| pointer_position.is_some_and(|position| body.contains(position)))
            })
        });
        let base_cell_size = crate::terminal_widget::wheel_cell_size(ctx);
        let mut pending_scroll = None;
        let mut scroll_routing = route_canvas_scroll(
            ctx,
            scroll_target,
            pointer_in_canvas && !drag_panning && !page_owns_scroll,
            |panel, step| {
                // A latched owner outside the pointer's terminal body will
                // not receive this event, so earlier events cannot move its
                // predicted scroll position either.
                if terminal_under_pointer != Some(panel) {
                    pending_scroll = None;
                }
                self.panel_scroll_exhausted(panel, step, base_cell_size, &mut pending_scroll)
            },
        );
        scroll_routing.discard_displaced_wheels(scroll_target);
        scroll_routing.defer_for_panel_delivery(ctx);
        let pan_delta = if drag_panning {
            primary_canvas_drag.unwrap_or(pointer_delta)
        } else if scroll_routing.pans_canvas {
            scroll_routing.pan
        } else {
            Vec2::ZERO
        };

        self.is_panning = pan_delta != Vec2::ZERO;
        self.canvas_pan_input_claimed |= scroll_routing.pans_canvas;
        scroll_routing.consume(ctx, &mut self.terminal_keyboard_events);
        if self.is_panning {
            self.pan_target = None;
            let mut pan_offset = Vec2::new(self.canvas_view.pan_offset[0], self.canvas_view.pan_offset[1]);
            pan_offset += pan_delta;
            self.canvas_view.set_pan_offset([pan_offset.x, pan_offset.y]);
            self.mark_runtime_dirty();
            self.clear_terminal_selections();
        }
    }

    /// Whether `panel` has run out of scroll to absorb one wheel event. A
    /// latched gesture chains to the canvas once its own panel cannot absorb
    /// any more, the way a browser hands off at a scroll container's edge.
    /// Only terminals expose a reliable extent; other panel kinds keep the
    /// gesture.
    ///
    /// The terminal applies a frame's wheel events only after routing, so
    /// `pending` carries the vertical and horizontal positions the events
    /// already judged will leave it at, advanced with the panel's stored
    /// viewport cell size and the terminal's own step conversion.
    pub(in crate::app) fn panel_scroll_exhausted(
        &self,
        panel: PanelId,
        step: WheelStep,
        base_cell_size: Vec2,
        pending: &mut Option<PendingTerminalScroll>,
    ) -> bool {
        let Some(candidate) = self.board.panels.iter().find(|candidate| candidate.id == panel) else {
            return false;
        };
        if conversation_owns_scroll(candidate, self.template_config.features.conversation_view) {
            return false;
        }
        let Some(terminal) = candidate.terminal() else {
            return false;
        };
        let scroll_state = self.panel_render_caches.terminal_scroll_state.get(&panel);
        let cell_size = crate::terminal_widget::wheel_cell_size_for_state(base_cell_size, scroll_state);
        let max_col0 = scroll_state.map_or(0, crate::terminal_widget::TerminalScrollState::last_max_col0);
        let max_row0 = scroll_state.map_or(0, crate::terminal_widget::TerminalScrollState::last_max_row0);
        let has_h = max_col0 > 0;
        let mode = terminal.mode();
        let mouse_mode = mode.intersects(TermMode::MOUSE_MODE);
        let alt_scroll = mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL);

        let history = terminal.history_size();
        let vertical_limit = history.saturating_add(usize::from(max_row0));
        let (position, col0) = pending.filter(|state| state.panel == panel).map_or_else(
            || {
                let vertical = scroll_state.map_or_else(
                    || terminal.scrollback(),
                    |state| state.combined_vertical_position(terminal.scrollback(), history),
                );
                (vertical, scroll_state.map_or(0, |s| s.col0().min(max_col0)))
            },
            |state| (state.scrollback, state.col0),
        );

        let exhausted = if mouse_mode || alt_scroll {
            if !has_h || (!step.modifiers.shift && mouse_mode) || step.delta.y != 0.0 {
                false
            } else if step.delta.x > 0.0 {
                col0 == 0
            } else if step.delta.x < 0.0 {
                col0 >= max_col0
            } else {
                true
            }
        } else if step.modifiers.shift && has_h && step.delta.x == 0.0 && step.delta.y != 0.0 {
            if step.delta.y > 0.0 {
                col0 == 0
            } else {
                col0 >= max_col0
            }
        } else {
            let v_can = (step.delta.y > 0.0 && position < vertical_limit) || (step.delta.y < 0.0 && position > 0);
            let h_can = has_h && ((step.delta.x > 0.0 && col0 > 0) || (step.delta.x < 0.0 && col0 < max_col0));
            !(v_can || h_can)
        };

        if !exhausted {
            let point = GridPoint { line: 0, column: 0 };
            let (lines, col_delta) =
                match wheel_action(step.delta, step.unit, cell_size, step.modifiers, mode, point, has_h) {
                    Some(WheelAction::Scrollback(lines)) => (lines, 0),
                    Some(
                        WheelAction::HorizontalColumns(delta) | WheelAction::PtyAndHorizontal { columns: delta, .. },
                    ) => (0, delta),
                    Some(WheelAction::ScrollBoth { lines, columns }) => (lines, columns),
                    Some(WheelAction::Pty(_)) | None => (0, 0),
                };
            let moved_v = i64::try_from(position)
                .unwrap_or(i64::MAX)
                .saturating_add(i64::from(lines));
            let limit_i64 = i64::try_from(vertical_limit).unwrap_or(i64::MAX);
            let next_scrollback = usize::try_from(moved_v.clamp(0, limit_i64)).unwrap_or(0);
            let moved_h = i32::from(col0).saturating_add(col_delta).clamp(0, i32::from(max_col0));
            let next_col0 = u16::try_from(moved_h).unwrap_or(0);
            *pending = Some(PendingTerminalScroll {
                panel,
                scrollback: next_scrollback,
                col0: next_col0,
            });
        }
        exhausted
    }

    pub(in crate::app) fn apply_deferred_browser_canvas_zoom(&mut self, ctx: &Context, canvas_rect: Rect) {
        let Some(zoom) = crate::panel_zoom::take_deferred_canvas_zoom(ctx) else {
            return;
        };
        reset_canvas_scroll(ctx);
        if self.zoom_canvas_at(canvas_rect, zoom.anchor, self.canvas_view.zoom * zoom.delta) {
            self.clear_terminal_selections();
        }
        self.canvas_pan_input_claimed = false;
        self.is_panning = false;
        ctx.request_repaint();
    }

    fn clear_terminal_selections(&self) {
        for panel in &self.board.panels {
            if let Some(terminal) = panel.terminal() {
                terminal.clear_selection();
            }
        }
    }

    pub(in crate::app) fn terminal_events_for_viewport(
        &mut self,
        ctx: &Context,
        events: &[Event],
    ) -> Vec<TerminalInputEvent> {
        let viewport_id = ctx.viewport_id();
        let frame_keyboard_events = self.frame_keyboard_events.remove(&viewport_id).unwrap_or_default();
        terminal_input_events(events, frame_keyboard_events)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) struct PendingTerminalScroll {
    pub(in crate::app) panel: PanelId,
    pub(in crate::app) scrollback: usize,
    pub(in crate::app) col0: u16,
}

#[derive(Clone, Copy)]
enum MiddlePanTarget {
    OutsideCanvas,
    EmptyCanvas,
    TerminalBody,
}

#[derive(Clone, Copy)]
enum MiddlePanMode {
    Default,
    Forced,
}

fn next_middle_pan_active(
    was_active: bool,
    middle_down: bool,
    target: MiddlePanTarget,
    mode: MiddlePanMode,
    pointer_delta: Vec2,
) -> bool {
    if !middle_down {
        return false;
    }

    if was_active {
        return true;
    }

    if pointer_delta == Vec2::ZERO {
        return false;
    }

    match (target, mode) {
        (MiddlePanTarget::OutsideCanvas, _) | (MiddlePanTarget::TerminalBody, MiddlePanMode::Default) => false,
        (MiddlePanTarget::EmptyCanvas, _) | (MiddlePanTarget::TerminalBody, MiddlePanMode::Forced) => true,
    }
}

fn primary_selection_routing_active() -> bool {
    cfg!(target_os = "linux")
}

#[cfg(test)]
mod tests {
    use egui::{Event, Key, Modifiers, Vec2};

    use super::super::super::super::input::TerminalInputEvent;
    use super::super::super::CanvasPanSpaceKeyState;
    use super::{MiddlePanMode, MiddlePanTarget, next_middle_pan_active, primary_selection_routing_active};

    #[test]
    fn plain_space_is_delayed_until_release() {
        let mut state = CanvasPanSpaceKeyState::default();
        let press = space_press();
        let text = Event::Text(" ".to_owned());
        let release = space_release();

        assert!(
            state
                .filter_terminal_events(&[terminal_event(press.clone()), terminal_event(text.clone())], false)
                .is_empty()
        );

        let filtered = state.filter_terminal_events(&[terminal_event(release.clone())], false);
        assert_eq!(
            filtered,
            vec![terminal_event(press), terminal_event(text), terminal_event(release)]
        );
        assert!(matches!(state, CanvasPanSpaceKeyState::Idle));
    }

    #[test]
    fn space_candidate_is_dropped_once_drag_pan_claims_it() {
        let mut state = CanvasPanSpaceKeyState::default();

        assert!(
            state
                .filter_terminal_events(
                    &[
                        terminal_event(space_press()),
                        terminal_event(Event::Text(" ".to_owned()))
                    ],
                    false
                )
                .is_empty()
        );
        assert!(matches!(state, CanvasPanSpaceKeyState::Pending(_)));

        assert!(state.filter_terminal_events(&[], true).is_empty());
        assert!(matches!(state, CanvasPanSpaceKeyState::Consumed));

        assert!(
            state
                .filter_terminal_events(&[terminal_event(space_release())], false)
                .is_empty()
        );
        assert!(matches!(state, CanvasPanSpaceKeyState::Idle));
    }

    #[test]
    fn pending_space_flushes_before_later_non_space_input() {
        let mut state = CanvasPanSpaceKeyState::default();
        let press = space_press();
        let text = Event::Text(" ".to_owned());
        let letter = Event::Key {
            key: Key::A,
            physical_key: Some(Key::A),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };

        assert!(
            state
                .filter_terminal_events(&[terminal_event(press.clone()), terminal_event(text.clone())], false)
                .is_empty()
        );

        let filtered = state.filter_terminal_events(&[terminal_event(letter.clone())], false);
        assert_eq!(
            filtered,
            vec![terminal_event(press), terminal_event(text), terminal_event(letter)]
        );
        assert!(matches!(state, CanvasPanSpaceKeyState::Idle));
    }

    #[test]
    fn middle_pan_starts_on_empty_canvas() {
        assert!(next_middle_pan_active(
            false,
            true,
            MiddlePanTarget::EmptyCanvas,
            MiddlePanMode::Default,
            Vec2::new(4.0, 0.0)
        ));
    }

    #[test]
    fn middle_pan_does_not_start_on_terminal_body_without_modifier() {
        assert!(!next_middle_pan_active(
            false,
            true,
            MiddlePanTarget::TerminalBody,
            MiddlePanMode::Default,
            Vec2::new(4.0, 0.0)
        ));
    }

    #[test]
    fn middle_pan_overrides_terminal_body_with_ctrl_or_cmd() {
        assert!(next_middle_pan_active(
            false,
            true,
            MiddlePanTarget::TerminalBody,
            MiddlePanMode::Forced,
            Vec2::new(4.0, 0.0)
        ));
    }

    #[test]
    fn middle_pan_stays_active_until_button_release() {
        assert!(next_middle_pan_active(
            true,
            true,
            MiddlePanTarget::OutsideCanvas,
            MiddlePanMode::Default,
            Vec2::ZERO
        ));
        assert!(!next_middle_pan_active(
            true,
            false,
            MiddlePanTarget::EmptyCanvas,
            MiddlePanMode::Default,
            Vec2::ZERO
        ));
    }

    #[test]
    fn middle_pan_waits_for_motion_before_claiming_press() {
        assert!(!next_middle_pan_active(
            false,
            true,
            MiddlePanTarget::EmptyCanvas,
            MiddlePanMode::Default,
            Vec2::ZERO
        ));
    }

    #[test]
    fn escape_does_not_exit_fullscreen_when_device_panel_captures_keyboard() {
        use horizon_core::sync::{SyncDevicePanelMeta, SyncDeviceRole};
        use horizon_core::{DevicePanelState, Panel, PanelContent, PanelId, PanelKind};

        use crate::app::test_support::test_app;
        use crate::test_egui::DiscardTextures;

        let (_tmp, mut app) = test_app();
        let ws_id = app.board.create_workspace_at("Lab", [0.0, 0.0]);
        let (device, mirror) = DevicePanelState::synced_mirror(
            Some(&SyncDevicePanelMeta {
                framebuffer_width: 640,
                framebuffer_height: 480,
                connected: true,
                desktop_name: "Lab".into(),
                desktop_control: false,
                view_only: false,
            }),
            SyncDeviceRole::Full,
        );
        assert!(device.bridge().frame_slot().store_rgba(8, 8, vec![200u8; 8 * 8 * 4]));
        assert!(mirror.set_interactive(true));

        let panel_id = PanelId(8_100);
        app.board.panels.push(Panel::from_content(
            panel_id,
            ws_id,
            PanelKind::Device,
            PanelContent::Device(device),
        ));
        app.board.workspace_mut(ws_id).expect("ws").add_panel(panel_id);
        app.board.focused = Some(panel_id);
        app.fullscreen_panel = Some(panel_id);

        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(800.0, 600.0));
        let run_pass = |app: &mut super::super::super::HorizonApp, events: Vec<Event>, toggle: bool| {
            let _ = ctx
                .run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        if toggle {
                            app.handle_fullscreen_toggle(ui.ctx());
                        }
                        app.render_fullscreen_panel(ui, false);
                    },
                )
                .discard_textures();
        };
        let click_at = |pos: egui::Pos2| {
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ]
        };
        let escape = Event::Key {
            key: Key::Escape,
            physical_key: Some(Key::Escape),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let is_captured = |app: &super::super::super::HorizonApp| {
            app.panel_render_caches
                .device_ui_state
                .get(&panel_id)
                .is_some_and(crate::device_widget::DeviceUiState::keyboard_captured)
        };

        // Upload texture, then click inside the image to capture keyboard focus.
        run_pass(&mut app, vec![], false);
        run_pass(&mut app, click_at(egui::pos2(300.0, 300.0)), false);
        assert!(is_captured(&app), "clicking fullscreen device image must capture");

        // Pressing Escape while captured must NOT exit fullscreen.
        run_pass(&mut app, vec![escape.clone()], true);
        assert_eq!(app.fullscreen_panel, Some(panel_id));

        // Clicking outside the image releases capture; Escape then exits fullscreen.
        run_pass(&mut app, click_at(egui::pos2(8.0, 8.0)), false);
        assert!(!is_captured(&app));
        run_pass(&mut app, vec![escape], true);
        assert_eq!(app.fullscreen_panel, None);
    }

    #[test]
    fn primary_selection_routing_matches_linux_only_behavior() {
        assert_eq!(primary_selection_routing_active(), cfg!(target_os = "linux"));
    }

    fn terminal_event(event: Event) -> TerminalInputEvent {
        TerminalInputEvent {
            event,
            key_without_modifiers_text: None,
            observed_key: None,
        }
    }

    fn space_press() -> Event {
        Event::Key {
            key: Key::Space,
            physical_key: Some(Key::Space),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }
    }

    fn space_release() -> Event {
        Event::Key {
            key: Key::Space,
            physical_key: Some(Key::Space),
            pressed: false,
            repeat: false,
            modifiers: Modifiers::NONE,
        }
    }
}
