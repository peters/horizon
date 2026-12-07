use egui::{Context, Pos2, Vec2, ViewportId};
use horizon_core::{PanelId, PanelKind, WorkspaceId};

use crate::app::{HorizonApp, RenameEditAction, util::clamp_panel_size};
use crate::terminal_widget::viewport_for_available_space;

use super::{
    PanelCommand, PanelFocusRequest, PanelSnapshot, PanelUiOutcome, open_session_picker, panel_body_size_for_panel_size,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::app) struct ArrangedPanelDrag {
    panel_id: PanelId,
    workspace_id: WorkspaceId,
    viewport_id: ViewportId,
    preview_position: Pos2,
}

impl ArrangedPanelDrag {
    fn new(panel_id: PanelId, workspace_id: WorkspaceId, viewport_id: ViewportId, preview_position: Pos2) -> Self {
        Self {
            panel_id,
            workspace_id,
            viewport_id,
            preview_position,
        }
    }

    fn matches(self, panel_id: PanelId, workspace_id: WorkspaceId, viewport_id: ViewportId) -> bool {
        self.panel_id == panel_id && self.workspace_id == workspace_id && self.viewport_id == viewport_id
    }

    fn preview_for(self, panel_id: PanelId, workspace_id: WorkspaceId) -> Option<Pos2> {
        (self.panel_id == panel_id && self.workspace_id == workspace_id).then_some(self.preview_position)
    }

    fn belongs_to(self, panel_id: PanelId, workspace_id: WorkspaceId) -> bool {
        self.panel_id == panel_id && self.workspace_id == workspace_id
    }

    fn advance(&mut self, delta: Vec2) -> Pos2 {
        self.preview_position += delta;
        self.preview_position
    }
}

impl HorizonApp {
    pub(super) fn clear_inactive_arranged_panel_drag(&mut self, ctx: &Context, panel_id: PanelId) -> Option<Pos2> {
        let drag = self.arranged_panel_drag?;
        if drag.panel_id != panel_id {
            return None;
        }
        let same_viewport = drag.viewport_id == ctx.viewport_id();
        if !same_viewport || !ctx.input(|input| input.pointer.primary_down()) {
            self.arranged_panel_drag = None;
            ctx.request_repaint();
            return same_viewport.then_some(drag.preview_position);
        }
        None
    }

    pub(in crate::app) fn arranged_panel_position(
        &self,
        panel_id: PanelId,
        workspace_id: WorkspaceId,
        fallback: Pos2,
    ) -> Pos2 {
        let Some(preview_position) = self
            .arranged_panel_drag
            .and_then(|drag| drag.preview_for(panel_id, workspace_id))
        else {
            return fallback;
        };

        if self.panel_is_arranged(panel_id, workspace_id) {
            preview_position
        } else {
            fallback
        }
    }

    pub(super) fn panel_is_arranged(&self, panel_id: PanelId, workspace_id: WorkspaceId) -> bool {
        if !self
            .board
            .panel(panel_id)
            .is_some_and(|panel| panel.workspace_id == workspace_id)
        {
            return false;
        }
        self.board
            .workspace(workspace_id)
            .is_some_and(|workspace| workspace.layout.is_some())
    }

    fn reorder_arranged_panel(&mut self, panel_id: PanelId, position: [f32; 2]) -> bool {
        self.board.reorder_arranged_slot(panel_id, position)
    }

    pub(super) fn update_panel_interactions(
        is_renaming: bool,
        drag_response: &egui::Response,
        close_response: &egui::Response,
        resize_response: &egui::Response,
        outcome: &mut PanelUiOutcome,
    ) {
        if resize_response.drag_started() || resize_response.clicked() {
            outcome.request_focus();
        }
        if !is_renaming && drag_response.clicked() {
            outcome.request_focus();
        }
        if !is_renaming && drag_response.drag_started() {
            outcome.request_focus();
            outcome.drag.started = true;
        }
        if !is_renaming && drag_response.dragged() {
            outcome.drag.delta = drag_response.drag_delta();
        }
        if !is_renaming && drag_response.drag_stopped() {
            outcome.drag.stopped = true;
        }
        if resize_response.dragged() {
            outcome.resize_delta = super::resize::drag_delta(resize_response);
        }
        if resize_response.drag_stopped() {
            outcome.commit_terminal_resize = true;
        }
        if close_response.clicked() {
            outcome.command = Some(PanelCommand::Close);
        }
        if !is_renaming && drag_response.double_clicked() {
            outcome.command = Some(PanelCommand::StartRename);
            outcome.request_focus();
        }
    }

    pub(super) fn show_panel_context_menu(
        &mut self,
        drag_response: &egui::Response,
        panel_id: PanelId,
        current_workspace_id: WorkspaceId,
        kind: PanelKind,
        outcome: &mut PanelUiOutcome,
    ) {
        let popup =
            egui::Popup::context_menu(drag_response).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        popup.show(|ui| {
            let _timing = crate::desktop_profile::menu("panel");
            ui.set_min_width(180.0);
            if kind == PanelKind::Browser {
                let supported = self
                    .board
                    .panel(panel_id)
                    .and_then(|panel| panel.browser())
                    .is_some_and(horizon_core::browser::BrowserPanelState::can_duplicate);
                if ui
                    .add_enabled(supported, egui::Button::new("Duplicate panel"))
                    .on_hover_text(
                        "Open the same URL in a new panel, sharing login and website storage. Works on local Chromium and Firefox, and on a page of a browser host, which shares the profile of that host.",
                    )
                    .clicked()
                {
                    outcome.duplicate_browser = true;
                    ui.close();
                }
                if let Some(browser) = self.board.panel_mut(panel_id).and_then(horizon_core::Panel::browser_mut)
                    && crate::browser_widget::route_picker::menu(ui, browser, &self.template_config.browser_routes)
                {
                    ui.close();
                }
                ui.separator();
            }
            if let Some(workspace) = self.show_workspace_destination(ui, drag_response, panel_id, current_workspace_id) {
                outcome.workspace_assignment = Some(workspace);
            }

            ui.separator();
            // Compute rebind options lazily — only when the context menu is
            // actually open instead of every frame for every panel.
            let rebind_options = self.session_rebind_options(panel_id);
            if kind.supports_session_binding() {
                let response = ui.button(format!("Resume a session ({})…", rebind_options.len()));
                if response.clicked() {
                    open_session_picker(&response, panel_id, rebind_options);
                    ui.close();
                }
                ui.separator();
            }
            if !self.sync.is_mirror_panel(panel_id) && ui.button("New Workspace").clicked() {
                outcome.command = Some(PanelCommand::CreateWorkspace);
                ui.close();
            }
            self.render_work_resume_controls(ui, panel_id);
            if kind.is_agent() {
                ui.separator();
                let idle = self
                    .board
                    .panel(panel_id)
                    .is_some_and(|panel| self.panel_attention_of(panel) == horizon_core::Attention::Idle);
                if ui
                    .add_enabled(idle, egui::Button::new("Mark as unread"))
                    .on_disabled_hover_text("This agent works, waits for you or is already unread.")
                    .on_hover_text("Shows this panel as done in the sidebar until you look at it again.")
                    .clicked()
                {
                    self.mark_panel_unread(panel_id);
                    ui.close();
                }
            }
            if kind.is_agent() || kind == PanelKind::Ssh {
                ui.separator();
                let restart_label = if kind == PanelKind::Ssh { "Reconnect" } else { "Restart" };
                if ui.button(restart_label).clicked() {
                    self.queue_panel_restart(panel_id);
                    ui.close();
                }
            }
            if kind == PanelKind::Browser {
                ui.separator();
                let safari = self
                    .board
                    .panel(panel_id)
                    .and_then(horizon_core::Panel::browser)
                    .is_some_and(|browser| browser.backend() == horizon_core::browser::BackendKind::SafariWebDriver);
                if safari {
                    ui.add_enabled(false, egui::Button::new("Teach routine"))
                        .on_hover_text("Safari cannot record Teach routines");
                } else if ui.button("Teach routine").clicked() {
                    if let Some(panel) = self.board.panel_mut(panel_id)
                        && let Some(browser) = panel.browser_mut()
                        && let Err(error) = browser.start_teach("untitled")
                    {
                        tracing::warn!(target: "browser", "teach start failed: {error}");
                    }
                    ui.close();
                }
            }
            self.show_sync_mirror_panel_menu_items(ui, panel_id, outcome);
        });
    }

    fn show_sync_mirror_panel_menu_items(&self, ui: &mut egui::Ui, panel_id: PanelId, outcome: &mut PanelUiOutcome) {
        if !self.sync.is_mirror_panel(panel_id) {
            return;
        }
        ui.separator();
        if self.board.panel(panel_id).is_some_and(|p| p.terminal().is_some()) {
            let fit_label = if self.sync.is_away_panel_fitted(panel_id) {
                "Release fit"
            } else {
                "Fit to this device"
            };
            if ui.button(fit_label).clicked() {
                outcome.command = Some(PanelCommand::ToggleSyncFit);
                ui.close();
            }
        }
        if self.template_config.sync.device_role() == horizon_core::sync::SyncDeviceRole::Full {
            let close_home = egui::RichText::new("Close on home").color(crate::theme::PALETTE_RED());
            if ui.button(close_home).clicked() {
                outcome.command = Some(PanelCommand::CloseOnHome);
                ui.close();
            }
        }
    }

    fn resize_panel_in_environment(
        &mut self,
        panel_id: PanelId,
        size: [f32; 2],
        workspace_collision_ids: &[WorkspaceId],
    ) {
        let _ = self
            .board
            .resize_panel_with_workspace_scope(panel_id, size, workspace_collision_ids);
    }

    fn commit_panel_terminal_resize(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        snapshot: &PanelSnapshot,
        outcome: &PanelUiOutcome,
    ) {
        let resized_panel_size = if outcome.resize_delta == Vec2::ZERO {
            snapshot.canvas_size
        } else {
            clamp_panel_size(snapshot.canvas_size + outcome.resize_delta)
        };
        let body_size = panel_body_size_for_panel_size(resized_panel_size, snapshot.insets);
        let viewport = viewport_for_available_space(ctx, body_size);
        let is_mirror = self
            .board
            .panel(panel_id)
            .and_then(horizon_core::Panel::terminal)
            .is_some_and(horizon_core::Terminal::is_synced_mirror);
        if is_mirror {
            self.update_sync_panel_fit_if_active(panel_id, viewport.rows, viewport.cols);
        } else {
            let _ = self.commit_local_terminal_resize(
                panel_id,
                viewport.rows,
                viewport.cols,
                viewport.cell_width,
                viewport.cell_height,
            );
        }
        ctx.request_repaint();
    }

    pub(in crate::app) fn commit_local_terminal_resize(
        &mut self,
        panel_id: PanelId,
        rows: u16,
        cols: u16,
        cell_width: u16,
        cell_height: u16,
    ) -> bool {
        if self.sync.has_active_home_fit_lease(panel_id) {
            return false;
        }
        let Some(panel) = self.board.panel_mut(panel_id) else {
            return false;
        };
        panel.resize_immediately(rows, cols, cell_width, cell_height);
        true
    }

    pub(super) fn apply_panel_outcome(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        snapshot: &PanelSnapshot,
        outcome: &PanelUiOutcome,
        workspace_collision_ids: &[WorkspaceId],
        released_arranged_preview: Option<Pos2>,
    ) -> bool {
        self.panel_screen_rects.insert(panel_id, snapshot.screen_rect);
        if let Some(body_rect) = snapshot.terminal_body_screen_rect {
            self.terminal_body_screen_rects.insert(panel_id, body_rect);
        }
        self.panel_screen_order.push(panel_id);

        if matches!(outcome.command, Some(PanelCommand::StartRename)) {
            self.clear_workspace_rename();
            self.renaming_panel = Some(panel_id);
            if let Some(panel) = self.board.panel(panel_id) {
                self.panel_rename_buffer.clone_from(&panel.title);
            }
        }

        match outcome.rename_action {
            RenameEditAction::Commit => {
                if self.renaming_panel == Some(panel_id) {
                    let name = self.panel_rename_buffer.trim().to_string();
                    if !name.is_empty()
                        && !self.try_remote_rename_panel(panel_id, &name)
                        && self.board.rename_panel(panel_id, &name)
                    {
                        self.mark_runtime_dirty();
                    }
                    self.clear_panel_rename();
                }
            }
            RenameEditAction::Cancel => {
                if self.renaming_panel == Some(panel_id) {
                    self.clear_panel_rename();
                }
            }
            RenameEditAction::None => {}
        }

        let arranged_drop_position = self.apply_panel_drag(
            ctx,
            panel_id,
            snapshot.current_workspace_id,
            snapshot.canvas_position,
            outcome,
        );
        if !self.canvas_pan_input_claimed && outcome.resize_delta != Vec2::ZERO {
            let new_size = clamp_panel_size(snapshot.canvas_size + outcome.resize_delta);
            self.resize_panel_in_environment(panel_id, [new_size.x, new_size.y], workspace_collision_ids);
            self.mark_runtime_dirty();
        }
        if outcome.commit_terminal_resize {
            self.commit_panel_terminal_resize(ctx, panel_id, snapshot, outcome);
        } else if outcome.resize_delta == Vec2::ZERO && self.sync.is_away_panel_fitted(panel_id) {
            self.sync_away_fit_lease_for_insets(ctx, panel_id, snapshot.canvas_size, snapshot.insets);
        }
        let drop_position = arranged_drop_position
            .or_else(|| released_arranged_preview.map(|p| [p.x, p.y]))
            .or_else(|| self.board.panel(panel_id).map(|p| p.layout.position));
        self.sync_mirror_panel_geometry(panel_id, snapshot.current_workspace_id, outcome, drop_position);
        match outcome.focus {
            PanelFocusRequest::Focus => {
                self.board.focus(panel_id);
            }
            PanelFocusRequest::None => {}
        }
        match outcome.command {
            Some(PanelCommand::CreateWorkspace) => self.workspace_creates.push(panel_id),
            Some(PanelCommand::ToggleSyncFit) => {
                let _ = self.toggle_sync_panel_fit(ctx, panel_id);
                ctx.request_repaint();
            }
            Some(PanelCommand::CloseOnHome) => {
                let _ = self.try_remote_close_panel_on_home(panel_id);
                ctx.request_repaint();
            }
            Some(PanelCommand::Close | PanelCommand::StartRename) | None => {}
        }
        if outcome.duplicate_browser {
            match self.board.duplicate_browser_panel(panel_id) {
                Ok(duplicate) => {
                    self.reveal_selected_panel(ctx, duplicate);
                    self.mark_runtime_dirty();
                    ctx.request_repaint();
                }
                Err(error) => tracing::warn!(%error, "could not duplicate browser panel"),
            }
        }
        if let Some(workspace_id) = outcome.workspace_assignment {
            self.workspace_assignments.push((panel_id, workspace_id));
        }
        if let Some(binding) = outcome.session_rebind_and_restart.clone()
            && self.rebind_and_restart_panel_session(panel_id, binding)
        {
            self.mark_runtime_dirty();
            ctx.request_repaint();
        }

        matches!(outcome.command, Some(PanelCommand::Close))
    }

    fn apply_panel_drag(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        workspace_id: WorkspaceId,
        canvas_position: Pos2,
        outcome: &PanelUiOutcome,
    ) -> Option<[f32; 2]> {
        let viewport_id = ctx.viewport_id();
        let arranged = self.panel_is_arranged(panel_id, workspace_id);
        let active_drag_matches = self
            .arranged_panel_drag
            .is_some_and(|drag| drag.matches(panel_id, workspace_id, viewport_id));
        let drag_belongs_to_panel = self
            .arranged_panel_drag
            .is_some_and(|drag| drag.belongs_to(panel_id, workspace_id));

        if drag_belongs_to_panel && !active_drag_matches {
            self.arranged_panel_drag = None;
            ctx.request_repaint();
        }

        if self.canvas_pan_input_claimed {
            if drag_belongs_to_panel {
                self.arranged_panel_drag = None;
                ctx.request_repaint();
            }
            return None;
        }

        if !arranged {
            if drag_belongs_to_panel {
                self.arranged_panel_drag = None;
                ctx.request_repaint();
            }
            if outcome.drag.delta != Vec2::ZERO {
                let new_position = canvas_position + outcome.drag.delta;
                let _ = self.board.move_panel(panel_id, [new_position.x, new_position.y]);
                self.mark_runtime_dirty();
            }
            return None;
        }

        if outcome.drag.started || (outcome.drag.delta != Vec2::ZERO && !active_drag_matches) {
            let canonical_position = self.board.panel(panel_id).map_or(canvas_position, |panel| {
                Pos2::new(panel.layout.position[0], panel.layout.position[1])
            });
            self.arranged_panel_drag = Some(ArrangedPanelDrag::new(
                panel_id,
                workspace_id,
                viewport_id,
                canonical_position,
            ));
        }

        let is_mirror = self.sync.is_mirror_panel(panel_id);
        if outcome.drag.delta != Vec2::ZERO {
            // Egui reports the transformed Area's drag delta in canvas space,
            // so applying it directly stays correct at every zoom level.
            let preview_position = self
                .arranged_panel_drag
                .as_mut()
                .filter(|drag| drag.matches(panel_id, workspace_id, viewport_id))
                .map(|drag| drag.advance(outcome.drag.delta));
            if let Some(preview_position) = preview_position {
                if !is_mirror {
                    let position = [preview_position.x, preview_position.y];
                    if self.reorder_arranged_panel(panel_id, position) {
                        self.mark_runtime_dirty();
                    }
                }
                ctx.request_repaint();
            }
        }

        if outcome.drag.stopped
            && let Some(drag) = self
                .arranged_panel_drag
                .filter(|drag| drag.matches(panel_id, workspace_id, viewport_id))
        {
            self.arranged_panel_drag = None;
            ctx.request_repaint();
            return Some([drag.preview_position.x, drag.preview_position.y]);
        }

        None
    }
}

#[cfg(test)]
mod tests {
    use horizon_core::{Board, PanelKind, PanelOptions, WorkspaceLayout};

    use super::super::PanelDragOutcome;
    use crate::app::test_support::test_app;

    use super::*;

    fn editor_panel_options() -> PanelOptions {
        PanelOptions {
            kind: PanelKind::Device,
            command: Some("127.0.0.1:5900".to_string()),
            ..PanelOptions::default()
        }
    }

    #[test]
    fn arranged_drag_tracks_only_its_panel_workspace_and_viewport() {
        let panel_id = PanelId(7);
        let workspace_id = WorkspaceId(11);
        let mut drag = ArrangedPanelDrag::new(panel_id, workspace_id, ViewportId::ROOT, Pos2::new(120.0, 80.0));

        assert_eq!(drag.preview_for(panel_id, workspace_id), Some(Pos2::new(120.0, 80.0)));
        assert_eq!(drag.preview_for(PanelId(8), workspace_id), None);
        assert_eq!(drag.preview_for(panel_id, WorkspaceId(12)), None);
        assert!(drag.matches(panel_id, workspace_id, ViewportId::ROOT));
        assert!(!drag.matches(panel_id, workspace_id, ViewportId::from_hash_of("detached")));

        assert_eq!(drag.advance(Vec2::new(24.0, -16.0)), Pos2::new(144.0, 64.0));
    }

    #[test]
    fn stale_viewport_or_pointer_release_clears_only_the_source_panel_drag() {
        let (_temp, mut app) = test_app();
        let panel_id = PanelId(7);
        let workspace_id = WorkspaceId(11);
        let root_ctx = Context::default();
        app.arranged_panel_drag = Some(ArrangedPanelDrag::new(
            panel_id,
            workspace_id,
            ViewportId::from_hash_of("detached"),
            Pos2::ZERO,
        ));

        app.clear_inactive_arranged_panel_drag(&root_ctx, panel_id);
        assert!(app.arranged_panel_drag.is_none());

        app.arranged_panel_drag = Some(ArrangedPanelDrag::new(
            panel_id,
            workspace_id,
            ViewportId::ROOT,
            Pos2::ZERO,
        ));
        app.clear_inactive_arranged_panel_drag(&root_ctx, PanelId(8));
        assert!(app.arranged_panel_drag.is_some());

        app.clear_inactive_arranged_panel_drag(&root_ctx, panel_id);
        assert!(app.arranged_panel_drag.is_none());
    }

    #[test]
    fn arranged_drag_swaps_slots_without_clearing_the_layout() {
        let (_temp, mut app) = test_app();
        app.board = Board::new();
        let workspace_id = app.board.create_workspace("grid");
        let source = app
            .board
            .create_panel(editor_panel_options(), workspace_id)
            .expect("source panel should spawn");
        let target = app
            .board
            .create_panel(editor_panel_options(), workspace_id)
            .expect("target panel should spawn");
        app.board.arrange_workspace(workspace_id, WorkspaceLayout::Grid);
        let source_position = app.board.panel(source).expect("source panel").layout.position;
        let target_position = app.board.panel(target).expect("target panel").layout.position;
        let outcome = PanelUiOutcome {
            drag: PanelDragOutcome {
                started: true,
                delta: Vec2::new(
                    target_position[0] - source_position[0],
                    target_position[1] - source_position[1],
                ),
                ..PanelDragOutcome::default()
            },
            ..PanelUiOutcome::default()
        };

        app.apply_panel_drag(
            &Context::default(),
            source,
            workspace_id,
            Pos2::new(source_position[0], source_position[1]),
            &outcome,
        );

        let workspace = app.board.workspace(workspace_id).expect("workspace");
        assert_eq!(workspace.layout, Some(WorkspaceLayout::Grid));
        assert_eq!(workspace.panels, [target, source]);
        assert!(app.arranged_panel_drag.is_some());

        app.apply_panel_drag(
            &Context::default(),
            source,
            workspace_id,
            Pos2::new(target_position[0], target_position[1]),
            &PanelUiOutcome {
                drag: PanelDragOutcome {
                    stopped: true,
                    ..PanelDragOutcome::default()
                },
                ..PanelUiOutcome::default()
            },
        );
        assert!(app.arranged_panel_drag.is_none());
    }

    #[test]
    fn default_layout_drag_keeps_freeform_movement() {
        let (_temp, mut app) = test_app();
        app.board = Board::new();
        let workspace_id = app.board.create_workspace("freeform");
        let panel_id = app
            .board
            .create_panel(editor_panel_options(), workspace_id)
            .expect("panel should spawn");
        assert!(app.board.clear_workspace_layout(workspace_id));
        let original = app.board.panel(panel_id).expect("panel").layout.position;

        app.apply_panel_drag(
            &Context::default(),
            panel_id,
            workspace_id,
            Pos2::new(original[0], original[1]),
            &PanelUiOutcome {
                drag: PanelDragOutcome {
                    started: true,
                    delta: Vec2::new(30.0, 20.0),
                    ..PanelDragOutcome::default()
                },
                ..PanelUiOutcome::default()
            },
        );

        assert_eq!(app.board.workspace(workspace_id).expect("workspace").layout, None);
        let moved = app.board.panel(panel_id).expect("panel").layout.position;
        assert!(
            (moved[0] - original[0] - 30.0).abs() <= f32::EPSILON
                && (moved[1] - original[1] - 20.0).abs() <= f32::EPSILON,
            "expected the panel to move by [30, 20], got {moved:?} from {original:?}"
        );
        assert!(app.arranged_panel_drag.is_none());
    }

    struct HomeAwayRowsFixture {
        _home_tmp: tempfile::TempDir,
        home_app: HorizonApp,
        home_ws: WorkspaceId,
        home_panels: Vec<PanelId>,
        _away_tmp: tempfile::TempDir,
        away_app: HorizonApp,
        mirror_ws: WorkspaceId,
    }

    fn setup_home_and_away_rows_mirror() -> HomeAwayRowsFixture {
        use std::sync::Arc;

        use horizon_core::sync::{
            SyncBoardSummary, SyncDeviceRole, SyncNodeSummary, SyncPanelKind, SyncPanelSummary, SyncSubscriber,
            SyncSubscriberAuth, SyncSubscriberConfig, SyncWorkspaceLayoutPreset, SyncWorkspaceSummary,
        };

        let (home_tmp, mut home_app) = test_app();
        home_app.board = Board::new();
        let home_ws = home_app.board.create_workspace("Work");
        let home_ws_local = home_app.board.workspace(home_ws).expect("ws").local_id.clone();
        let home_panels: Vec<PanelId> = (0..3)
            .map(|_| {
                home_app
                    .board
                    .create_panel(editor_panel_options(), home_ws)
                    .expect("home panel")
            })
            .collect();
        home_app.board.arrange_workspace(home_ws, WorkspaceLayout::Rows);

        let panel_summaries: Vec<SyncPanelSummary> = home_panels
            .iter()
            .enumerate()
            .map(|(i, pid)| {
                let p = home_app.board.panel(*pid).expect("home panel");
                SyncPanelSummary {
                    node_id: "home-node".into(),
                    panel_id: p.local_id.clone(),
                    workspace_id: home_ws_local.clone(),
                    name: format!("P{i}"),
                    kind: SyncPanelKind::Shell as i32,
                    rows: 24,
                    cols: 80,
                    position_x: p.layout.position[0],
                    position_y: p.layout.position[1],
                    width: p.layout.size[0],
                    height: p.layout.size[1],
                    ..Default::default()
                }
            })
            .collect();
        let summary = SyncBoardSummary {
            store_id: "store-1".into(),
            board_rev: 1,
            nodes: vec![SyncNodeSummary {
                node_id: "home-node".into(),
                display_name: "Home".into(),
                online: true,
                ..Default::default()
            }],
            workspaces: vec![SyncWorkspaceSummary {
                node_id: "home-node".into(),
                workspace_id: home_ws_local,
                name: "Work".into(),
                layout: SyncWorkspaceLayoutPreset::Rows as i32,
                ..Default::default()
            }],
            panels: panel_summaries,
            ..Default::default()
        };

        let (away_tmp, mut away_app) = test_app();
        let sub_cfg = SyncSubscriberConfig::new(
            "ws://127.0.0.1:9/sync",
            SyncSubscriberAuth::bearer("tok_0123456789abcdef0123456789abcdef"),
            away_tmp.path().join("away-multi-slot.db"),
            "away-1",
            "Away",
            SyncDeviceRole::Full,
        );
        away_app
            .sync
            .set_test_subscriber(SyncSubscriber::start(sub_cfg).expect("sub"));
        let wake: horizon_core::OutputWake = Arc::new(|_| {});
        assert!(
            away_app
                .sync
                .reconcile(&away_app.template_config, &summary, &mut away_app.board, &wake)
        );
        let mirror_ws = away_app
            .board
            .workspaces
            .iter()
            .find(|ws| ws.name == "Work")
            .expect("mirror ws")
            .id;

        HomeAwayRowsFixture {
            _home_tmp: home_tmp,
            home_app,
            home_ws,
            home_panels,
            _away_tmp: away_tmp,
            away_app,
            mirror_ws,
        }
    }

    fn local_two_slot_rows_drag_order() -> Vec<usize> {
        let mut board = Board::new();
        let ws = board.create_workspace("Local");
        let panels: Vec<PanelId> = (0..3)
            .map(|_| board.create_panel(editor_panel_options(), ws).expect("local panel"))
            .collect();
        board.arrange_workspace(ws, WorkspaceLayout::Rows);
        let middle_pos = board.panel(panels[1]).expect("B").layout.position;
        let last_pos = board.panel(panels[2]).expect("C").layout.position;
        assert!(board.reorder_arranged_slot(panels[0], middle_pos));
        assert!(board.reorder_arranged_slot(panels[0], last_pos));
        board
            .workspace(ws)
            .expect("local ws")
            .panels
            .iter()
            .map(|id| panels.iter().position(|orig| orig == id).expect("index"))
            .collect()
    }

    #[test]
    fn away_arranged_multi_slot_drag_is_preview_only_and_matches_local_drag_on_home() {
        use horizon_core::sync::{SyncBoardAction, SyncBoardActionKind, SyncInputOutcome, SyncMovePanelAction};

        let ctx = Context::default();
        let mut fixture = setup_home_and_away_rows_mirror();
        let expected_indices = local_two_slot_rows_drag_order();
        assert_eq!(expected_indices, vec![1, 2, 0]);

        let mirror_panels = fixture
            .away_app
            .board
            .workspace(fixture.mirror_ws)
            .expect("ws")
            .panels
            .clone();
        assert_eq!(mirror_panels.len(), 3);
        let mirror_pos = |title: &str| {
            let id = mirror_panels
                .iter()
                .copied()
                .find(|pid| fixture.away_app.board.panel(*pid).is_some_and(|p| p.title == title))
                .expect("mirror panel by title");
            (id, fixture.away_app.board.panel(id).expect("panel").layout.position)
        };
        let (mirror_a, pos_a) = mirror_pos("P0");
        let (_, pos_b) = mirror_pos("P1");
        let (_, pos_c) = mirror_pos("P2");
        let origin_a = Pos2::new(pos_a[0], pos_a[1]);

        // Frame 1 & 2: drag A over B then onto C — mirror order must NOT mutate locally.
        for (started, delta) in [
            (true, Vec2::new(pos_b[0] - pos_a[0], pos_b[1] - pos_a[1])),
            (false, Vec2::new(pos_c[0] - pos_b[0], pos_c[1] - pos_b[1])),
        ] {
            let outcome = PanelUiOutcome {
                drag: PanelDragOutcome {
                    started,
                    delta,
                    ..PanelDragOutcome::default()
                },
                ..PanelUiOutcome::default()
            };
            assert!(
                fixture
                    .away_app
                    .apply_panel_drag(&ctx, mirror_a, fixture.mirror_ws, origin_a, &outcome)
                    .is_none()
            );
            assert_eq!(
                fixture.away_app.board.workspace(fixture.mirror_ws).expect("ws").panels,
                mirror_panels
            );
        }

        // Frame 3: pointer release clears arranged_panel_drag before apply_panel_outcome,
        // returning the final preview drop position over C.
        let released = fixture
            .away_app
            .clear_inactive_arranged_panel_drag(&ctx, mirror_a)
            .expect("release frame must preserve arranged mirror preview position");
        let stop = PanelUiOutcome {
            drag: PanelDragOutcome {
                stopped: true,
                ..PanelDragOutcome::default()
            },
            ..PanelUiOutcome::default()
        };
        let drop_pos = fixture
            .away_app
            .apply_panel_drag(&ctx, mirror_a, fixture.mirror_ws, origin_a, &stop)
            .unwrap_or([released.x, released.y]);
        assert!(fixture.away_app.arranged_panel_drag.is_none());
        assert!((drop_pos[0] - pos_c[0]).abs() <= 0.01 && (drop_pos[1] - pos_c[1]).abs() <= 0.01);

        // Home executes MovePanel with that drop position and matches the local drag order.
        let home_a_local = fixture
            .home_app
            .board
            .panel(fixture.home_panels[0])
            .expect("home A")
            .local_id
            .clone();
        let action = SyncBoardAction {
            action: Some(SyncBoardActionKind::MovePanel(SyncMovePanelAction {
                panel_id: home_a_local,
                target_workspace_id: String::new(),
                position_x: drop_pos[0],
                position_y: drop_pos[1],
                width: 0.0,
                height: 0.0,
            })),
        };
        let (outcome, _) = fixture.home_app.execute_inbound_board_action(&ctx, "away-1", action);
        assert_eq!(outcome, SyncInputOutcome::Delivered);
        assert_eq!(
            fixture.home_app.board.workspace_layout_value(fixture.home_ws),
            Some(WorkspaceLayout::Rows)
        );
        let home_indices: Vec<usize> = fixture
            .home_app
            .board
            .workspace(fixture.home_ws)
            .expect("home ws")
            .panels
            .iter()
            .map(|id| fixture.home_panels.iter().position(|orig| orig == id).expect("index"))
            .collect();
        assert_eq!(home_indices, expected_indices);
    }

    fn assert_drag_resize_matches_settled_grid(
        ctx: &Context,
        app: &mut HorizonApp,
        ws: WorkspaceId,
        panel_id: PanelId,
        canvas_rect: egui::Rect,
        target_size: Vec2,
    ) -> (u16, u16) {
        use crate::test_egui::DiscardTextures;

        let snapshot = app.panel_snapshot(panel_id, canvas_rect).expect("panel snapshot");
        let outcome = PanelUiOutcome {
            resize_delta: target_size - snapshot.canvas_size,
            commit_terminal_resize: true,
            ..PanelUiOutcome::default()
        };
        let _ = app.apply_panel_outcome(ctx, panel_id, &snapshot, &outcome, &[ws], None);
        let committed = app
            .board
            .panel(panel_id)
            .and_then(horizon_core::Panel::terminal)
            .map(|t| (t.rows(), t.cols()))
            .expect("terminal");

        let _ = ctx
            .run_ui(
                egui::RawInput {
                    screen_rect: Some(canvas_rect),
                    ..egui::RawInput::default()
                },
                |ui| app.render_panels(ui.ctx()),
            )
            .discard_textures();
        let settled = app
            .board
            .panel(panel_id)
            .and_then(horizon_core::Panel::terminal)
            .map(|t| (t.rows(), t.cols()))
            .expect("terminal");
        assert_eq!(committed, settled, "committed drag-resize grid must match widget grid");
        committed
    }

    #[test]
    fn drag_resize_commit_matches_widget_settled_rows_with_goal_and_waiting_prompt_bar() {
        use crate::app::panels::PanelBodyInsets;
        use crate::test_egui::DiscardTextures;
        use horizon_core::agent_work::{AgentBrief, HookEvent, TurnLedger};

        let ctx = Context::default();
        let canvas_rect = egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));
        let _ = ctx
            .run_ui(
                egui::RawInput {
                    screen_rect: Some(canvas_rect),
                    ..egui::RawInput::default()
                },
                |_ui| {},
            )
            .discard_textures();

        let (_tmp, mut app) = test_app();
        app.canvas_view = horizon_core::CanvasViewState::default();
        let ws = app.board.create_workspace("Brief");
        let panel_id = app
            .board
            .create_panel(
                PanelOptions {
                    kind: PanelKind::Claude,
                    command: Some("/bin/sh".into()),
                    args: vec!["-c".into(), "exec sleep 60".into()],
                    position: Some([40.0, 40.0]),
                    size: Some([560.0, 360.0]),
                    ..PanelOptions::default()
                },
                ws,
            )
            .expect("local agent panel");
        let local_id = app.board.panel(panel_id).expect("panel").local_id.clone();

        // 1. Panel with a Goal line only.
        app.attention.set_brief_for_test(
            &local_id,
            AgentBrief {
                goal: "Keep drag-resize rows aligned with the inset terminal body".into(),
                now: String::new(),
                result: String::new(),
            },
        );
        let goal_size = Vec2::new(640.0, 440.0);
        let committed_goal =
            assert_drag_resize_matches_settled_grid(&ctx, &mut app, ws, panel_id, canvas_rect, goal_size);
        let full_height =
            viewport_for_available_space(&ctx, panel_body_size_for_panel_size(goal_size, PanelBodyInsets::ZERO));
        assert!(committed_goal.0 < full_height.rows);

        // 2. Same panel now waiting on a permission prompt (Goal + prompt bar).
        let mut ledger = TurnLedger::default();
        ledger.apply(
            &HookEvent {
                session_id: "sess-resize-1".into(),
                prompt_id: Some("pr-1".into()),
                hook_event_name: "UserPromptSubmit".into(),
                ..HookEvent::default()
            },
            1_000,
        );
        ledger.apply(
            &HookEvent {
                session_id: "sess-resize-1".into(),
                prompt_id: Some("pr-1".into()),
                hook_event_name: "PermissionRequest".into(),
                tool_name: Some("Bash".into()),
                tool_use_id: Some("tu-1".into()),
                ..HookEvent::default()
            },
            1_200,
        );
        let _ = app
            .attention
            .board_mut_for_test()
            .observe_ledger(&local_id, &ledger, 1_200);

        let waiting_size = Vec2::new(640.0, 460.0);
        let insets = app.panel_body_insets_for_id(panel_id);
        assert!(insets.goal_height > 0.0 && insets.prompt_bar_height > 0.0);
        let committed_waiting =
            assert_drag_resize_matches_settled_grid(&ctx, &mut app, ws, panel_id, canvas_rect, waiting_size);
        let goal_only = viewport_for_available_space(
            &ctx,
            panel_body_size_for_panel_size(waiting_size, PanelBodyInsets::new(insets.goal_height, 0.0)),
        );
        assert!(committed_waiting.0 < goal_only.rows);

        app.board.shutdown_terminal_panels();
    }
}
