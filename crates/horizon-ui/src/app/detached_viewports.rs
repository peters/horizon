mod reattach;
mod shortcut_actions;

use std::collections::BTreeSet;

use egui::{
    Align, Button, Context, CornerRadius, Layout, Panel, Pos2, Rect, Stroke, Vec2, ViewportBuilder, ViewportCommand,
    ViewportId,
};
use horizon_core::{CanvasViewState, PanelKind, WindowConfig, WorkspaceId};

use crate::{branding, theme};

use super::util::{chrome_button, primary_shortcut_label, viewport_local_rect};
use super::{DetachedWorkspaceViewportState, HorizonApp, TOOLBAR_HEIGHT, WS_BG_PAD, WS_TITLE_HEIGHT};
use shortcut_actions::detached_shortcut_actions;

const DETACHED_WINDOW_OFFSET: f32 = 48.0;

impl HorizonApp {
    pub(super) fn workspace_is_detached(&self, workspace_id: WorkspaceId) -> bool {
        self.board
            .workspace(workspace_id)
            .is_some_and(|workspace| self.detached_workspaces.contains_key(&workspace.local_id))
    }

    /// Whether any workspace still lives in the root window. The root
    /// minimap renders only then; the overlay exclusion zone and every
    /// other consumer must share this predicate, or the minimap's corner
    /// becomes a phantom zone that eats clicks with nothing drawn there.
    pub(super) fn any_attached_workspace(&self) -> bool {
        self.board.workspaces.iter().any(|workspace| {
            !self.workspace_is_detached(workspace.id) && self.is_workspace_visible_in_board_mode(workspace.id)
        })
    }

    pub(super) fn workspace_collision_scope(
        &self,
        visible_detached_workspace: Option<WorkspaceId>,
    ) -> Vec<WorkspaceId> {
        visible_detached_workspace.map_or_else(
            || {
                self.board
                    .workspaces
                    .iter()
                    .filter(|workspace| {
                        !self.workspace_is_detached(workspace.id)
                            && self.is_workspace_visible_in_board_mode(workspace.id)
                    })
                    .map(|workspace| workspace.id)
                    .collect()
            },
            |workspace_id| vec![workspace_id],
        )
    }

    pub(super) fn workspace_can_detach(&self, workspace_id: WorkspaceId) -> bool {
        let Some(workspace) = self.board.workspace(workspace_id) else {
            return false;
        };
        !self.detached_workspaces.contains_key(&workspace.local_id)
    }

    pub(super) fn detach_workspace(&mut self, workspace_id: WorkspaceId) {
        if !self.workspace_can_detach(workspace_id) {
            return;
        }
        let Some(workspace) = self.board.workspace(workspace_id) else {
            return;
        };

        self.detached_workspaces.insert(
            workspace.local_id.clone(),
            DetachedWorkspaceViewportState::new(self.initial_detached_window_config(workspace_id)),
        );
        self.pending_detached_window_position_restore
            .insert(workspace.local_id.clone());
        self.mark_runtime_dirty();
    }

    pub(super) fn reattach_workspace(&mut self, ctx: &Context, workspace_id: WorkspaceId) {
        let Some(workspace_local_id) = self
            .board
            .workspace(workspace_id)
            .map(|workspace| workspace.local_id.clone())
        else {
            return;
        };
        self.schedule_detached_workspace_reattach(ctx, &workspace_local_id);
    }

    pub(super) fn focus_workspace_window(&self, ctx: &Context, workspace_id: WorkspaceId) -> bool {
        let Some(workspace) = self.board.workspace(workspace_id) else {
            return false;
        };
        if !self.detached_workspaces.contains_key(&workspace.local_id) {
            return false;
        }

        ctx.send_viewport_cmd_to(detached_viewport_id(&workspace.local_id), ViewportCommand::Focus);
        true
    }

    pub(super) fn render_detached_viewports(&mut self, ctx: &Context) {
        let local_ids: Vec<_> = self.detached_workspaces.keys().cloned().collect();
        let mut stale_local_ids = Vec::new();

        for local_id in local_ids {
            let Some(workspace_id) = self.board.workspace_id_by_local_id(&local_id) else {
                stale_local_ids.push(local_id);
                continue;
            };
            let Some(workspace) = self.board.workspace(workspace_id) else {
                stale_local_ids.push(local_id);
                continue;
            };
            let Some(window_config) = self
                .detached_workspaces
                .get(&local_id)
                .map(|state| state.window.clone())
            else {
                continue;
            };

            let viewport_id = detached_viewport_id(&local_id);
            // Consume the restore hint before rebuilding the child viewport so
            // native drags do not fight a stale saved outer position.
            let restore_window_position =
                consume_detached_position_restore(&mut self.pending_detached_window_position_restore, &local_id);
            let builder = detached_viewport_builder(&window_config, &workspace.name, restore_window_position);
            let local_id_for_viewport = local_id.clone();

            ctx.show_viewport_immediate(viewport_id, builder, |viewport_ui, _class| {
                // eframe repaints the root together with this child, so its
                // immediate repaint makes the root frame continuous too. Read it
                // here: egui advances the child's repaint state when its pass begins.
                if viewport_ui.ctx().requested_repaint_last_pass() {
                    self.frame_stats.mark_continuous();
                }
                self.render_detached_workspace_window(viewport_ui, workspace_id, &local_id_for_viewport);
            });
        }

        if !stale_local_ids.is_empty() {
            for local_id in stale_local_ids {
                self.detached_workspaces.remove(&local_id);
                self.pending_detached_window_position_restore.remove(&local_id);
            }
            self.mark_runtime_dirty();
        }
    }

    fn render_detached_workspace_window(
        &mut self,
        ui: &mut egui::Ui,
        workspace_id: WorkspaceId,
        workspace_local_id: &str,
    ) {
        let ctx = &ui.ctx().clone();
        if ctx.input(|input| input.viewport().close_requested()) {
            // Keep the native window alive for the remainder of this pass.
            // Dropping the viewport immediately can make winit query a dead X11
            // handle before the backend prunes the child viewport on the next pass.
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.schedule_detached_workspace_reattach(ctx, workspace_local_id);
            return;
        }
        self.sync_detached_window_config(ctx, workspace_local_id);
        self.fit_detached_canvas_view_once(ctx, workspace_id, workspace_local_id);

        let Some(workspace_name) = self
            .board
            .workspace(workspace_id)
            .map(|workspace| workspace.name.clone())
        else {
            self.detached_workspaces.remove(workspace_local_id);
            self.mark_runtime_dirty();
            return;
        };

        let saved_canvas_view = self.canvas_view;
        let saved_pan_target = self.pan_target;
        let saved_is_panning = self.is_panning;
        let saved_middle_pan_active = self.middle_pan_active;
        let saved_canvas_pan_input_claimed = self.canvas_pan_input_claimed;
        let saved_pending_space_pan_key = self.pending_space_pan_key.clone();
        let saved_terminal_keyboard_events = std::mem::take(&mut self.terminal_keyboard_events);
        // Detached rendering must not overwrite root-window hit-testing or
        // close requests that were collected earlier in the frame.
        let saved_panel_screen_rects = std::mem::take(&mut self.panel_screen_rects);
        let saved_terminal_body_screen_rects = std::mem::take(&mut self.terminal_body_screen_rects);
        let saved_panel_screen_order = std::mem::take(&mut self.panel_screen_order);
        let saved_panels_to_close = std::mem::take(&mut self.panels_to_close);
        let saved_workspace_screen_rects = std::mem::take(&mut self.workspace_screen_rects);
        let saved_canvas_backdrop_cache = std::mem::take(&mut self.canvas_backdrop_cache);
        if !self.restore_detached_viewport_state(workspace_local_id) {
            self.panel_screen_rects = saved_panel_screen_rects;
            self.terminal_body_screen_rects = saved_terminal_body_screen_rects;
            self.panel_screen_order = saved_panel_screen_order;
            self.panels_to_close = saved_panels_to_close;
            self.workspace_screen_rects = saved_workspace_screen_rects;
            self.canvas_backdrop_cache = saved_canvas_backdrop_cache;
            return;
        }

        // Keyboard/text events are collected exactly once, by
        // handle_canvas_pan_in_rect below: a second pass would consume the
        // one-shot frame keyboard metadata twice.
        self.filter_held_navigation_keys(ctx);
        let session_picker_open =
            super::panels::session_picker_panel(ctx).is_some_and(|panel| self.board.panel(panel).is_some());
        if !self.host_dialog_open() && !session_picker_open {
            self.handle_detached_shortcuts(ctx, workspace_id);
        }
        self.render_detached_toolbar(ui, workspace_id, workspace_local_id, &workspace_name);

        let canvas_rect = detached_canvas_rect(ctx);
        self.apply_pending_device_reveal(workspace_local_id, canvas_rect);
        if self
            .detached_workspaces
            .get_mut(workspace_local_id)
            .is_some_and(|state| std::mem::take(&mut state.pending_fit))
        {
            let _ = self.fit_workspace_in_rect(workspace_id, canvas_rect);
        }
        let workspace_bounds = self.board.workspace_bounds_map();
        self.handle_canvas_pan_in_rect(ctx, canvas_rect, Some(workspace_id));
        // A detached window has no Settings panel beside its canvas.
        let _ = self.render_canvas(ui, canvas_rect.min, None);
        self.render_detached_workspace_backgrounds(ctx, &workspace_bounds, canvas_rect, workspace_id);
        self.render_browser_connector_lines(ctx, canvas_rect, Some(workspace_id));
        self.record_detached_device_presentation(workspace_id, canvas_rect);
        self.render_panels_for_workspace(ctx, workspace_id);
        let session_picker_open = session_picker_open
            || super::panels::session_picker_panel(ctx).is_some_and(|panel| self.board.panel(panel).is_some());
        if session_picker_open {
            self.clear_file_drop_state(ctx);
        } else {
            self.render_file_drop_highlight(ctx);
        }
        self.render_mirror_upload_cards(ctx);
        self.render_workspace_minimap(
            ctx,
            &workspace_bounds,
            workspace_id,
            canvas_rect,
            super::minimap::minimap_area_id(Some(workspace_local_id)),
        );
        self.render_detached_overlays(ctx, workspace_id, canvas_rect, session_picker_open);

        self.finish_detached_device_presentation(ctx, workspace_id, canvas_rect);
        self.apply_deferred_browser_canvas_zoom(ctx, canvas_rect);
        self.persist_detached_viewport_state(workspace_local_id);

        self.canvas_view = saved_canvas_view;
        self.pan_target = saved_pan_target;
        self.is_panning = saved_is_panning;
        self.middle_pan_active = saved_middle_pan_active;
        self.canvas_pan_input_claimed = saved_canvas_pan_input_claimed;
        self.pending_space_pan_key = saved_pending_space_pan_key;
        self.terminal_keyboard_events = saved_terminal_keyboard_events;
        self.panels_to_close = saved_panels_to_close;
        self.panel_screen_rects = saved_panel_screen_rects;
        self.terminal_body_screen_rects = saved_terminal_body_screen_rects;
        self.panel_screen_order = saved_panel_screen_order;
        self.workspace_screen_rects = saved_workspace_screen_rects;
        self.canvas_backdrop_cache = saved_canvas_backdrop_cache;
    }

    fn render_detached_overlays(
        &mut self,
        ctx: &Context,
        workspace_id: WorkspaceId,
        canvas_rect: Rect,
        session_picker_open: bool,
    ) {
        if !self.host_dialog_open() && !session_picker_open {
            self.handle_workspace_file_drop(ctx, workspace_id, canvas_rect);
        }
        self.render_ssh_upload_flow(ctx);
        self.render_browser_file_chooser(ctx, Some(workspace_id));
        self.render_sync_notice(ctx);
        self.render_home_file_preview(ctx);
        if self.pan_target.is_some() {
            ctx.request_repaint();
        }
    }

    fn fit_detached_canvas_view_once(&mut self, ctx: &Context, workspace_id: WorkspaceId, workspace_local_id: &str) {
        let fitted_canvas_view = self.detached_canvas_view(ctx, workspace_id);
        let Some(detached_state) = self.detached_workspaces.get_mut(workspace_local_id) else {
            return;
        };
        if !detached_state.initial_fit_pending {
            return;
        }

        detached_state.canvas_view = fitted_canvas_view;
        detached_state.pan_target = None;
        detached_state.interaction = super::DetachedCanvasInteractionState::default();
        detached_state.initial_fit_pending = false;
    }

    // The root-window shortcut dispatch only sees root-viewport input, so the
    // shortcuts advertised in the detached toolbar are handled here with the
    // detached viewport's own input state.
    fn handle_detached_shortcuts(&mut self, ctx: &Context, workspace_id: WorkspaceId) {
        let actions = ctx.input(|input| detached_shortcut_actions(&input.events, &self.shortcuts));

        if actions.fit_workspace {
            let _ = self.fit_workspace_in_rect(workspace_id, detached_canvas_rect(ctx));
        }
        if actions.toggle_minimap {
            self.minimap_visible = !self.minimap_visible;
        }
    }

    fn render_detached_toolbar(
        &mut self,
        ui: &mut egui::Ui,
        workspace_id: WorkspaceId,
        workspace_local_id: &str,
        workspace_name: &str,
    ) {
        let ctx = &ui.ctx().clone();
        let fit_shortcut = self
            .shortcuts
            .fit_active_workspace
            .display_label(primary_shortcut_label());
        let minimap_shortcut = self.shortcuts.toggle_minimap.display_label(primary_shortcut_label());
        let minimap_label = if self.minimap_visible {
            "Hide Minimap"
        } else {
            "Show Minimap"
        };

        Panel::top(egui::Id::unique(("detached_workspace_toolbar", workspace_local_id))).show(ui, |ui| {
            if super::panels::session_picker_panel(ctx).is_some() {
                ui.disable();
            }
            ui.set_height(TOOLBAR_HEIGHT);
            ui.painter()
                .rect_filled(ui.max_rect(), CornerRadius::ZERO, theme::TITLEBAR_BG());
            ui.painter().line_segment(
                [
                    Pos2::new(ui.max_rect().min.x, ui.max_rect().max.y),
                    Pos2::new(ui.max_rect().max.x, ui.max_rect().max.y),
                ],
                Stroke::new(1.0_f32, theme::alpha(theme::BORDER_SUBTLE(), 170)),
            );

            ui.horizontal(|ui| {
                ui.add_space(12.0);
                ui.label(
                    egui::RichText::new(workspace_name)
                        .color(theme::FG())
                        .size(13.5)
                        .strong(),
                );
                ui.label(
                    egui::RichText::new("Detached Workspace")
                        .color(theme::FG_DIM())
                        .size(10.5),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(
                            Button::new(
                                egui::RichText::new("Attach to Main Window")
                                    .size(11.5)
                                    .color(theme::FG_SOFT()),
                            )
                            .frame(false),
                        )
                        .clicked()
                    {
                        self.schedule_detached_workspace_reattach(ctx, workspace_local_id);
                    }

                    if ui
                        .add(chrome_button("Fit Workspace").min_size(Vec2::new(126.0, 30.0)))
                        .on_hover_text(fit_shortcut.as_str())
                        .clicked()
                    {
                        let _ = self.fit_workspace_in_rect(workspace_id, detached_canvas_rect(ctx));
                    }

                    if ui
                        .add(chrome_button(minimap_label).min_size(Vec2::new(124.0, 30.0)))
                        .on_hover_text(minimap_shortcut.as_str())
                        .clicked()
                    {
                        self.minimap_visible = !self.minimap_visible;
                    }
                });
            });
        });
    }

    fn restore_detached_viewport_state(&mut self, workspace_local_id: &str) -> bool {
        let Some(detached_state) = self.detached_workspaces.get_mut(workspace_local_id) else {
            return false;
        };

        self.canvas_view = detached_state.canvas_view;
        self.pan_target = detached_state.pan_target;
        self.is_panning = detached_state.interaction.is_panning;
        self.middle_pan_active = detached_state.interaction.middle_pan_active;
        self.canvas_pan_input_claimed = detached_state.interaction.canvas_pan_input_claimed;
        self.pending_space_pan_key = detached_state.interaction.pending_space_pan_key.clone();
        self.terminal_keyboard_events.clear();
        self.panel_screen_rects = std::mem::take(&mut detached_state.panel_screen_rects);
        self.terminal_body_screen_rects = std::mem::take(&mut detached_state.terminal_body_screen_rects);
        self.panel_screen_order = std::mem::take(&mut detached_state.panel_screen_order);
        self.canvas_backdrop_cache = std::mem::take(&mut detached_state.canvas_backdrop_cache);
        true
    }

    fn persist_detached_viewport_state(&mut self, workspace_local_id: &str) {
        let Some(detached_state) = self.detached_workspaces.get_mut(workspace_local_id) else {
            return;
        };

        detached_state.canvas_view = self.canvas_view;
        detached_state.pan_target = self.pan_target;
        detached_state.interaction.is_panning = self.is_panning;
        detached_state.interaction.middle_pan_active = self.middle_pan_active;
        detached_state.interaction.canvas_pan_input_claimed = self.canvas_pan_input_claimed;
        detached_state.interaction.pending_space_pan_key = self.pending_space_pan_key.clone();
        detached_state.panel_screen_rects = std::mem::take(&mut self.panel_screen_rects);
        detached_state.terminal_body_screen_rects = std::mem::take(&mut self.terminal_body_screen_rects);
        detached_state.panel_screen_order = std::mem::take(&mut self.panel_screen_order);
        detached_state.canvas_backdrop_cache = std::mem::take(&mut self.canvas_backdrop_cache);
    }

    fn render_panels_for_workspace(&mut self, ctx: &Context, workspace_id: WorkspaceId) {
        self.panel_screen_rects.clear();
        self.terminal_body_screen_rects.clear();
        self.panel_screen_order.clear();
        let workspace_collision_ids = self.workspace_collision_scope(Some(workspace_id));

        self.workspace_colors.clear();
        self.workspace_colors.extend(
            self.board
                .workspaces
                .iter()
                .map(|workspace| (workspace.id, theme::workspace_accent(workspace.color_idx))),
        );

        let mut panel_ids = self
            .board
            .workspace(workspace_id)
            .map(|workspace| workspace.panels.clone())
            .unwrap_or_default();
        panel_ids.retain(|panel_id| self.board.panel(*panel_id).is_some_and(|panel| panel.visible));
        let focused = self.board.focused;
        panel_ids.sort_by_key(|panel_id| Some(*panel_id) == focused);

        let canvas_rect = detached_canvas_rect(ctx);
        let has_browser = panel_ids.iter().any(|panel_id| {
            self.board
                .panel(*panel_id)
                .is_some_and(|panel| panel.kind == PanelKind::Browser)
        });
        let browser_events = if has_browser {
            self.terminal_keyboard_events
                .iter()
                .map(|input| input.event.clone())
                .collect()
        } else {
            Vec::new()
        };
        let frame_has_pointer_button = browser_events
            .iter()
            .any(|event| matches!(event, egui::Event::PointerButton { .. }));
        self.panels_to_close.clear();
        let host_dialog_open = self.host_dialog_open();
        for panel_id in panel_ids {
            if self.render_panel(
                ctx,
                canvas_rect,
                panel_id,
                &workspace_collision_ids,
                &browser_events,
                crate::app::panels::PanelRenderScope {
                    detached: true,
                    host_dialog_open,
                    frame_has_pointer_button,
                },
            ) {
                self.panels_to_close.push(panel_id);
            }
        }

        self.apply_panel_transitions(ctx);
        self.apply_pending_workspace_changes();
    }

    fn detached_canvas_view(&self, ctx: &Context, workspace_id: WorkspaceId) -> CanvasViewState {
        let canvas_rect = detached_canvas_rect(ctx);
        if let Some((min, max)) = self.board.workspace_bounds(workspace_id) {
            let pos = Pos2::new(min[0] - WS_BG_PAD, min[1] - WS_BG_PAD - WS_TITLE_HEIGHT);
            let size = Vec2::new(
                max[0] - min[0] + 2.0 * WS_BG_PAD,
                max[1] - min[1] + 2.0 * WS_BG_PAD + WS_TITLE_HEIGHT,
            );
            return CanvasViewState::new([40.0 - pos.x, canvas_rect.height() * 0.5 - (pos.y + size.y * 0.5)], 1.0);
        }

        self.board
            .workspace(workspace_id)
            .map_or(CanvasViewState::default(), |workspace| {
                CanvasViewState::new(
                    [
                        40.0 - workspace.position[0],
                        canvas_rect.height() * 0.5 - workspace.position[1],
                    ],
                    1.0,
                )
            })
    }

    fn initial_detached_window_config(&self, workspace_id: WorkspaceId) -> WindowConfig {
        let (width, height) = if let Some((min, max)) = self.board.workspace_bounds(workspace_id) {
            (
                (max[0] - min[0] + 2.0 * WS_BG_PAD + 80.0).clamp(800.0, 7680.0),
                (max[1] - min[1] + 2.0 * WS_BG_PAD + TOOLBAR_HEIGHT + 48.0).clamp(600.0, 4320.0),
            )
        } else {
            (960.0, 720.0)
        };

        WindowConfig {
            width,
            height,
            x: self.window_config.x.map(|x| x + DETACHED_WINDOW_OFFSET),
            y: self.window_config.y.map(|y| y + DETACHED_WINDOW_OFFSET),
        }
    }

    fn sync_detached_window_config(&mut self, ctx: &Context, workspace_local_id: &str) {
        let (inner_rect, outer_rect) = ctx.input(|input| (input.viewport().inner_rect, input.viewport().outer_rect));
        let Some(detached_state) = self.detached_workspaces.get_mut(workspace_local_id) else {
            return;
        };
        let window_config = &mut detached_state.window;

        let mut changed = false;
        if let Some(rect) = inner_rect {
            let new_w = rect.width();
            let new_h = rect.height();
            if (new_w - window_config.width).abs() > 1.0 || (new_h - window_config.height).abs() > 1.0 {
                window_config.width = new_w;
                window_config.height = new_h;
                changed = true;
            }
        }

        if let Some(pos) = outer_rect {
            let new_x = pos.min.x;
            let new_y = pos.min.y;
            let moved = window_config.x.is_none_or(|x| (x - new_x).abs() > 1.0)
                || window_config.y.is_none_or(|y| (y - new_y).abs() > 1.0);
            if moved {
                window_config.x = Some(new_x);
                window_config.y = Some(new_y);
                changed = true;
            }
        }

        if changed {
            self.mark_runtime_dirty();
        }
    }

    fn schedule_detached_workspace_reattach(&mut self, ctx: &Context, workspace_local_id: &str) {
        if self.pending_detached_reattach.insert(workspace_local_id.to_string()) {
            self.mark_runtime_dirty();
            ctx.request_repaint_of(ViewportId::ROOT);
        }
    }
}

fn detached_viewport_id(workspace_local_id: &str) -> ViewportId {
    ViewportId(egui::Id::unique(("detached_workspace", workspace_local_id)))
}

fn consume_detached_position_restore(
    pending_detached_window_position_restore: &mut BTreeSet<String>,
    workspace_local_id: &str,
) -> bool {
    pending_detached_window_position_restore.remove(workspace_local_id)
}

pub(super) fn detached_canvas_rect(ctx: &Context) -> Rect {
    let viewport = viewport_local_rect(ctx);
    Rect::from_min_max(Pos2::new(viewport.min.x, viewport.min.y + TOOLBAR_HEIGHT), viewport.max)
}

fn detached_viewport_builder(
    window_config: &WindowConfig,
    workspace_name: &str,
    restore_window_position: bool,
) -> ViewportBuilder {
    let mut builder = ViewportBuilder::default()
        .with_title(format!("{workspace_name} · {}", branding::APP_NAME))
        .with_icon(branding::app_icon())
        .with_decorations(true)
        .with_transparent(false)
        .with_min_inner_size([800.0, 600.0])
        .with_resizable(true);

    if restore_window_position {
        builder = builder.with_inner_size([window_config.width, window_config.height]);

        if let (Some(x), Some(y)) = (window_config.x, window_config.y) {
            builder = builder.with_position([x, y]);
        }
    }

    if cfg!(target_os = "linux") {
        builder = builder.with_app_id(branding::APP_ID);
    }

    builder
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::app::test_support::{
        editor_workspace_state, raw_input, run_app_frame_with_input, test_app, test_app_with_config_and_startup,
    };
    use crate::app::{WS_BG_PAD, WS_TITLE_HEIGHT};
    use crate::test_egui::DiscardTextures;
    use egui::{Event, RawInput};

    use super::{consume_detached_position_restore, detached_viewport_builder, detached_viewport_id};
    use horizon_core::{
        CanvasViewState, Config, DetachedWorkspaceState, RuntimeState, StartupDecision, WindowConfig, WorkspaceId,
    };

    const POSITION_TOLERANCE: f32 = 0.01;

    fn reattach_test_app(
        organize_workspaces_on_session_load: bool,
    ) -> (tempfile::TempDir, egui::Context, super::HorizonApp) {
        let mut config = Config::default();
        config.features.organize_workspaces_on_session_load = organize_workspaces_on_session_load;
        let runtime_state = RuntimeState {
            detached_workspaces: vec![DetachedWorkspaceState {
                workspace_local_id: "detached".to_string(),
                window: WindowConfig::default(),
            }],
            workspaces: vec![
                editor_workspace_state("left", [100.0, 300.0]),
                editor_workspace_state("detached", [105.0, 305.0]),
                editor_workspace_state("right", [700.0, 500.0]),
            ],
            ..RuntimeState::default()
        };

        let (temp, ctx, mut app) = test_app_with_config_and_startup(
            &config,
            StartupDecision::Ephemeral {
                runtime_state: Box::new(runtime_state),
            },
        );
        let left = workspace_id(&app, "left");
        let detached = workspace_id(&app, "detached");
        let left_frame = workspace_frame(&app, left);
        let detached_frame = workspace_frame(&app, detached);
        assert!(app.board.translate_workspace(
            detached,
            [
                left_frame[0] + 5.0 - detached_frame[0],
                left_frame[1] + 5.0 - detached_frame[1],
            ],
        ));
        assert!(frames_overlap(workspace_frame(&app, detached), left_frame));
        (temp, ctx, app)
    }

    fn workspace_frame(app: &super::HorizonApp, workspace_id: WorkspaceId) -> [f32; 4] {
        let (min, max) = app.board.workspace_bounds(workspace_id).expect("workspace bounds");
        [
            min[0] - WS_BG_PAD,
            min[1] - WS_BG_PAD - WS_TITLE_HEIGHT,
            max[0] + WS_BG_PAD,
            max[1] + WS_BG_PAD,
        ]
    }

    fn workspace_id(app: &super::HorizonApp, local_id: &str) -> WorkspaceId {
        app.board
            .workspace_id_by_local_id(local_id)
            .expect("workspace local id")
    }

    fn assert_attached_workspaces_form_organized_row(app: &mut super::HorizonApp) {
        let frames: Vec<_> = app
            .board
            .workspaces
            .iter()
            .filter(|workspace| !app.workspace_is_detached(workspace.id))
            .map(|workspace| workspace_frame(app, workspace.id))
            .collect();

        for pair in frames.windows(2) {
            assert!(
                (pair[0][1] - pair[1][1]).abs() <= POSITION_TOLERANCE,
                "expected aligned frame tops, got {pair:?}"
            );
            assert!(
                pair[0][0] < pair[1][0],
                "expected sidebar order left-to-right, got {pair:?}"
            );
            assert!(
                !frames_overlap(pair[0], pair[1]),
                "expected separated frames, got {pair:?}"
            );
        }

        let alignment = super::super::actions::align_attached_workspaces(&mut app.board, &app.detached_workspaces)
            .expect("multiple attached workspaces");
        assert!(
            !alignment.positions_changed,
            "reattachment must already match Ctrl+Shift+A"
        );
    }

    fn frames_overlap(left: [f32; 4], right: [f32; 4]) -> bool {
        !(left[2] <= right[0] || right[2] <= left[0] || left[3] <= right[1] || right[3] <= left[1])
    }

    #[test]
    fn detached_viewport_builder_only_restores_window_state_when_requested() {
        let window = WindowConfig {
            width: 1280.0,
            height: 720.0,
            x: Some(240.0),
            y: Some(120.0),
        };

        let restored = detached_viewport_builder(&window, "Alpha", true);
        let live = detached_viewport_builder(&window, "Alpha", false);

        assert_eq!(restored.position, Some(egui::pos2(240.0, 120.0)));
        assert_eq!(live.position, None);
        assert_eq!(restored.inner_size, Some(egui::vec2(1280.0, 720.0)));
        assert_eq!(live.inner_size, None);
    }

    #[test]
    fn detached_position_restore_is_consumed_once() {
        let workspace_local_id = "ws-alpha".to_string();
        let mut pending = BTreeSet::from([workspace_local_id.clone()]);

        assert!(consume_detached_position_restore(&mut pending, &workspace_local_id));
        assert!(!consume_detached_position_restore(&mut pending, &workspace_local_id));
        assert!(!consume_detached_position_restore(&mut pending, "ws-beta"));
    }

    #[test]
    fn detached_viewport_input_is_collected_before_panel_rendering() {
        let (_temp, mut app) = test_app();
        let ctx = egui::Context::default();
        let viewport_id = detached_viewport_id("ws-browser");
        let events = vec![
            Event::PointerMoved(egui::pos2(420.0, 240.0)),
            Event::Text("detached browser input".to_string()),
        ];
        let mut input = RawInput {
            viewport_id,
            events: events.clone(),
            ..RawInput::default()
        };
        input.viewports.entry(viewport_id).or_default();

        let _ = ctx
            .run_ui(input, |ui| {
                app.handle_canvas_pan_in_rect(
                    ui.ctx(),
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 600.0)),
                    None,
                );
            })
            .discard_textures();

        let collected = app
            .terminal_keyboard_events
            .iter()
            .map(|input| input.event.clone())
            .collect::<Vec<_>>();
        assert_eq!(collected, events);
    }

    #[test]
    fn root_navigation_release_is_consumed_after_focus_moves_to_detached_window() {
        let (_temp, mut app) = test_app();
        let ctx = egui::Context::default();
        let workspace = app.board.create_workspace("detached navigation");
        let local_id = app.board.workspace(workspace).unwrap().local_id.clone();
        app.detach_workspace(workspace);
        let binding = horizon_core::ShortcutBinding::parse("Escape").unwrap();
        let _ = ctx
            .run_ui(RawInput::default(), |_ui| app.consume_navigation_key(&ctx, binding))
            .discard_textures();
        let viewport_id = detached_viewport_id(&local_id);
        for (pressed, should_pass) in [(false, false), (true, true)] {
            let key = Event::Key {
                key: egui::Key::Escape,
                physical_key: Some(egui::Key::Escape),
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            };
            let mut input = raw_input([800.0, 600.0], None);
            input.viewport_id = viewport_id;
            input.events = vec![key];
            input.viewports.entry(viewport_id).or_default().focused = Some(true);
            let _ = ctx
                .run_ui(input, |ui| {
                    app.render_detached_workspace_window(ui, workspace, &local_id);
                    assert_eq!(
                        ctx.input(|input| input.events.iter().any(|event| matches!(event, Event::Key { .. }))),
                        should_pass,
                        "navigation must own release across viewports but preserve a fresh press"
                    );
                })
                .discard_textures();
        }
    }

    #[test]
    fn direct_reattach_reuses_enabled_session_organization() {
        let (_temp, ctx, mut app) = reattach_test_app(true);
        app.apply_startup_workspace_organization(&ctx)
            .expect("initial attached workspaces should organize");
        let detached = workspace_id(&app, "detached");
        app.canvas_view = CanvasViewState::new([4_000.0, -2_000.0], 1.0);
        app.pan_target = None;

        app.reattach_workspace(&ctx, detached);
        app.process_pending_detached_reattach(&ctx);

        assert!(!app.workspace_is_detached(detached));
        assert_attached_workspaces_form_organized_row(&mut app);
        assert!(
            app.pan_target.is_some(),
            "reattachment should reuse the shortcut's view target"
        );
        assert!(app.runtime_dirty_since.is_some());
    }

    #[test]
    fn direct_reattach_requests_a_root_repaint_when_newly_queued() {
        let (_temp, ctx, mut app) = reattach_test_app(false);
        let detached = workspace_id(&app, "detached");
        let repaint_requests = Arc::new(AtomicUsize::new(0));
        let repaint_requests_for_callback = Arc::clone(&repaint_requests);
        ctx.set_request_repaint_callback(move |info| {
            if info.viewport_id == egui::ViewportId::ROOT && info.delay.is_zero() {
                repaint_requests_for_callback.fetch_add(1, Ordering::Relaxed);
            }
        });

        app.reattach_workspace(&ctx, detached);

        assert!(app.pending_detached_reattach.contains("detached"));
        assert!(repaint_requests.load(Ordering::Relaxed) > 0);
    }

    #[test]
    fn deferred_reattach_reuses_enabled_session_organization() {
        let (_temp, ctx, mut app) = reattach_test_app(true);
        app.apply_startup_workspace_organization(&ctx)
            .expect("initial attached workspaces should organize");
        let detached = workspace_id(&app, "detached");
        app.pending_detached_reattach.insert("detached".to_string());

        app.process_pending_detached_reattach(&ctx);

        assert!(!app.workspace_is_detached(detached));
        assert_attached_workspaces_form_organized_row(&mut app);
        assert!(app.runtime_dirty_since.is_some());
    }

    #[test]
    fn pending_reattach_is_rendered_in_the_root_processing_frame() {
        let config = Config::default();
        let runtime_state = RuntimeState {
            canvas_view: Some(CanvasViewState::default()),
            detached_workspaces: vec![DetachedWorkspaceState {
                workspace_local_id: "detached".to_string(),
                window: WindowConfig::default(),
            }],
            workspaces: vec![
                editor_workspace_state("left", [0.0, 40.0]),
                editor_workspace_state("detached", [500.0, 40.0]),
            ],
            ..RuntimeState::default()
        };
        let (_temp, ctx, mut app) = test_app_with_config_and_startup(
            &config,
            StartupDecision::Ephemeral {
                runtime_state: Box::new(runtime_state),
            },
        );
        let detached = workspace_id(&app, "detached");
        app.theme_applied = true;
        app.initial_pan_done = true;
        app.root_viewport_stabilizer = None;
        app.pending_detached_reattach.insert("detached".to_string());
        let size = [app.window_config.width, app.window_config.height];

        run_app_frame_with_input(&ctx, &mut app, raw_input(size, None));

        assert!(!app.workspace_is_detached(detached));
        assert!(
            app.workspace_screen_rects
                .iter()
                .any(|(workspace_id, _)| *workspace_id == detached),
            "the returning workspace must render in the root frame that removes its child viewport"
        );
    }

    #[test]
    fn reattach_separates_overlap_without_organizing_freeform_workspaces() {
        let (_temp, ctx, mut app) = reattach_test_app(false);
        let left = workspace_id(&app, "left");
        let right = workspace_id(&app, "right");
        let detached = workspace_id(&app, "detached");
        let left_before = app.board.workspace(left).expect("left workspace").position;
        let right_before = app.board.workspace(right).expect("right workspace").position;

        app.reattach_workspace(&ctx, detached);
        app.process_pending_detached_reattach(&ctx);

        assert!(!app.workspace_is_detached(detached));
        assert_eq!(
            app.board
                .workspace(left)
                .expect("left workspace")
                .position
                .map(f32::to_bits),
            left_before.map(f32::to_bits)
        );
        assert_eq!(
            app.board
                .workspace(right)
                .expect("right workspace")
                .position
                .map(f32::to_bits),
            right_before.map(f32::to_bits)
        );
        let detached_frame = workspace_frame(&app, detached);
        assert!(!frames_overlap(detached_frame, workspace_frame(&app, left)));
        assert!(!frames_overlap(detached_frame, workspace_frame(&app, right)));
        assert!(app.runtime_dirty_since.is_some());
    }

    #[test]
    fn root_and_detached_viewports_keep_independent_backdrop_caches() {
        use egui::{Pos2, Rect, Vec2};

        let (_temp, _ctx, mut app) = reattach_test_app(false);
        let detached_id = workspace_id(&app, "detached");
        let local_id = app
            .board
            .workspace(detached_id)
            .expect("detached workspace")
            .local_id
            .clone();
        let root_rect = Rect::from_min_size(Pos2::new(210.0, 46.0), Vec2::new(1200.0, 800.0));
        let detached_rect = Rect::from_min_size(Pos2::new(0.0, 46.0), Vec2::new(900.0, 620.0));
        let _held = crate::test_egui::with_theme(crate::theme::ResolvedTheme::Dark);

        for _ in 0..3 {
            let _ = app.canvas_backdrop_cache.shapes(root_rect, 1.0);
            let saved_root = std::mem::take(&mut app.canvas_backdrop_cache);
            assert!(app.restore_detached_viewport_state(&local_id));
            let _ = app.canvas_backdrop_cache.shapes(detached_rect, 1.0);
            app.persist_detached_viewport_state(&local_id);
            app.canvas_backdrop_cache = saved_root;
        }

        assert_eq!(app.canvas_backdrop_cache.build_count(), 1);
        assert_eq!(
            app.detached_workspaces
                .get(&local_id)
                .expect("detached state")
                .canvas_backdrop_cache
                .build_count(),
            1
        );
    }
}
