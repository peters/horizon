use std::path::PathBuf;
use std::time::Duration;

use egui::{Context, Id, Margin, Order, Pos2, Rect, Stroke};
use horizon_core::WorkspaceId;

use crate::app::HorizonApp;
use crate::dir_picker::{DirPicker, DirPickerAction, DirPickerPurpose};
use crate::theme;

use super::PresetPickerAction;
use super::support::{preset_panel_options, preset_picker_heading, render_grouped_preset_rows};

const CHECKOUT_CACHE_TTL: Duration = Duration::from_secs(60);
/// Longest wait at exit for a running clone to stop `git` and remove its folder.
const CLONE_EXIT_WAIT: Duration = Duration::from_secs(2);

impl HorizonApp {
    pub(in crate::app) fn flush_recent_folder_events(&mut self) {
        let events = self.board.take_recent_folder_events();
        if events.is_empty() {
            return;
        }
        let persistent = self.active_session.as_ref().is_some_and(|session| session.persistent);
        if !persistent {
            return;
        }
        let now_secs = horizon_core::recent_folders::current_unix_secs();
        for event in events {
            match event {
                horizon_core::RecentFolderEvent::Used(path) => {
                    let name = horizon_core::recent_folders::folder_display_name(&path);
                    self.recent_folders.record(path, name, now_secs);
                }
                horizon_core::RecentFolderEvent::Closed(path) => {
                    self.recent_folders.refresh(path, now_secs);
                }
            }
        }
    }

    /// Closes the picker before the process exits. A running clone is
    /// cancelled and waited for within a bound, because the exit ends the
    /// worker thread that would stop `git` and remove the partial folder.
    pub(in crate::app) fn close_dir_picker_for_exit(&mut self) {
        if let Some(mut picker) = self.dir_picker.take()
            && !picker.cancel_clone_and_wait(CLONE_EXIT_WAIT)
        {
            tracing::warn!("clone cleanup did not finish before exit; a partial folder can remain");
        }
    }

    pub(in crate::app) fn preset_picker_rect(&self, ctx: &Context) -> Option<Rect> {
        self.pending_preset_pick?;
        ctx.memory(|memory| memory.area_rect(Id::unique("canvas_preset_picker")))
    }

    pub(in crate::app) fn render_dir_picker(&mut self, ctx: &Context) {
        let Some(picker) = self.dir_picker.as_mut() else {
            return;
        };

        let mut lister = self.sync.home_folder_lister();
        let mut cloner = self.sync.home_repo_cloner();
        let action = picker.show_with_home_services(ctx, Some(&mut lister), Some(&mut cloner));
        if let Some(result) = picker.take_completed_checkout_search() {
            self.checkout_cache.update(result);
        }
        let github_updates = picker.take_github_updates();
        if let Some(status) = github_updates.status {
            self.github_repo_cache.record_status(status);
        }
        if let Some(list_result) = github_updates.list_result {
            self.github_repo_cache.record_list(list_result);
        }
        if let Some(destination) = github_updates.completed_clone_destination {
            self.github_repo_cache.record_clone_completed(&destination);
        }

        match action {
            DirPickerAction::None => {}
            DirPickerAction::Cancelled => self.dir_picker = None,
            DirPickerAction::Selected(path, purpose) => {
                self.dir_picker = None;
                self.execute_dir_picker_result(ctx, path.as_ref(), *purpose);
            }
            DirPickerAction::RemoteCloneDone {
                node_id,
                workspace_id,
                folder,
            } => {
                self.dir_picker = None;
                if let Some(remote_ws_id) = workspace_id {
                    self.select_or_queue_remote_workspace(ctx, &node_id, &remote_ws_id);
                } else if let Some(folder) = folder
                    && !self.select_remote_workspace_in_folder(ctx, &node_id, &folder)
                {
                    self.create_workspace_on_home(&node_id, Some(folder.as_path()));
                }
            }
        }
    }

    pub(in crate::app) fn open_new_workspace_dir_picker(&mut self, ctx: &Context) {
        if self.try_open_home_workspace_picker(ctx) {
            return;
        }
        self.switch_to_local_for_created_workspace(ctx);
        self.open_workspace_dir_picker(ctx, DirPickerPurpose::WorkspaceFolder);
        ctx.request_repaint();
    }

    fn open_workspace_dir_picker(&mut self, ctx: &Context, purpose: DirPickerPurpose) {
        let repaint = ctx.clone();
        let recents_rx = self
            .recent_folders
            .request_snapshot(Some(Box::new(move || repaint.request_repaint())));
        let open_dirs = self.board.open_workspace_directories();
        let cached_checkouts = if self.checkout_cache.is_stale(CHECKOUT_CACHE_TTL) {
            Vec::new()
        } else {
            self.checkout_cache.checkouts().to_vec()
        };
        let checkout_repaint = ctx.clone();
        let checkout_search =
            horizon_core::dir_search::spawn_checkout_search_notifying(move || checkout_repaint.request_repaint());
        self.dir_picker = Some(DirPicker::new_workspace(
            purpose,
            recents_rx,
            open_dirs,
            cached_checkouts,
            checkout_search,
            self.github_repo_cache.snapshot(),
            Some(ctx.clone()),
        ));
    }

    pub(in crate::app) fn execute_dir_picker_result(
        &mut self,
        ctx: &Context,
        path: Option<&PathBuf>,
        purpose: DirPickerPurpose,
    ) {
        match purpose {
            DirPickerPurpose::HomeWorkspace { node_id } => {
                self.create_workspace_on_home(&node_id, path.map(PathBuf::as_path));
                return;
            }
            DirPickerPurpose::WorkspaceFolder => {
                let name = path.map_or_else(
                    || format!("Workspace {}", self.board.workspaces.len() + 1),
                    |folder| crate::app::session_pickup::folder_name(folder),
                );
                let workspace_id = self.create_workspace_visible(ctx, &name);
                self.board
                    .set_workspace_directory(workspace_id, path.map(PathBuf::as_path));
                let mut options = self
                    .presets
                    .iter()
                    .find(|preset| preset.kind == horizon_core::PanelKind::Shell)
                    .map_or_else(horizon_core::PanelOptions::default, |preset| {
                        preset_panel_options(preset, &self.template_config.browser)
                    });
                options.position = super::add_panel_position(&self.board, workspace_id, None);
                match self.create_panel_with_options(options, workspace_id) {
                    Ok(panel_id) => self.reveal_new_workspace_panel(ctx, workspace_id, panel_id),
                    Err(error) => tracing::error!("failed to create panel: {error}"),
                }
            }
            DirPickerPurpose::NewWorkspace { canvas_pos, preset } => {
                let name = format!("Workspace {}", self.board.workspaces.len() + 1);
                let workspace_id = self.create_workspace_at_visible(ctx, &name, canvas_pos);
                self.board
                    .set_workspace_directory(workspace_id, path.map(PathBuf::as_path));
                let mut options = preset_panel_options(&preset, &self.template_config.browser);
                options.position = Some(canvas_pos);
                match self.create_panel_with_options(options, workspace_id) {
                    Ok(panel_id) => self.reveal_new_workspace_panel(ctx, workspace_id, panel_id),
                    Err(error) => tracing::error!("failed to create panel: {error}"),
                }
            }
            DirPickerPurpose::AddPanel {
                workspace_id,
                preset,
                canvas_pos,
            } => {
                self.board
                    .set_workspace_directory(workspace_id, path.map(PathBuf::as_path));
                let mut options = preset_panel_options(&preset, &self.template_config.browser);
                options.position = super::add_panel_position(&self.board, workspace_id, canvas_pos);
                match self.create_panel_with_options(options, workspace_id) {
                    Ok(panel_id) => self.reveal_new_panel(ctx, workspace_id, panel_id),
                    Err(error) => tracing::error!("failed to create panel: {error}"),
                }
            }
        }
        self.flush_recent_folder_events();
        self.mark_runtime_dirty();
    }

    pub(in crate::app) fn handle_canvas_double_click(&mut self, ctx: &Context) {
        let canvas_rect = self.canvas_rect(ctx);
        let Some(screen_pos) = self.canvas_gesture.take_completed() else {
            return;
        };

        // The minimap and the other fixed overlays float above the canvas and
        // consume their own double-clicks (fit-to-target). Without this the
        // preset picker opens underneath them too — the same reason raw
        // panel-focus handling consults `overlay_exclusion_zones`.
        if !self.canvas_gesture_enabled()
            || !canvas_rect.contains(screen_pos)
            || self.overlay_exclusion_zones(ctx).contains(screen_pos)
        {
            return;
        }

        let canvas_pos = self.screen_to_canvas(canvas_rect, screen_pos);
        let hit_workspace = self
            .workspace_screen_rects
            .iter()
            .find(|(_, rect)| rect.contains(screen_pos))
            .map(|(id, _)| *id);
        if hit_workspace.is_none() && self.try_open_home_workspace_picker(ctx) {
            return;
        }
        self.pending_preset_pick = Some((hit_workspace, [canvas_pos.x, canvas_pos.y], std::time::Instant::now()));
    }

    pub(in crate::app) fn render_preset_picker(&mut self, ctx: &Context) {
        let Some((target_workspace, canvas_pos, opened_at)) = self.pending_preset_pick else {
            return;
        };

        let popup_id = Id::unique("canvas_preset_picker");
        let canvas_rect = self.canvas_rect(ctx);
        let screen_pos = self.canvas_to_screen(canvas_rect, Pos2::new(canvas_pos[0], canvas_pos[1]));
        let (popup_rect, selected_action) = {
            let _timing = crate::desktop_profile::menu("preset_picker");
            self.show_preset_picker_popup(ctx, popup_id, screen_pos, target_workspace, canvas_pos)
        };

        if let Some(action) = selected_action {
            self.pending_preset_pick = None;
            self.apply_preset_picker_action(ctx, action);
        } else if opened_at.elapsed() > std::time::Duration::from_millis(150) {
            let clicked_outside = ctx.input(|input| {
                input.pointer.any_click()
                    && input
                        .pointer
                        .interact_pos()
                        .is_some_and(|pos| !popup_rect.contains(pos))
            });
            if clicked_outside {
                self.pending_preset_pick = None;
            }
        }
    }

    fn show_preset_picker_popup(
        &self,
        ctx: &Context,
        popup_id: Id,
        screen_pos: Pos2,
        target_workspace: Option<WorkspaceId>,
        canvas_pos: [f32; 2],
    ) -> (Rect, Option<PresetPickerAction>) {
        let heading = preset_picker_heading(target_workspace);
        let mut selected_action = None;
        let area_response = egui::Area::new(popup_id)
            .fixed_pos(screen_pos)
            .constrain(true)
            .order(Order::Tooltip)
            .show(ctx, |ui| {
                egui::Frame::default()
                    .fill(theme::PANEL_BG())
                    .stroke(Stroke::new(1.0_f32, theme::BORDER_STRONG()))
                    .corner_radius(8)
                    .inner_margin(Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.set_min_width(160.0);
                        ui.set_max_width(320.0);
                        ui.label(egui::RichText::new(heading).size(11.0).color(theme::FG_DIM()).strong());
                        ui.add_space(4.0);

                        let workspace_placed_on_machine = target_workspace
                            .and_then(|id| self.board.workspace(id))
                            .is_some_and(|workspace| !workspace.place.is_local());
                        let action = egui::ScrollArea::vertical()
                            .max_height((ctx.content_rect().height() - 120.0).max(100.0))
                            .show(ui, |ui| {
                                render_grouped_preset_rows(
                                    ui,
                                    target_workspace,
                                    workspace_placed_on_machine,
                                    canvas_pos,
                                    &self.presets,
                                    |_| None,
                                )
                            })
                            .inner;
                        if let Some(action) = action {
                            selected_action = Some(action);
                        }
                    });
            });

        (area_response.response.rect, selected_action)
    }

    fn apply_preset_picker_action(&mut self, ctx: &Context, action: PresetPickerAction) {
        match action {
            PresetPickerAction::CreatePanel {
                workspace_id,
                preset,
                canvas_pos,
            } => {
                self.add_panel_to_workspace(ctx, workspace_id, preset, canvas_pos);
            }
            PresetPickerAction::ChooseDirectory {
                workspace_id,
                preset,
                canvas_pos,
            } => {
                self.open_panel_dir_picker(workspace_id, preset, canvas_pos);
            }
            PresetPickerAction::CreateWorkspace { canvas_pos, preset } => {
                self.switch_to_local_for_created_workspace(ctx);
                self.open_workspace_dir_picker(ctx, DirPickerPurpose::NewWorkspace { canvas_pos, preset });
            }
            PresetPickerAction::CreateWorkspaceDirect { canvas_pos, preset } => {
                let name = format!("Workspace {}", self.board.workspaces.len() + 1);
                let workspace_id = self.create_workspace_at_visible(ctx, &name, canvas_pos);
                let mut options = preset_panel_options(&preset, &self.template_config.browser);
                options.position = Some(canvas_pos);
                match self.create_panel_with_options(options, workspace_id) {
                    Ok(panel_id) => self.reveal_new_workspace_panel(ctx, workspace_id, panel_id),
                    Err(error) => tracing::error!("failed to create panel: {error}"),
                }
                self.mark_runtime_dirty();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{app::test_support::test_app, test_egui::DiscardTextures};

    #[test]
    fn picker_wheel_stays_available_to_the_menu_without_panning_canvas() {
        let (_temp, mut app) = test_app();
        let workspace = app.board.create_workspace("Fixture");
        app.pending_preset_pick = Some((Some(workspace), [400.0, 200.0], std::time::Instant::now()));
        let ctx = Context::default();
        for _ in 0..2 {
            let _ = ctx
                .run_ui(egui::RawInput::default(), |ui| {
                    app.show_preset_picker_popup(
                        ui.ctx(),
                        Id::unique("canvas_preset_picker"),
                        Pos2::new(400.0, 200.0),
                        Some(workspace),
                        [400.0, 200.0],
                    );
                })
                .discard_textures();
        }
        let position = app.preset_picker_rect(&ctx).unwrap().center();
        assert!(app.overlay_exclusion_zones(&ctx).contains(position));
        let before = app.canvas_view;
        let _ = ctx
            .run_ui(
                egui::RawInput {
                    events: vec![
                        egui::Event::PointerMoved(position),
                        egui::Event::MouseWheel {
                            source: egui::MouseWheelSource::Unknown,
                            unit: egui::MouseWheelUnit::Point,
                            delta: egui::vec2(0.0, -80.0),
                            modifiers: egui::Modifiers::NONE,
                            phase: egui::TouchPhase::Move,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    app.handle_canvas_pan(ui.ctx());
                    assert!(ui.ctx().input(|input| input.smooth_scroll_delta.y < 0.0));
                },
            )
            .discard_textures();
        assert_eq!(app.canvas_view, before);
        app.pending_preset_pick = None;
        assert!(app.preset_picker_rect(&ctx).is_none());
    }
}
