use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::{ClipboardTarget, PanelId, WorkspaceId};

use crate::primary_selection::PrimarySelectionPaste;
use crate::theme;

use super::HorizonApp;
use super::canvas::CanvasGridCache;
use super::canvas_scroll::{conversation_owns_scroll, reset_canvas_scroll, suspend_canvas_scroll};

const CONFIG_RELOAD_CHECK_INTERVAL: Duration = Duration::from_secs(2);

mod shutdown;
mod startup_workspace;

impl HorizonApp {
    #[profiling::function]
    pub(super) fn exit_on_close_request(&mut self, ctx: &Context) {
        if !ctx.input(|input| input.viewport().close_requested()) {
            return;
        }
        self.close_main_window(ctx);
    }

    #[profiling::function]
    pub(super) fn prepare_frame(&mut self, ui: &mut egui::Ui) -> bool {
        super::bootstrap::pin_chrome_to_native_display_scale(ui.ctx());
        let resolved_theme = theme::resolve_theme(self.appearance_theme, ui.system_theme());
        if !self.theme_applied || resolved_theme != self.resolved_theme {
            self.resolved_theme = theme::apply(ui, self.appearance_theme);
            // The root ui of this frame took the style of the theme that ran until
            // this call, and every widget of the frame inherits it: the panel would
            // already stand in the new theme around fields, check boxes and text
            // boxes of the old one. Give this frame's ui the new theme visuals too.
            ui.style_mut().visuals = theme::visuals_of(self.resolved_theme);
            self.theme_applied = true;
            self.panel_render_caches.terminal_grid_cache.clear();
            self.panel_render_caches.view_toggle_galleys.invalidate();
            self.panel_render_caches.head_label_widths.invalidate();
            self.panel_render_caches.text_size_widths.invalidate();
            self.canvas_grid_cache = CanvasGridCache::default();
            self.canvas_backdrop_cache.forget();
            for detached in self.detached_workspaces.values_mut() {
                detached.canvas_backdrop_cache.forget();
            }
            for state in self.panel_render_caches.browser_ui_state.values_mut() {
                state.invalidate_theme();
            }
        }

        if !self.prepare_startup_bootstrap(ui) {
            return false;
        }

        if self.startup_chooser.is_none() && self.remote_hosts_last_refresh.is_none() {
            self.maybe_start_remote_hosts_refresh(ui.ctx());
        }

        if self.startup_chooser.is_none() && !self.initial_pan_done && !self.startup_workspace_organization_pending {
            self.seed_initial_pan(ui, None, false);
        }

        true
    }

    #[profiling::function]
    pub(super) fn process_frame_inputs(&mut self, ctx: &Context) -> bool {
        self.board.attach_output_wake(&self.output_wake);
        self.poll_saved_session_deletion(ctx);
        self.apply_attention_reads(ctx);
        self.filter_held_navigation_keys(ctx);
        let input_blocked = self.host_dialog_open()
            || super::panels::session_picker_panel(ctx).is_some_and(|panel| self.board.panel(panel).is_some());
        if input_blocked {
            self.clear_file_drop_state(ctx);
        } else {
            self.sync_panel_focus_from_pointer_press(ctx);
            self.handle_fullscreen_toggle(ctx);
            self.handle_shortcuts(ctx);
            self.handle_root_file_drop(ctx);
            self.poll_primary_selection_paste(ctx);
        }
        self.flush_recent_folder_events();
        let had_panel_output = self.drain_panel_output();
        self.forward_terminal_clipboard_writes(ctx);
        let browser_create_activity = self.poll_browser_create_requests(ctx);
        let device_activity = self.poll_device_panel_requests(ctx);
        let machine_activity = self.poll_machine_requests(ctx);
        let profile_activity = self.poll_browser_profile_requests();
        let route_activity = self.poll_browser_route_requests();
        let credentials_activity = self.poll_browser_credentials_requests();
        let sync_sim_activity = self.poll_sync_simulated_link_requests();
        let notify_activity = self.drain_notify_requests(ctx, None);
        let forward_activity = self.poll_machine_forwards(ctx);

        self.animate_pan(ctx);
        self.maybe_refresh_session_catalog(ctx);
        self.poll_session_pickup(ctx);
        self.poll_remote_hosts_refresh(ctx);
        self.poll_reconnects(ctx, Instant::now());
        self.poll_pending_prompt_submits(ctx);
        self.poll_delayed_composer_writes(ctx);
        if self.template_config.features.conversation_view {
            self.sync.ensure_local_agent_models();
        }
        self.advance_model_switches(ctx);
        self.poll_composer_attachments();
        self.apply_clipboard_image_pastes(ctx);
        self.apply_pasted_path_checks(ctx);
        self.poll_ssh_upload_flow();
        self.poll_config_reload();

        had_panel_output
            || browser_create_activity
            || device_activity
            || machine_activity
            || profile_activity
            || route_activity
            || credentials_activity
            || sync_sim_activity
            || notify_activity
            || forward_activity
    }

    /// Drain terminal and browser events, promoting persistence-relevant
    /// changes into the app's runtime dirty state.
    ///
    /// Returns whether the output needs a fast repaint. Terminal and browser
    /// output count only for panels drawn in the previous frame, so a busy
    /// agent or streaming browser in a culled or hidden panel does not hold
    /// the window at the output frame rate. An answered terminal query always
    /// counts, because the program can wait for the answer before it sends its
    /// next query.
    pub(super) fn drain_panel_output(&mut self) -> bool {
        let panel_output = self.board.process_output();
        self.note_panel_output(panel_output)
    }

    /// Applies render-cache invalidation and dirty-state tracking for panel
    /// output drained in a frame or in an undrawn pass.
    pub(super) fn note_panel_output(&mut self, panel_output: horizon_core::BoardProcessOutput) -> bool {
        let mut on_screen_terminal_output = false;
        if panel_output.activity.terminal {
            // Output can arrive while a panel is culled. Invalidate now, before
            // the next quiet poll clears its one-frame activity flag.
            for panel in &self.board.panels {
                if panel.had_recent_output() {
                    self.panel_render_caches.terminal_grid_cache.remove(&panel.id);
                    on_screen_terminal_output |= self.panel_drawn_last_frame(panel.id);
                }
            }
        }
        let mut on_screen_browser_output = false;
        if panel_output.activity.browser {
            for panel in &self.board.panels {
                if panel.visible && panel.had_recent_browser_output() {
                    on_screen_browser_output |= self.panel_drawn_last_frame(panel.id);
                }
            }
        }
        if panel_output.cwd_changed || panel_output.persisted_state_changed {
            self.mark_runtime_dirty();
        }
        on_screen_terminal_output || on_screen_browser_output || panel_output.activity.answered_query
    }

    /// Updates each browser's event-waker visibility flag from the panels drawn
    /// in the just-finished render pass (root canvas, fullscreen, or detached
    /// workspace windows).
    pub(super) fn sync_browser_event_wakers(&self) {
        for (&panel_id, state) in &self.panel_render_caches.browser_ui_state {
            let visible = self.board.panel(panel_id).is_some_and(|panel| panel.visible);
            state.set_drawn_last_frame(visible && self.panel_drawn_last_frame(panel_id));
        }
    }

    /// Whether the previous frame drew this panel in the root window, as the
    /// fullscreen panel, or in a detached workspace window.
    pub(in crate::app) fn panel_drawn_last_frame(&self, panel_id: PanelId) -> bool {
        let drawn_in_root = match self.fullscreen_panel {
            Some(fullscreen_panel) => fullscreen_panel == panel_id,
            None => self.panel_screen_rects.contains_key(&panel_id),
        };
        drawn_in_root
            || self
                .detached_workspaces
                .values()
                .any(|detached| detached.panel_screen_rects.contains_key(&panel_id))
    }

    /// Hand OSC 52 copy requests from terminal panels to the system, so TUIs
    /// that have no `wl-copy`/`xclip`/`pbcopy` to call still reach it.
    fn forward_terminal_clipboard_writes(&mut self, ctx: &Context) {
        for write in self.board.take_terminal_clipboard_writes() {
            match write.target {
                ClipboardTarget::Clipboard => ctx.copy_text(write.text),
                ClipboardTarget::Selection => self.primary_selection.copy(&write.text),
            }
        }
    }

    fn poll_primary_selection_paste(&mut self, ctx: &Context) {
        while let Some(paste) = self.primary_selection.try_recv_paste() {
            self.deliver_primary_paste(ctx, &paste);
        }
    }

    /// Writes a middle-click paste to its terminal, routing local file paths on
    /// remote panels through the off-UI-thread file checker.
    pub(super) fn deliver_primary_paste(&mut self, ctx: &Context, paste: &PrimarySelectionPaste) {
        if self.sync.is_mirror_input_blocked(paste.panel_id) {
            self.sync.show_view_and_approve_notice();
            return;
        }
        let Some(panel) = self.board.panel(paste.panel_id) else {
            return;
        };
        if panel.cloud_wait().is_some() || panel.terminal().is_none() {
            return;
        }
        self.route_or_paste_text(
            ctx,
            paste.panel_id,
            ctx.viewport_id(),
            crate::pasted_path_check::PastedTextKind::PrimarySelection,
            &paste.text,
        );
    }

    #[profiling::function]
    pub(super) fn poll_config_reload(&mut self) {
        self.poll_config_reload_at(Instant::now());
    }

    pub(super) fn poll_config_reload_at(&mut self, now: Instant) {
        // Skip while settings editor is open (it manages its own save/reload),
        // or while a settings request is still in flight so we never observe
        // the unacknowledged modification time of our own save.
        if self.settings.is_some() || self.settings_io.is_busy() {
            return;
        }

        // Check at most every 2 seconds.
        if self
            .config_last_check
            .is_some_and(|t| now.saturating_duration_since(t) < CONFIG_RELOAD_CHECK_INTERVAL)
        {
            return;
        }
        self.config_last_check = Some(now);

        let current_mtime = super::util::settings_mtime(&self.config_path);

        if current_mtime == self.config_last_mtime {
            return;
        }
        if self.pending_reload_request.is_some() {
            // One read at a time; the reply applies the settings.
            return;
        }
        self.config_last_mtime = current_mtime;
        // The read waits on the settings thread, and its reply applies the
        // settings in a later frame.
        let request_id = self.settings_io.reload(self.config_path.clone());
        self.pending_reload_request = Some(request_id);
    }

    /// Marks the 2-second settings-reload check due so tests can cross the gate
    /// deterministically on the next frame without sleeping.
    #[cfg(test)]
    pub(in crate::app) fn force_config_reload_gate_due(&mut self) {
        self.config_last_check = None;
    }

    /// Restart from either panel menu, including a request relayed by an away device.
    pub(super) fn queue_panel_restart(&mut self, panel_id: PanelId) {
        self.enqueue_panel_restart(panel_id, true);
    }

    /// Updates, session changes and explicit work continuation have their own semantics.
    pub(super) fn queue_panel_restart_without_notice(&mut self, panel_id: PanelId) {
        self.enqueue_panel_restart(panel_id, false);
    }

    fn enqueue_panel_restart(&mut self, panel_id: PanelId, notify_on_resume: bool) {
        if self.sync.is_mirror_panel(panel_id) {
            self.restart_mirror_panel_on_home(panel_id);
            return;
        }
        self.reconnects.cancel(panel_id);
        if !self.panels_to_restart.contains(&panel_id)
            && !self.attention.has_pending_restart(panel_id)
            && !self.panel_restarts.is_in_flight(panel_id)
        {
            self.panels_to_restart.push(panel_id);
            if notify_on_resume {
                self.panel_restarts.request_notice(panel_id);
            }
        }
    }

    #[profiling::function]
    pub(super) fn apply_panel_transitions(&mut self, ctx: &Context) {
        let panels_to_close = std::mem::take(&mut self.panels_to_close);
        for panel_id in panels_to_close {
            if self.close_mirror_panel_on_home_instead(panel_id) {
                continue;
            }
            self.attention.cancel_restart(panel_id);
            if let Some(panel) = self.board.panel_mut(panel_id) {
                panel.conversation_mut().close(&self.conversation_worker);
            }
            self.close_panel(panel_id);
            self.panel_screen_rects.remove(&panel_id);
            self.terminal_body_screen_rects.remove(&panel_id);
            self.panel_render_caches.terminal_grid_cache.remove(&panel_id);
            self.panel_render_caches.terminal_scroll_state.remove(&panel_id);
            self.panel_render_caches.conversation_views.remove(&panel_id);
            self.conversation_find_worker.cancel_panel(panel_id);
            self.panel_render_caches.conversation_finds.remove(&panel_id);
            self.panel_render_caches.conversation_composers.remove(&panel_id);
            self.panel_render_caches.conversation_image_caches.remove(&panel_id);
            self.delayed_composer_writes.cancel_panel(panel_id);
            self.stop_prompt_recoveries.remove(&panel_id);
            self.forget_clear_context(panel_id);
            self.pasted_path_checker.cancel_panel(panel_id);
            self.deferred_paste_input.remove(&panel_id);
            self.panel_render_caches.browser_ui_state.remove(&panel_id);
            self.panel_render_caches.device_ui_state.remove(&panel_id);
            if self.renaming_panel == Some(panel_id) {
                self.clear_panel_rename();
            }
            self.clear_details_drawer_if_open(panel_id);
        }

        self.drain_prepared_panel_restarts();

        let panels_to_restart = std::mem::take(&mut self.panels_to_restart);
        let mut sync_targets = Vec::new();
        for panel_id in panels_to_restart {
            if self.attention.take_rebound_restart(panel_id) || !self.board.panel_needs_restart_session_sync(panel_id) {
                self.finish_panel_restart(panel_id);
            } else {
                sync_targets.push(panel_id);
            }
        }
        if !sync_targets.is_empty() {
            let watched = self.board.restart_sync_panels(&sync_targets);
            if !self
                .attention
                .prepare_restart(sync_targets.clone(), watched, ctx.clone())
            {
                for panel_id in sync_targets {
                    self.finish_panel_restart(panel_id);
                }
            }
        }
    }

    fn drain_prepared_panel_restarts(&mut self) {
        let (ready, fallback) = self.attention.take_prepared_restarts();
        for batch in ready {
            let active_targets: Vec<PanelId> = batch
                .target_ids
                .into_iter()
                .filter(|panel_id| self.attention.take_still_pending_restart(*panel_id))
                .collect();
            if active_targets.is_empty() {
                continue;
            }
            let sessions: Vec<_> = batch
                .sessions
                .into_iter()
                .filter(|entry| active_targets.contains(&entry.panel_id))
                .collect();
            if self
                .board
                .apply_reconciled_sessions_for_restart(&sessions, &batch.foreign_claude_sessions)
            {
                self.mark_runtime_dirty();
            }
            for panel_id in active_targets {
                self.finish_panel_restart(panel_id);
            }
        }
        for panel_id in fallback {
            self.finish_panel_restart(panel_id);
        }
    }

    #[profiling::function]
    pub(super) fn normalize_workspace_state(&mut self, ctx: &Context) {
        let count_before = self.board.workspaces.len();
        self.board.remove_empty_workspaces();
        let count_after = self.board.workspaces.len();
        let detached_before = self.detached_workspaces.len();
        self.detached_workspaces
            .retain(|local_id, _state| self.board.workspace_id_by_local_id(local_id).is_some());
        if self.detached_workspaces.len() != detached_before {
            self.mark_runtime_dirty();
        }
        self.pending_detached_window_position_restore
            .retain(|local_id| self.detached_workspaces.contains_key(local_id));
        if self.board.workspaces.is_empty() {
            self.reset_view(ctx);
        } else if count_after < count_before && count_after == 1 {
            let workspace_id = self.board.workspaces[0].id;
            self.board.focus_workspace(workspace_id);
            if let Some((min, max)) = self.board.workspace_bounds(workspace_id) {
                self.focus_workspace_bounds(ctx, min, max, true);
            }
        }
        if self
            .renaming_workspace
            .is_some_and(|workspace_id| self.board.workspace(workspace_id).is_none())
        {
            self.clear_workspace_rename();
        }
        if self
            .renaming_panel
            .is_some_and(|panel_id| self.board.panel(panel_id).is_none())
        {
            self.clear_panel_rename();
        }
        if self
            .details_drawer
            .panel
            .is_some_and(|panel_id| self.board.panel(panel_id).is_none())
        {
            self.clear_details_drawer();
        }
    }

    #[profiling::function]
    pub(super) fn apply_pending_workspace_changes(&mut self) {
        for panel_id in std::mem::take(&mut self.workspace_creates) {
            if self.sync.is_mirror_panel(panel_id) {
                continue;
            }
            let name = format!("Workspace {}", self.board.workspaces.len() + 1);
            let workspace_id = self.board.create_workspace(&name);
            self.assign_panel_workspace_and_mark_dirty(panel_id, workspace_id);
        }
        for (panel_id, workspace_id) in std::mem::take(&mut self.workspace_assignments) {
            if self.try_remote_move_panel(panel_id, Some(workspace_id), [0.0, 0.0], [0.0, 0.0]) {
                continue;
            }
            self.assign_panel_workspace_and_mark_dirty(panel_id, workspace_id);
        }
    }

    fn assign_panel_workspace_and_mark_dirty(&mut self, panel_id: PanelId, workspace_id: WorkspaceId) {
        let previous_workspace = self.board.panel_workspace_id(panel_id);
        self.board.assign_panel_to_workspace(panel_id, workspace_id);
        if self.board.panel_workspace_id(panel_id) != previous_workspace {
            self.mark_runtime_dirty();
        }
    }

    #[profiling::function]
    pub(super) fn render_active_view(&mut self, ui: &mut egui::Ui, root_interaction_suppressed: bool) {
        self.process_pending_detached_reattach(ui.ctx());
        self.apply_pending_root_device_reveal(ui.ctx());
        self.poll_machine_watch(ui.ctx());
        self.refresh_attention(ui.ctx());
        let view_changed = crate::panel_zoom::synchronize_fullscreen(
            ui.ctx(),
            self.fullscreen_panel.map(super::panels::panel_layer_salt),
        );

        if let Some(id) = self.fullscreen_panel {
            let conversation = self
                .board
                .panel(id)
                .filter(|panel| conversation_owns_scroll(panel, self.template_config.features.conversation_view))
                .map(|panel| panel.id);
            suspend_canvas_scroll(ui.ctx(), conversation);
            self.render_fullscreen_panel(ui, view_changed);
            // Detached windows are immediate viewports: egui closes any child
            // viewport that is not shown during a pass, so they must keep
            // rendering while a panel is fullscreen in the root window.
            self.render_detached_viewports(ui);
            return;
        }

        // A wheel step on return belongs to the panel under the pointer.
        if view_changed {
            reset_canvas_scroll(ui.ctx());
        }

        // Settings side panel renders first so egui reserves the space
        // before the canvas `CentralPanel` claims the remainder.
        if self.settings.is_some() {
            self.render_settings(ui);
        }

        let workspace_bounds = self.board.workspace_bounds_map();
        if !root_interaction_suppressed && !self.host_dialog_open() {
            self.handle_canvas_pan(ui);
        } else {
            reset_canvas_scroll(ui.ctx());
        }
        self.render_toolbar(ui);
        self.render_work_resume_banner(ui);
        self.render_attention_notice_pill(ui.ctx());
        self.render_sidebar(ui);
        let canvas_origin = self.canvas_rect(ui.ctx()).min;
        let beside = self.settings.as_ref().and_then(|editor| editor.panel_rect);
        let canvas_rect = self.render_canvas(ui, canvas_origin, beside);
        let overlay_zones = self.overlay_exclusion_zones(ui);
        self.render_workspace_backgrounds(ui, &workspace_bounds, &overlay_zones);
        self.render_browser_connector_lines(ui.ctx(), self.canvas_rect(ui.ctx()), None);
        self.render_welcome_page(ui);
        self.render_awaiting_home_status(ui.ctx(), canvas_rect);
        if !self.host_dialog_open() {
            self.handle_canvas_double_click(ui);
        }
        self.render_panels(ui);
        self.render_file_drop_highlight(ui);
        self.render_mirror_upload_cards(ui);
        self.render_preset_picker(ui);
        self.render_minimap(ui, &workspace_bounds);
        self.render_canvas_hud(ui);
        self.apply_deferred_browser_canvas_zoom(ui.ctx(), self.canvas_rect(ui.ctx()));
        self.render_detached_viewports(ui);
    }

    #[profiling::function]
    pub(super) fn finalize_frame(
        &mut self,
        ctx: &Context,
        had_panel_output: bool,
        workspace_count_before: usize,
        panel_count_before: usize,
    ) {
        self.render_dir_picker(ctx);
        self.render_command_palette(ctx);
        self.render_remote_hosts_overlay(ctx);
        self.render_session_manager(ctx);
        self.render_recent_agent_sessions(ctx);
        self.render_ssh_upload_flow(ctx);
        self.render_browser_file_chooser(ctx, None);
        self.render_composer_file_picker(ctx);
        self.show_close_ask(ctx);
        self.show_close_workspace_panels_ask(ctx);
        self.dispatch_session_kills();
        self.sync_window_config(ctx);
        self.refresh_active_session_lease();
        self.poll_lease_answers();

        let board_changed =
            self.board.workspaces.len() != workspace_count_before || self.board.panels.len() != panel_count_before;
        if board_changed || self.runtime_is_dirty() {
            // The saved view needs the size of the canvas area, and a save has no frame to read it from.
            self.note_canvas_viewport(ctx);
        }
        if board_changed && !self.auto_save_runtime_state() {
            self.mark_runtime_dirty();
        }
        self.flush_runtime_if_dirty();

        if !self.theme_applied {
            // Deferred theme swaps are applied in prepare_frame, so guarantee
            // one follow-up frame even when the UI is otherwise idle.
            ctx.request_repaint();
        }

        let has_live_panels = !self.board.panels.is_empty() || self.board.has_pending_browser_cleanup();
        let animating = self.pan_target.is_some();
        if animating {
            ctx.request_repaint();
        } else if has_live_panels {
            // Keep live panels responsive, but progressively back off
            // once the board has been quiet for a while to reduce idle CPU.
            let now = Instant::now();
            let poll = if had_panel_output {
                self.last_panel_output_at = Some(now);
                Duration::from_millis(16)
            } else {
                let idle_for = self
                    .last_panel_output_at
                    .map_or(Duration::MAX, |last_output| now.saturating_duration_since(last_output));

                if idle_for < Duration::from_secs(1) {
                    Duration::from_millis(100)
                } else {
                    if self.template_config.features.conversation_view {
                        self.watch_quiet_conversations();
                    }
                    if idle_for < Duration::from_secs(5) {
                        Duration::from_millis(250)
                    } else if idle_for < Duration::from_secs(30) {
                        Duration::from_millis(500)
                    } else {
                        Duration::from_secs(1)
                    }
                }
            };
            ctx.request_repaint_after(poll);
        }
    }

    fn watch_quiet_conversations(&self) {
        for panel in &self.board.panels {
            if panel.visible
                && panel.effective_view(true) == horizon_core::PanelView::Conversation
                && self.panel_drawn_last_frame(panel.id)
                && let Some(terminal) = panel.terminal()
                && !terminal.is_synced_mirror()
            {
                terminal.wake_on_next_visible_output(&self.output_wake);
            }
        }
    }
}

impl Drop for HorizonApp {
    fn drop(&mut self) {
        self.run_exit_cleanup();
    }
}

#[cfg(test)]
#[path = "lifecycle/startup_organization_tests.rs"]
mod startup_organization_tests;

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use egui::Context;

    use crate::app::test_support::test_app;

    #[test]
    fn finalize_frame_requests_repaint_when_theme_application_is_deferred() {
        let ctx = Context::default();
        let (_temp, mut app) = test_app();
        app.theme_applied = false;
        let repaint_requests = Arc::new(AtomicUsize::new(0));
        let repaint_requests_for_callback = Arc::clone(&repaint_requests);
        ctx.set_request_repaint_callback(move |_| {
            repaint_requests_for_callback.fetch_add(1, Ordering::Relaxed);
        });

        app.finalize_frame(&ctx, false, 0, 0);

        assert!(repaint_requests.load(Ordering::Relaxed) > 0);
    }

    #[cfg(unix)]
    fn write_fake_claude_restart_script(
        script: &std::path::Path,
        pid_file: &std::path::Path,
        launches_log: &std::path::Path,
        sessions_dir: &std::path::Path,
    ) {
        use std::os::unix::fs::PermissionsExt;

        std::fs::write(
            script,
            format!(
                "#!/bin/sh\npid=$$\nprintf '%s\\n' \"$*\" >> \"{}\"\necho \"$pid\" > \"{}\"\nsleep 30 &\nchild=$!\ntrap 'rm -f \"{}/$pid.json\"; kill \"$child\" 2>/dev/null; exit 0' HUP TERM INT EXIT\nwait \"$child\"\n",
                launches_log.display(),
                pid_file.display(),
                sessions_dir.display()
            ),
        )
        .expect("write script");
        std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o755)).expect("chmod script");
    }

    #[cfg(unix)]
    #[test]
    fn queued_panel_restart_reconciles_live_claude_session_off_ui_thread_and_preserves_explicit_rebind() {
        use std::time::{Duration, Instant};

        use horizon_core::{AgentSessionBinding, PanelKind, PanelOptions, PanelResume};

        use crate::app::test_support::wait_for_pid_file;

        let ctx = Context::default();
        let (temp, mut app) = test_app();
        let repo = temp.path().join("repo");
        let sessions_dir = temp.path().join(".claude/sessions");
        std::fs::create_dir_all(&repo).expect("repo");
        std::fs::create_dir_all(&sessions_dir).expect("sessions");

        let repaint_requests = Arc::new(AtomicUsize::new(0));
        let repaint_cb = Arc::clone(&repaint_requests);
        ctx.set_request_repaint_callback(move |_| {
            repaint_cb.fetch_add(1, Ordering::Relaxed);
        });

        let pid_file = temp.path().join("claude.pid");
        let launches_log = temp.path().join("launches.log");
        let script = temp.path().join("fake-claude.sh");
        write_fake_claude_restart_script(&script, &pid_file, &launches_log, &sessions_dir);

        let s_old = "00000000-0000-0000-0000-000000000111";
        let s_new = "00000000-0000-0000-0000-000000000222";
        let s_switched = "00000000-0000-0000-0000-000000000333";
        let ws_id = app.board.create_workspace("alpha");
        let panel_id = app
            .board
            .create_panel(
                PanelOptions {
                    kind: PanelKind::Claude,
                    command: Some(script.display().to_string()),
                    cwd: Some(repo.clone()),
                    resume: PanelResume::Session {
                        session_id: s_old.into(),
                    },
                    session_binding: Some(AgentSessionBinding::new(
                        PanelKind::Claude,
                        s_old.into(),
                        Some(repo.display().to_string()),
                        None,
                        Some(1),
                    )),
                    ..PanelOptions::default()
                },
                ws_id,
            )
            .expect("create claude panel");

        let child_pid = wait_for_pid_file(&pid_file);
        std::fs::remove_file(&pid_file).expect("clear pid file");
        std::fs::write(
            sessions_dir.join(format!("{child_pid}.json")),
            serde_json::json!({"pid": child_pid, "sessionId": s_new, "cwd": repo}).to_string(),
        )
        .expect("write live entry");

        // Frame 1 hands off pre-restart reconciliation to AttentionWorker without blocking.
        app.queue_panel_restart(panel_id);
        app.apply_panel_transitions(&ctx);
        assert!(app.attention.has_pending_restart(panel_id));

        let sync_deadline = Instant::now() + Duration::from_secs(5);
        while app.attention.has_pending_restart(panel_id) {
            assert!(Instant::now() < sync_deadline, "off-thread restart did not complete");
            std::thread::sleep(Duration::from_millis(10));
            app.apply_panel_transitions(&ctx);
        }
        assert!(repaint_requests.load(Ordering::Relaxed) > 0);
        app.settle_panel_restarts();
        assert_eq!(app.board.panel(panel_id).expect("panel").session_id(), Some(s_new));

        let _ = wait_for_pid_file(&pid_file);
        let launches = std::fs::read_to_string(&launches_log).expect("launches");
        assert!(launches.lines().nth(1).is_some_and(|line| line.contains(s_new)));

        // Explicit conversation switching restarts immediately onto s_switched without reading the old PID.
        assert!(app.rebind_and_restart_panel_session(
            panel_id,
            AgentSessionBinding::new(
                PanelKind::Claude,
                s_switched.into(),
                Some(repo.display().to_string()),
                None,
                Some(2),
            ),
        ));
        app.apply_panel_transitions(&ctx);
        app.settle_panel_restarts();
        assert!(!app.attention.has_pending_restart(panel_id));
        assert_eq!(app.board.panel(panel_id).expect("panel").session_id(), Some(s_switched));

        app.board
            .shutdown_terminal_panels_with_homes(Some(&temp.path().join(".horizon")), Some(temp.path()));
    }
}

#[cfg(test)]
#[path = "lifecycle/browser_repaint_tests.rs"]
mod browser_repaint_tests;

// The fixture uses a Unix shell and PTY.
#[cfg(all(test, unix))]
#[path = "lifecycle/terminal_cache_tests.rs"]
mod terminal_cache_tests;

#[cfg(test)]
#[path = "lifecycle/workspace_persistence_tests.rs"]
mod workspace_persistence_tests;
