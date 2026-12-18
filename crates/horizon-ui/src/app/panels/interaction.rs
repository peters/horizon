use egui::{Context, Pos2, Vec2};
use horizon_core::{PanelId, TerminalGridSize, WorkspaceId};

use crate::app::{HorizonApp, RenameEditAction, util::clamp_panel_size};
use crate::terminal_widget::{
    PanelPtyResizeOrigin, apply_panel_pty_resize, resolve_panel_pty_grid, viewport_for_available_space_with_zoom,
};

use super::{PanelCommand, PanelFocusRequest, PanelSnapshot, PanelUiOutcome, panel_body_size_for_panel_size};

mod context_menu;
mod drag;

pub(in crate::app) use drag::ArrangedPanelDrag;

impl HorizonApp {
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
        let is_mirror = self
            .board
            .panel(panel_id)
            .and_then(horizon_core::Panel::terminal)
            .is_some_and(horizon_core::Terminal::is_synced_mirror);
        let has_remote_fit_lease = self.sync.has_active_home_fit_lease(panel_id);
        let in_conversation_view = snapshot
            .view_toggle
            .is_some_and(|(view, fallback)| view == horizon_core::PanelView::Conversation && fallback.is_none());
        let chrome_boost = if is_mirror || has_remote_fit_lease || in_conversation_view {
            1.0
        } else {
            self.panel_chrome_boost()
        };
        let body_size = panel_body_size_for_panel_size(
            resized_panel_size,
            snapshot.view_toggle.is_some(),
            snapshot.insets,
            chrome_boost,
        );
        let zoom = (!is_mirror
            && !has_remote_fit_lease
            && !in_conversation_view
            && self.template_config.features.zoom_text_boost)
            .then_some(self.canvas_view.zoom);
        let viewport = viewport_for_available_space_with_zoom(ctx, body_size, zoom);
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
        let resize_locked = self.sync.has_active_home_fit_lease(panel_id);
        let pty_policy = self.conversation_pty_policy();
        let Some(panel) = self.board.panel_mut(panel_id) else {
            return false;
        };
        let action = resolve_panel_pty_grid(panel, TerminalGridSize::new(rows, cols), pty_policy, resize_locked);
        apply_panel_pty_resize(
            panel,
            action,
            cell_width,
            cell_height,
            true,
            PanelPtyResizeOrigin::DragCommit,
        )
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
        #[cfg(target_os = "linux")]
        if let Some(slot) = outcome.cast_slot {
            self.panel_cast_slots.insert(panel_id, slot);
        }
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
        if matches!(outcome.focus, PanelFocusRequest::Focus) {
            self.focus_panel_and_sync_composer(panel_id);
        }
        if let Some(view) = outcome.set_view {
            self.set_panel_conversation_view(ctx, panel_id, view);
        }
        if let Some(text_size) = outcome.set_text_size {
            self.set_panel_conversation_text_size(ctx, panel_id, text_size);
        }
        self.apply_details_drawer_outcome(ctx, panel_id, &outcome.details);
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
        self.apply_browser_panel_outcome(ctx, panel_id, snapshot.current_workspace_id, outcome);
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

    fn apply_browser_panel_outcome(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        workspace_id: WorkspaceId,
        outcome: &PanelUiOutcome,
    ) {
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
        if outcome.new_isolated_browser {
            let _ = self.open_isolated_browser_in_workspace(ctx, workspace_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use horizon_core::{PanelKind, PanelOptions};

    use crate::app::test_support::test_app;
    use crate::terminal_widget::viewport_for_available_space;

    use super::*;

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
        app.template_config.features.conversation_pty_width = horizon_core::ConversationPtyWidthMode::FollowPanel;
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
        let has_row2 = app.board.panel(panel_id).is_some_and(|panel| app.panel_has_row2(panel));
        let full_height = viewport_for_available_space(
            &ctx,
            panel_body_size_for_panel_size(goal_size, has_row2, PanelBodyInsets::ZERO, 1.0),
        );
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
            panel_body_size_for_panel_size(
                waiting_size,
                has_row2,
                PanelBodyInsets::new(insets.goal_height, 0.0),
                1.0,
            ),
        );
        assert!(committed_waiting.0 < goal_only.rows);

        app.board.shutdown_terminal_panels();
    }

    #[test]
    fn context_menu_and_command_palette_open_isolated_browser_with_per_panel_profile() {
        let ctx = Context::default();
        let canvas_rect = egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));
        let (tmp, mut app) = test_app();
        app.template_config.browser.command = Some(tmp.path().join("missing-chrome").to_string_lossy().into_owned());
        app.template_config.browser.profile_root = Some(tmp.path().join("profiles"));
        app.template_config.browser.backend = horizon_core::browser::BackendKind::ChromiumCdp;

        let ws = app.board.create_workspace("web");
        app.board.active_workspace = Some(ws);
        let default_panel_id = app
            .board
            .create_panel(
                PanelOptions {
                    kind: PanelKind::Browser,
                    browser_config: Some(app.template_config.browser.clone()),
                    ..PanelOptions::default()
                },
                ws,
            )
            .expect("default browser panel");
        assert_eq!(
            app.board
                .panel(default_panel_id)
                .and_then(horizon_core::Panel::browser)
                .and_then(horizon_core::browser::BrowserPanelState::shared_profile_id),
            Some(horizon_core::browser::DEFAULT_BROWSER_PROFILE_ID)
        );

        let snapshot = app
            .panel_snapshot(default_panel_id, canvas_rect)
            .expect("browser snapshot");
        let outcome = PanelUiOutcome {
            new_isolated_browser: true,
            ..PanelUiOutcome::default()
        };
        let _ = app.apply_panel_outcome(&ctx, default_panel_id, &snapshot, &outcome, &[ws], None);

        let menu_isolated_id = app
            .board
            .panels
            .iter()
            .find(|panel| panel.kind == PanelKind::Browser && panel.id != default_panel_id)
            .map(|panel| panel.id)
            .expect("context menu opened isolated browser");
        let menu_isolated = app.board.panel(menu_isolated_id).expect("menu isolated panel");
        assert_eq!(menu_isolated.workspace_id, ws);
        let menu_profile = menu_isolated
            .browser()
            .and_then(horizon_core::browser::BrowserPanelState::shared_profile_id)
            .expect("menu isolated profile")
            .to_string();
        assert_eq!(menu_profile, menu_isolated.local_id);
        assert!(!horizon_core::browser::is_persistent_profile(&menu_profile));

        app.execute_command(&ctx, &crate::command_registry::CommandId::NewIsolatedBrowser);
        let palette_isolated_id = app
            .board
            .panels
            .iter()
            .find(|panel| {
                panel.kind == PanelKind::Browser && panel.id != default_panel_id && panel.id != menu_isolated_id
            })
            .map(|panel| panel.id)
            .expect("command palette opened isolated browser");
        let palette_isolated = app.board.panel(palette_isolated_id).expect("palette isolated panel");
        assert_eq!(palette_isolated.workspace_id, ws);
        let palette_profile = palette_isolated
            .browser()
            .and_then(horizon_core::browser::BrowserPanelState::shared_profile_id)
            .expect("palette isolated profile")
            .to_string();
        assert_eq!(palette_profile, palette_isolated.local_id);
        assert!(!horizon_core::browser::is_persistent_profile(&palette_profile));
        assert_ne!(palette_profile, menu_profile);

        app.close_panel(palette_isolated_id);
        app.close_panel(menu_isolated_id);
        app.close_panel(default_panel_id);
    }
}
