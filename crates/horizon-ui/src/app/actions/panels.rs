use std::time::Instant;

use crate::app::{HorizonApp, SLOW_OPERATION_WARN_THRESHOLD};
use crate::dir_picker::{DirPicker, DirPickerPurpose};
use horizon_core::{PanelId, PanelOptions, PanelResume, PanelTranscript, PlaceWorkspace, PresetConfig, WorkspaceId};

use super::support::preset_panel_options;
use super::{add_panel_position, workspace_cwd};

/// Newly added agent panels always start a new session. `resume: last` on a
/// preset only governs how existing panels reconnect when they are restored.
/// Continue-style agents (`KiloCode`) keep `last` on the panel because their
/// reconnect flag is applied only on restore, not on the initial launch.
fn normalize_new_panel_resume(options: &mut PanelOptions) {
    if options.kind.supports_session_binding() && matches!(options.resume, PanelResume::Last) {
        options.resume = PanelResume::Fresh;
    }
}

impl HorizonApp {
    pub(in crate::app) fn create_panel(&mut self, ctx: &egui::Context) {
        let workspace_id = self.ensure_workspace_visible(ctx);
        self.create_default_panel_in_workspace(ctx, workspace_id);
    }

    pub(in crate::app) fn create_default_panel_in_workspace(&mut self, ctx: &egui::Context, workspace_id: WorkspaceId) {
        if self.try_remote_create_panel(workspace_id, horizon_core::PanelKind::Shell, "", None) {
            return;
        }
        match self.create_panel_with_options(PanelOptions::default(), workspace_id) {
            Ok(panel_id) => self.reveal_new_panel(ctx, workspace_id, panel_id),
            Err(error) => tracing::error!("failed to create panel: {error}"),
        }
    }

    pub(in crate::app) fn create_panel_with_options(
        &mut self,
        mut options: PanelOptions,
        workspace_id: WorkspaceId,
    ) -> horizon_core::Result<PanelId> {
        // The board gives a panel without a directory of its own the directory of
        // its workspace, on every path that creates one.
        let started = Instant::now();
        let kind = options.kind;
        normalize_new_panel_resume(&mut options);
        if options.view.is_none() {
            options.view = self.template_config.features.initial_panel_view(options.kind);
        }
        options.transcript_root.clone_from(&self.transcript_root);
        let options = self.placed_options(options, workspace_id).inspect_err(|_| {
            crate::desktop_profile::panel(kind, started.elapsed(), std::time::Duration::ZERO, false);
        })?;
        let placed = Instant::now();
        let result = self.board.create_panel_waiting(options, workspace_id);
        self.queue_panel_starts();
        let finished = Instant::now();
        crate::desktop_profile::panel(kind, placed - started, finished - placed, result.is_ok());
        let total = finished.saturating_duration_since(started);
        if total >= SLOW_OPERATION_WARN_THRESHOLD {
            tracing::warn!(
                total_ms = total.as_millis(),
                place_ms = placed.saturating_duration_since(started).as_millis(),
                spawn_ms = finished.saturating_duration_since(placed).as_millis(),
                kind = ?kind,
                workspace_id = workspace_id.0,
                panel_count = self.board.panels.len(),
                ok = result.is_ok(),
                "slow panel creation"
            );
        }
        result
    }

    pub(in crate::app) fn create_agent_child_panel(
        &mut self,
        mut options: PanelOptions,
        workspace: WorkspaceId,
        _actor: PanelId,
    ) -> horizon_core::Result<PanelId> {
        if options.view.is_none() {
            options.view = self.template_config.features.initial_panel_view(options.kind);
        }
        let options = self.placed_options(options, workspace)?;
        let result = self.board.create_panel_waiting(options, workspace);
        self.queue_panel_starts();
        result
    }

    fn placed_options(
        &self,
        mut options: PanelOptions,
        workspace_id: WorkspaceId,
    ) -> horizon_core::Result<PanelOptions> {
        let Some(workspace) = self.board.workspace(workspace_id) else {
            return Ok(options);
        };
        let sessions = self.board.managed_tmux_sessions();
        let session_refs: Vec<&str> = sessions.iter().map(String::as_str).collect();
        let place_workspace = PlaceWorkspace {
            local_id: &workspace.local_id,
            sessions: &session_refs,
        };
        horizon_core::place_command(
            &mut options,
            &workspace.place,
            &self.remote_hosts_catalog,
            &place_workspace,
        )?;
        Ok(options)
    }

    /// Reveal a panel the same way a sidebar panel-row click does: detached
    /// workspaces get their OS window focused, attached canvases pan/zoom so
    /// the panel is visible.
    pub(in crate::app) fn reveal_selected_panel(&mut self, ctx: &egui::Context, panel_id: PanelId) {
        match self.board.panel_workspace_id(panel_id) {
            Some(workspace_id) => self.reveal_new_panel(ctx, workspace_id, panel_id),
            None => self.board.focus(panel_id),
        }
    }

    /// Reveal a newly created panel the same way the sidebar reveals a
    /// selected panel: detached workspaces get their OS window focused, the
    /// panel re-focused so the helper stays self-contained, and attached
    /// canvases pan/zoom to the panel.
    pub(in crate::app) fn reveal_new_panel(
        &mut self,
        ctx: &egui::Context,
        workspace_id: WorkspaceId,
        panel_id: PanelId,
    ) {
        if self.focus_workspace_window(ctx, workspace_id) {
            self.board.focus(panel_id);
            return;
        }
        self.reveal_panel_visible(ctx, panel_id);
    }

    pub(in crate::app) fn close_panel(&mut self, panel_id: PanelId) {
        let _ = self.close_panel_inner(panel_id, true);
    }

    /// Close a panel and hand back its browser teardown signal so the caller
    /// can report when the session is really gone; see
    /// [`horizon_core::Board::close_panel_returning_teardown`].
    #[must_use]
    pub(in crate::app) fn close_panel_returning_teardown(
        &mut self,
        panel_id: PanelId,
    ) -> Option<horizon_core::browser::BrowserShutdownSignal> {
        self.close_panel_inner(panel_id, false)
    }

    fn close_panel_inner(
        &mut self,
        panel_id: PanelId,
        retire_tracked: bool,
    ) -> Option<horizon_core::browser::BrowserShutdownSignal> {
        self.close_managed_desktops_of(panel_id);
        self.refresh_remote_recovery_scope();
        self.panel_starts.cancel(panel_id);
        self.panel_restarts.cancel(panel_id);
        self.panels_to_restart.retain(|id| *id != panel_id);
        self.queue_closed_panel_session_kills(std::iter::once(panel_id));
        let transcript = self.board.panel(panel_id).and_then(|panel| {
            let transcript = PanelTranscript::for_panel(panel.kind, self.transcript_root.clone(), &panel.local_id)?;
            Some((panel.local_id.clone(), transcript))
        });
        let teardown = if retire_tracked {
            self.board.close_panel(panel_id);
            None
        } else {
            self.board.close_panel_returning_teardown(panel_id)
        };
        self.panel_render_caches.terminal_grid_cache.remove(&panel_id);
        self.panel_render_caches.terminal_scroll_state.remove(&panel_id);
        self.panel_render_caches.browser_ui_state.remove(&panel_id);
        self.panel_render_caches.device_ui_state.remove(&panel_id);
        self.clear_details_drawer_if_open(panel_id);
        if let Some((local_id, transcript)) = transcript {
            self.delete_closed_transcript(&local_id, transcript);
        }
        teardown
    }

    pub(in crate::app) fn close_workspace_panels(&mut self, workspace_id: WorkspaceId) {
        if self.sync.is_mirror_workspace(workspace_id)
            && self.template_config.sync.device_role() == horizon_core::sync::SyncDeviceRole::Full
        {
            let panel_ids = self
                .board
                .workspace(workspace_id)
                .map(|workspace| workspace.panels.clone())
                .unwrap_or_default();
            for panel_id in panel_ids {
                if !self.close_mirror_panel_on_home_instead(panel_id) {
                    self.close_panel(panel_id);
                }
            }
            return;
        }
        self.refresh_remote_recovery_scope();
        if let Some(panel_ids) = self.board.workspace(workspace_id).map(|ws| ws.panels.clone()) {
            for &id in &panel_ids {
                self.close_managed_desktops_of(id);
            }
            self.queue_closed_panel_session_kills(panel_ids);
        }
        let panels_to_close: Vec<_> = self
            .board
            .workspace(workspace_id)
            .map(|workspace| {
                workspace
                    .panels
                    .iter()
                    .filter_map(|panel_id| {
                        self.board.panel(*panel_id).map(|panel| {
                            (
                                panel.local_id.clone(),
                                PanelTranscript::for_panel(panel.kind, self.transcript_root.clone(), &panel.local_id),
                            )
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        if panels_to_close.is_empty() {
            self.board.close_panels_in_workspace(workspace_id);
            return;
        }

        let closed_panel_ids = self.board.close_panels_in_workspace(workspace_id);
        for panel_id in &closed_panel_ids {
            self.panel_starts.cancel(*panel_id);
            self.panel_restarts.cancel(*panel_id);
            self.panels_to_restart.retain(|id| id != panel_id);
            self.panel_screen_rects.remove(panel_id);
            self.terminal_body_screen_rects.remove(panel_id);
            self.panel_render_caches.terminal_grid_cache.remove(panel_id);
            self.panel_render_caches.terminal_scroll_state.remove(panel_id);
            self.panel_render_caches.browser_ui_state.remove(panel_id);
            self.panel_render_caches.device_ui_state.remove(panel_id);
        }

        if self
            .renaming_panel
            .is_some_and(|panel_id| closed_panel_ids.contains(&panel_id))
        {
            self.clear_panel_rename();
        }
        if self
            .details_drawer
            .panel
            .is_some_and(|panel_id| closed_panel_ids.contains(&panel_id))
        {
            self.clear_details_drawer();
        }

        for (local_id, transcript) in panels_to_close {
            if let Some(transcript) = transcript {
                self.delete_closed_transcript(&local_id, transcript);
            }
        }
    }

    pub(in crate::app) fn clear_workspace_rename(&mut self) {
        self.renaming_workspace = None;
        self.rename_buffer.clear();
    }

    pub(in crate::app) fn clear_panel_rename(&mut self) {
        self.renaming_panel = None;
        self.panel_rename_buffer.clear();
    }

    pub(in crate::app) fn add_panel_to_workspace(
        &mut self,
        ctx: &egui::Context,
        workspace_id: WorkspaceId,
        preset: PresetConfig,
        canvas_pos: Option<[f32; 2]>,
    ) {
        if self.try_remote_create_panel(workspace_id, preset.kind, &preset.name, preset.command.as_deref()) {
            return;
        }
        // A directory that was renamed or deleted is no directory for a new
        // panel: ask where to run instead of starting it in Horizon's own
        // checkout. Picking one also repairs the workspace directory. A
        // workspace placed on a remote machine runs on that machine instead of
        // in a local folder.
        let placed_on_machine = self
            .board
            .workspace(workspace_id)
            .is_some_and(|workspace| !workspace.place.is_local())
            && horizon_core::moves_to_machine(preset.kind);
        let has_directory = workspace_cwd(&self.board, workspace_id).is_some_and(|path| path.is_dir());
        if placed_on_machine || has_directory || !preset.requires_workspace_cwd() {
            let mut options = preset_panel_options(&preset, &self.template_config.browser);
            options.position = add_panel_position(&self.board, workspace_id, canvas_pos);
            match self.create_panel_with_options(options, workspace_id) {
                Ok(panel_id) => self.reveal_new_panel(ctx, workspace_id, panel_id),
                Err(_) if preset.kind == horizon_core::PanelKind::Browser => {
                    self.sync.set_notice(
                        "Could not open the panel. Check the browser settings on this computer and try again.".into(),
                        Instant::now(),
                    );
                    ctx.request_repaint();
                }
                Err(error) => tracing::error!("failed to create panel: {error}"),
            }
            self.mark_runtime_dirty();
        } else {
            self.open_panel_dir_picker(workspace_id, preset, canvas_pos);
        }
    }

    pub(in crate::app) fn open_isolated_browser_in_workspace(
        &mut self,
        ctx: &egui::Context,
        workspace_id: WorkspaceId,
    ) -> Option<PanelId> {
        if self.sync.remote_workspace_key(workspace_id).is_some() {
            self.sync.set_notice(
                "Isolated local browsers can only be opened in a local workspace.".into(),
                Instant::now(),
            );
            ctx.request_repaint();
            return None;
        }
        let options = PanelOptions {
            kind: horizon_core::PanelKind::Browser,
            browser_config: Some(self.template_config.browser.clone()),
            browser_isolated: true,
            follows_browser_host: false,
            ..PanelOptions::default()
        };
        match self.create_panel_with_options(options, workspace_id) {
            Ok(panel_id) => {
                self.reveal_new_panel(ctx, workspace_id, panel_id);
                self.mark_runtime_dirty();
                ctx.request_repaint();
                Some(panel_id)
            }
            Err(error) => {
                tracing::warn!(%error, "could not open isolated browser panel");
                self.sync.set_notice(
                    "Could not open the isolated browser panel. Check the browser settings on this computer and try again."
                        .into(),
                    Instant::now(),
                );
                ctx.request_repaint();
                None
            }
        }
    }

    pub(in crate::app) fn open_panel_dir_picker(
        &mut self,
        workspace_id: WorkspaceId,
        preset: PresetConfig,
        canvas_pos: Option<[f32; 2]>,
    ) {
        if self.try_remote_create_panel(workspace_id, preset.kind, &preset.name, preset.command.as_deref()) {
            return;
        }
        let workspace_cwd = workspace_cwd(&self.board, workspace_id);
        self.dir_picker = Some(DirPicker::with_seed(
            DirPickerPurpose::AddPanel {
                workspace_id,
                preset,
                canvas_pos,
            },
            workspace_cwd.as_deref(),
        ));
    }
}

#[cfg(test)]
mod tests {
    use horizon_core::{PanelKind, PanelOptions, PanelResume, PresetConfig, RuntimeState, StartupDecision};

    use super::normalize_new_panel_resume;

    #[test]
    fn new_agent_panels_always_start_fresh_sessions() {
        for kind in [
            PanelKind::Claude,
            PanelKind::Codex,
            PanelKind::OpenCode,
            PanelKind::Agy,
            PanelKind::Pi,
            PanelKind::Grok,
        ] {
            let mut options = PanelOptions {
                kind,
                resume: PanelResume::Last,
                ..PanelOptions::default()
            };

            normalize_new_panel_resume(&mut options);

            assert_eq!(options.resume, PanelResume::Fresh, "kind {kind:?}");
        }
    }

    #[test]
    fn continue_style_agents_keep_last_resume() {
        let mut options = PanelOptions {
            kind: PanelKind::KiloCode,
            resume: PanelResume::Last,
            ..PanelOptions::default()
        };

        normalize_new_panel_resume(&mut options);

        assert_eq!(options.resume, PanelResume::Last);
    }

    #[test]
    fn explicitly_requested_sessions_are_preserved() {
        let mut options = PanelOptions {
            kind: PanelKind::Claude,
            resume: PanelResume::Session {
                session_id: "session-1".to_string(),
            },
            ..PanelOptions::default()
        };

        normalize_new_panel_resume(&mut options);

        assert_eq!(
            options.resume,
            PanelResume::Session {
                session_id: "session-1".to_string(),
            }
        );
    }

    fn shell_preset() -> PresetConfig {
        PresetConfig {
            name: "shell".to_string(),
            alias: None,
            kind: PanelKind::Shell,
            command: None,
            args: Vec::new(),
            resume: PanelResume::Fresh,
            ssh_connection: None,
        }
    }

    mod workspace_directory {
        use horizon_core::{PresetConfig, RuntimeState, StartupDecision};

        use crate::app::HorizonApp;
        use crate::app::test_support::test_app_with_startup;

        use super::shell_preset;

        fn running_app() -> (tempfile::TempDir, egui::Context, HorizonApp) {
            test_app_with_startup(StartupDecision::Ephemeral {
                runtime_state: Box::new(RuntimeState::default()),
            })
        }

        fn exiting_shell() -> PresetConfig {
            PresetConfig {
                command: Some("/bin/sh".to_string()),
                args: vec!["-c".to_string(), "exit".to_string()],
                ..shell_preset()
            }
        }

        #[test]
        fn a_directory_that_is_gone_asks_where_the_workspace_runs() {
            let (temp, ctx, mut app) = running_app();
            let workspace = app.board.create_workspace("moved");
            let gone = temp.path().join("renamed-away");
            app.board.workspace_mut(workspace).expect("workspace").cwd = Some(gone);

            app.add_panel_to_workspace(&ctx, workspace, exiting_shell(), None);

            assert!(
                app.dir_picker.is_some(),
                "a new panel asks where to run instead of starting in Horizon's own directory"
            );
            assert!(app.board.panels.is_empty(), "no panel starts anywhere else");
        }

        #[test]
        fn an_existing_directory_starts_the_panel_without_asking() {
            let (temp, ctx, mut app) = running_app();
            let workspace = app.board.create_workspace("here");
            app.board.workspace_mut(workspace).expect("workspace").cwd = Some(temp.path().to_path_buf());

            app.add_panel_to_workspace(&ctx, workspace, exiting_shell(), None);

            assert!(app.dir_picker.is_none(), "the workspace directory is usable");
            let panel_id = *app.board.panels.first().map(|panel| &panel.id).expect("panel");
            assert_eq!(
                app.board.panel(panel_id).and_then(|panel| panel.launch_cwd.clone()),
                Some(temp.path().to_path_buf())
            );
            app.board.shutdown_terminal_panels();
        }

        #[test]
        fn placed_workspace_opens_shell_and_agent_on_machine_without_local_directory_prompt() {
            use horizon_core::{
                PanelKind, PanelResume, RemoteHost, RemoteHostCatalog, RemoteHostSources, RemoteHostStatus,
                SshConnection, WorkspacePlace,
            };

            let (temp, ctx, mut app) = running_app();
            app.remote_hosts_catalog = RemoteHostCatalog {
                hosts: vec![RemoteHost {
                    label: "gpu-box".into(),
                    ssh_connection: SshConnection {
                        host: "127.0.0.1".into(),
                        port: Some(1),
                        user: Some("root".into()),
                        extra_args: vec!["-o".into(), "BatchMode=yes".into()],
                        ..SshConnection::default()
                    },
                    sources: RemoteHostSources {
                        ssh_config: false,
                        tailscale: false,
                        machines_file: true,
                    },
                    status: RemoteHostStatus::Unknown,
                    last_seen_secs: None,
                    os: None,
                    hostname: None,
                    tags: Vec::new(),
                    ips: Vec::new(),
                    default_folder: Some("/workspace/repo".into()),
                    machine_facts: None,
                }],
                refreshed_at: None,
            };
            let workspace = app.board.create_workspace("cloud-dev");
            let gone = temp.path().join("missing-local-dir");
            app.board.workspace_mut(workspace).expect("workspace").cwd = Some(gone);
            app.board
                .set_workspace_place(workspace, WorkspacePlace::Machine("gpu-box".into()));

            app.add_panel_to_workspace(&ctx, workspace, shell_preset(), None);
            let claude = PresetConfig {
                name: "Claude Code".into(),
                alias: Some("cc".into()),
                kind: PanelKind::Claude,
                command: Some("claude".into()),
                args: Vec::new(),
                resume: PanelResume::Fresh,
                ssh_connection: None,
            };
            app.add_panel_to_workspace(&ctx, workspace, claude, None);

            assert!(app.dir_picker.is_none(), "placed workspace must not ask for local cwd");
            assert_eq!(app.board.panels.len(), 2);
            let first = &app.board.panels[0];
            let second = &app.board.panels[1];
            assert_eq!(first.kind, PanelKind::Ssh);
            assert_eq!(first.machine(), Some("gpu-box"));
            assert!(first.machine_session().unwrap().ends_with("-1"));
            assert_eq!(second.kind, PanelKind::Ssh);
            assert_eq!(second.machine(), Some("gpu-box"));
            assert!(second.machine_session().unwrap().ends_with("-2"));
            let second_cmd = second
                .ssh_connection
                .as_ref()
                .and_then(|conn| conn.remote_command.as_deref())
                .expect("remote command");
            assert!(second_cmd.contains("-c '/workspace/repo'"), "{second_cmd}");
            assert!(second_cmd.contains("claude"), "{second_cmd}");

            let first_id = first.id;
            app.board.shutdown_terminal_panels();
            assert!(
                app.session_kills.is_empty(),
                "app shutdown leaves remote tmux sessions running"
            );

            app.close_panel(first_id);
            assert_eq!(app.session_kills.len(), 1, "explicit close queues remote session kill");
        }

        #[test]
        fn moving_placed_panel_to_another_workspace_never_reuses_its_tmux_session() {
            use horizon_core::{
                RemoteHost, RemoteHostCatalog, RemoteHostSources, RemoteHostStatus, SshConnection, WorkspacePlace,
            };

            let (_temp, ctx, mut app) = running_app();
            app.remote_hosts_catalog = RemoteHostCatalog {
                hosts: vec![RemoteHost {
                    label: "gpu-box".into(),
                    ssh_connection: SshConnection {
                        host: "127.0.0.1".into(),
                        port: Some(1),
                        user: Some("root".into()),
                        extra_args: vec!["-o".into(), "BatchMode=yes".into()],
                        ..SshConnection::default()
                    },
                    sources: RemoteHostSources {
                        ssh_config: false,
                        tailscale: false,
                        machines_file: true,
                    },
                    status: RemoteHostStatus::Unknown,
                    last_seen_secs: None,
                    os: None,
                    hostname: None,
                    tags: Vec::new(),
                    ips: Vec::new(),
                    default_folder: None,
                    machine_facts: None,
                }],
                refreshed_at: None,
            };
            let source_ws = app.board.create_workspace("source");
            let other_ws = app.board.create_workspace("other");
            app.board
                .set_workspace_place(source_ws, WorkspacePlace::Machine("gpu-box".into()));

            app.add_panel_to_workspace(&ctx, source_ws, shell_preset(), None);
            let first_id = app.board.panels[0].id;
            let first_session = app.board.panels[0].machine_session().unwrap().to_string();
            assert!(first_session.ends_with("-1"), "{first_session}");

            // Move the panel out of source_ws, leaving source_ws empty.
            app.board.assign_panel_to_workspace(first_id, other_ws);
            assert!(app.board.workspace(source_ws).unwrap().panels.is_empty());

            // Adding another panel to source_ws must allocate -2, never colliding with the moved -1 panel.
            app.add_panel_to_workspace(&ctx, source_ws, shell_preset(), None);
            let second_session = app.board.panels[1].machine_session().unwrap().to_string();
            assert_ne!(first_session, second_session);
            assert!(second_session.ends_with("-2"), "{second_session}");

            app.board.shutdown_terminal_panels();
        }
    }

    #[test]
    fn new_panel_reveals_it_when_the_view_is_panned_away() {
        use crate::app::test_support::{raw_input, run_app_frame_with_input, test_app_with_startup};

        let (_temp, ctx, mut app) = test_app_with_startup(StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        });
        // Establish the viewport so canvas math matches the assertion below.
        run_app_frame_with_input(&ctx, &mut app, raw_input([1600.0, 1000.0], Some([0.0, 0.0])));

        let workspace_id = app.board.create_workspace("far");
        {
            let workspace = app.board.workspace_mut(workspace_id).expect("workspace");
            workspace.position = [6000.0, 4000.0];
            workspace.cwd = Some(std::env::temp_dir());
        }
        app.add_panel_to_workspace(&ctx, workspace_id, shell_preset(), None);

        // The user pans the canvas away from the workspace.
        app.canvas_view.set_pan_offset([0.0, 0.0]);

        app.add_panel_to_workspace(&ctx, workspace_id, shell_preset(), None);
        let new_panel = app
            .board
            .workspace(workspace_id)
            .and_then(|workspace| workspace.panels.last().copied())
            .expect("new panel");

        // Like a sidebar selection: the view moves to the new panel and the
        // panel is focused.
        let pan_moved = app.canvas_view.pan_offset[0].abs() + app.canvas_view.pan_offset[1].abs();
        assert!(pan_moved > 1.0, "view should have panned to the new panel");
        assert_eq!(app.board.focused, Some(new_panel));

        run_app_frame_with_input(&ctx, &mut app, raw_input([1600.0, 1000.0], Some([0.0, 0.0])));
        let canvas_rect = app.canvas_rect(&ctx);
        let panel = app.board.panel(new_panel).expect("panel");
        let screen_min = app.canvas_to_screen(
            canvas_rect,
            egui::Pos2::new(panel.layout.position[0], panel.layout.position[1]),
        );
        let screen_rect = egui::Rect::from_min_size(
            screen_min,
            app.canvas_size_to_screen(egui::Vec2::new(panel.layout.size[0], panel.layout.size[1])),
        );
        assert!(
            canvas_rect.intersects(screen_rect),
            "new panel should be visible after creation: panel screen {screen_rect:?} vs canvas {canvas_rect:?}"
        );
    }

    #[test]
    fn navigation_reveals_panel_after_the_view_is_panned_away() {
        use crate::app::test_support::{raw_input, run_app_frame_with_input, test_app_with_startup};

        let (_temp, ctx, mut app) = test_app_with_startup(StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        });
        let viewport = [1600.0, 1000.0];
        run_app_frame_with_input(&ctx, &mut app, raw_input(viewport, Some([0.0, 0.0])));

        let workspace_id = seeded_workspace(&mut app, "click-reveal");
        app.add_panel_to_workspace(&ctx, workspace_id, shell_preset(), None);
        let panel_id = app
            .board
            .workspace(workspace_id)
            .and_then(|workspace| workspace.panels.last().copied())
            .expect("panel");
        let reveal_pan = app.canvas_view.pan_offset;

        app.canvas_view
            .set_pan_offset([reveal_pan[0] + 120.0, reveal_pan[1] + 80.0]);
        run_app_frame_with_input(&ctx, &mut app, raw_input(viewport, Some([0.0, 0.0])));
        app.reveal_selected_panel(&ctx, panel_id);

        assert_eq!(app.board.focused, Some(panel_id));
        assert_pan_near(
            app.canvas_view.pan_offset,
            reveal_pan,
            "navigation should restore the reveal pan",
        );
    }

    #[test]
    fn titlebar_clicks_focus_and_rename_without_changing_the_view() {
        use crate::app::test_support::{
            editor_workspace_state, raw_input, run_app_frame_with_input, test_app_with_startup,
        };

        for zoom in [0.75, 1.0, 1.5] {
            let mut workspace = editor_workspace_state("header-click", [0.0, 0.0]);
            workspace.panels[0].size = Some([2200.0, 1400.0]);
            let (_temp, ctx, mut app) = test_app_with_startup(StartupDecision::Ephemeral {
                runtime_state: Box::new(RuntimeState {
                    workspaces: vec![workspace],
                    ..RuntimeState::default()
                }),
            });
            let viewport = [1600.0, 1000.0];
            run_app_frame_with_input(&ctx, &mut app, raw_input(viewport, Some([0.0, 0.0])));
            let panel_id = app.board.workspaces[0].panels[0];
            app.board.focused = None;
            app.canvas_view.set_zoom(zoom);
            app.canvas_view.set_pan_offset([140.0, 100.0]);
            app.pan_target = None;
            let view = app.canvas_view;
            run_app_frame_with_input(&ctx, &mut app, raw_input(viewport, Some([0.0, 0.0])));
            let titlebar = titlebar_click_pos(&app, panel_id);

            click_screen_pos(&ctx, &mut app, viewport, titlebar);
            assert_eq!(app.board.focused, Some(panel_id));
            assert_eq!(app.canvas_view, view, "first click must preserve the view");
            assert_eq!(app.renaming_panel, None);

            click_screen_pos(&ctx, &mut app, viewport, titlebar);
            assert_eq!(app.renaming_panel, Some(panel_id));
            assert_eq!(app.canvas_view, view, "double-click must preserve the view");

            run_app_frame_with_input(&ctx, &mut app, raw_input(viewport, Some([0.0, 0.0])));
            "Renamed panel".clone_into(&mut app.panel_rename_buffer);
            let mut enter = raw_input(viewport, Some([0.0, 0.0]));
            enter.events.push(egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
            run_app_frame_with_input(&ctx, &mut app, enter);
            assert_eq!(app.board.panel(panel_id).expect("panel").title, "Renamed panel");
            assert_eq!(app.renaming_panel, None);
            assert_eq!(app.canvas_view, view, "committing the name must preserve the view");
        }
    }

    #[test]
    fn panel_body_click_focuses_without_revealing() {
        use crate::app::test_support::{raw_input, run_app_frame_with_input, test_app_with_startup};

        let (_temp, ctx, mut app) = test_app_with_startup(StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        });
        let viewport = [1600.0, 1000.0];
        run_app_frame_with_input(&ctx, &mut app, raw_input(viewport, Some([0.0, 0.0])));

        let workspace_id = seeded_workspace(&mut app, "body-click");
        app.add_panel_to_workspace(&ctx, workspace_id, shell_preset(), None);
        let panel_id = app
            .board
            .workspace(workspace_id)
            .and_then(|workspace| workspace.panels.last().copied())
            .expect("panel");
        let reveal_pan = app.canvas_view.pan_offset;

        let nudged = [reveal_pan[0] + 120.0, reveal_pan[1] + 80.0];
        app.canvas_view.set_pan_offset(nudged);
        run_app_frame_with_input(&ctx, &mut app, raw_input(viewport, Some([0.0, 0.0])));
        let body = body_click_pos(&app, panel_id);
        click_screen_pos(&ctx, &mut app, viewport, body);

        assert_eq!(app.board.focused, Some(panel_id));
        assert_pan_near(
            app.canvas_view.pan_offset,
            nudged,
            "body click should keep the nudged pan instead of restoring the sidebar reveal pose",
        );
        assert!(
            !pan_near(app.canvas_view.pan_offset, reveal_pan),
            "body click must not snap back to the reveal pan {reveal_pan:?}"
        );
    }

    #[test]
    fn reveal_selected_panel_does_not_pan_the_root_canvas_for_detached_workspaces() {
        use crate::app::test_support::{raw_input, run_app_frame_with_input, test_app_with_startup};

        let (_temp, ctx, mut app) = test_app_with_startup(StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        });
        run_app_frame_with_input(&ctx, &mut app, raw_input([1600.0, 1000.0], Some([0.0, 0.0])));

        let workspace_id = seeded_workspace(&mut app, "detached-reveal");
        app.add_panel_to_workspace(&ctx, workspace_id, shell_preset(), None);
        let panel_id = app
            .board
            .workspace(workspace_id)
            .and_then(|workspace| workspace.panels.last().copied())
            .expect("panel");
        let reveal_pan = app.canvas_view.pan_offset;
        app.detach_workspace(workspace_id);

        let nudged = [reveal_pan[0] + 120.0, reveal_pan[1] + 80.0];
        app.canvas_view.set_pan_offset(nudged);
        app.reveal_selected_panel(&ctx, panel_id);

        assert_eq!(app.board.focused, Some(panel_id));
        assert_pan_near(
            app.canvas_view.pan_offset,
            nudged,
            "detached reveal should focus the panel without panning the root canvas",
        );
    }

    fn seeded_workspace(app: &mut crate::app::HorizonApp, name: &str) -> horizon_core::WorkspaceId {
        let workspace_id = app.board.create_workspace(name);
        {
            let workspace = app.board.workspace_mut(workspace_id).expect("workspace");
            workspace.cwd = Some(std::env::temp_dir());
        }
        workspace_id
    }

    fn titlebar_click_pos(app: &crate::app::HorizonApp, panel_id: horizon_core::PanelId) -> egui::Pos2 {
        let rect = app
            .panel_screen_rects
            .get(&panel_id)
            .copied()
            .expect("panel screen rect");
        egui::Pos2::new(
            rect.min.x + 80.0,
            rect.min.y + super::super::super::panel_chrome::ROW1_HEIGHT * 0.5,
        )
    }

    fn body_click_pos(app: &crate::app::HorizonApp, panel_id: horizon_core::PanelId) -> egui::Pos2 {
        let rect = app
            .panel_screen_rects
            .get(&panel_id)
            .copied()
            .expect("panel screen rect");
        let head_h = app
            .board
            .panel(panel_id)
            .map_or(super::super::super::panel_chrome::ROW1_HEIGHT, |panel| {
                super::super::super::panel_chrome::PanelHead::height_for(app.panel_has_row2(panel))
            });
        egui::Pos2::new(rect.min.x + 80.0, rect.min.y + head_h + 40.0)
    }

    fn pan_near(actual: [f32; 2], expected: [f32; 2]) -> bool {
        (actual[0] - expected[0]).abs() < 1.0 && (actual[1] - expected[1]).abs() < 1.0
    }

    fn assert_pan_near(actual: [f32; 2], expected: [f32; 2], message: &str) {
        assert!(pan_near(actual, expected), "{message}: {expected:?} vs {actual:?}");
    }

    fn click_screen_pos(ctx: &egui::Context, app: &mut crate::app::HorizonApp, viewport: [f32; 2], pos: egui::Pos2) {
        use crate::app::test_support::run_app_frame_with_input;

        run_app_frame_with_input(ctx, app, pointer_input(viewport, pos, None));
        run_app_frame_with_input(ctx, app, pointer_input(viewport, pos, Some(true)));
        run_app_frame_with_input(ctx, app, pointer_input(viewport, pos, Some(false)));
    }

    fn pointer_input(viewport: [f32; 2], pos: egui::Pos2, pressed: Option<bool>) -> egui::RawInput {
        use crate::app::test_support::raw_input;

        let mut input = raw_input(viewport, Some([0.0, 0.0]));
        input.events.push(egui::Event::PointerMoved(pos));
        if let Some(pressed) = pressed {
            input.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        input
    }
}
