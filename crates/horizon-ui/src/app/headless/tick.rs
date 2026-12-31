//! Deterministic per-pass execution for [`HorizonApp`] when running without a window.

use std::path::Path;
use std::time::{Duration, Instant};

use egui::Context;

use super::{DEFAULT_ACTIVE_TICK_INTERVAL, HeadlessTickOutcome, HeadlessTickPhase, default_headless_manifest_root};
use crate::app::HorizonApp;
use crate::app::session::{StartupBootstrapFailure, StartupBootstrapFailureAction};
use crate::app::undrawn::{HOOK_TAKES, READ_TAKES};
use crate::desktop_profile::HomePhase;

const SESSION_LEASE_WAKE_INTERVAL: Duration = Duration::from_secs(2);

impl HorizonApp {
    /// Executes one deterministic headless tick with no window or renderer.
    #[allow(dead_code)]
    pub(crate) fn step_headless_tick(&mut self, ctx: &Context) -> HeadlessTickOutcome {
        let manifest_root = default_headless_manifest_root(&self.session_store);
        self.step_headless_tick_inner(ctx, &manifest_root, false, None)
    }

    pub(super) fn step_headless_tick_inner(
        &mut self,
        ctx: &Context,
        manifest_root: &Path,
        check_window_wake: bool,
        baseline_counts: Option<(usize, usize)>,
    ) -> HeadlessTickOutcome {
        let mut timing = crate::desktop_profile::home_tick();
        self.undrawn.arm_headless();
        self.board.attach_output_wake(&self.output_wake);
        self.attach_headless_browser_publisher_wakers(ctx);
        self.browser_create_host.io.wake_with(ctx);

        self.remote_browser_credentials.poll();
        if self.remote_browser_credentials.is_busy() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        self.named_secrets.poll();
        if self.named_secrets.is_busy() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        self.apply_browser_host_io();
        self.apply_settings_io();
        self.poll_headless_window_wake(ctx, check_window_wake);

        if self.is_shutting_down() {
            return HeadlessTickOutcome {
                phase: HeadlessTickPhase::ShuttingDown,
                active: true,
                ..HeadlessTickOutcome::default()
            };
        }

        if self.poll_session_switch(ctx) {
            self.refresh_active_session_lease();
            self.poll_lease_answers();
            ctx.request_repaint_after(DEFAULT_ACTIVE_TICK_INTERVAL);
            return HeadlessTickOutcome {
                active: true,
                ..HeadlessTickOutcome::default()
            };
        }

        if !self.complete_headless_startup(ctx) {
            self.refresh_active_session_lease();
            self.poll_lease_answers();
            ctx.request_repaint_after(Duration::from_millis(16));
            return HeadlessTickOutcome {
                active: true,
                ..HeadlessTickOutcome::default()
            };
        }

        self.finish_headless_post_startup(ctx);
        let (workspace_count_before, panel_count_before) =
            baseline_counts.unwrap_or((self.board.workspaces.len(), self.board.panels.len()));

        let now = Instant::now();
        timing.lap(HomePhase::Prepare);
        self.poll_saved_session_deletion(ctx);
        self.apply_attention_reads(ctx);

        let panel_output = self.board.process_output();
        let _ = self.note_panel_output(panel_output);
        let _ = self.board.take_terminal_clipboard_writes();
        let had_panel_output =
            panel_output.activity.terminal || panel_output.activity.browser || panel_output.activity.answered_query;
        if panel_output.activity.terminal {
            ctx.request_repaint_after(HOOK_TAKES);
        } else if self.has_unobserved_working_agent() {
            ctx.request_repaint_after(horizon_core::WORKING_STALE_AFTER);
        }

        timing.lap(HomePhase::Output);
        let host_activity = self.poll_headless_host_queues(ctx, manifest_root);
        self.maybe_refresh_session_catalog(ctx);
        let pickup_activity = self.poll_session_pickup(ctx);
        self.poll_remote_hosts_refresh(ctx);
        self.poll_reconnects(ctx, now);
        self.poll_ssh_upload_flow();
        self.poll_config_reload();

        let device_status_changed = self.sync_undrawn_device_sessions();
        timing.lap(HomePhase::Host);
        let sync_activity = self.poll_sync(ctx, had_panel_output);
        self.attach_headless_browser_publisher_wakers(ctx);
        timing.lap(HomePhase::Sync);
        let grids_fitted = self.settle_headless_board(ctx);
        self.poll_delayed_composer_writes(ctx);
        timing.lap(HomePhase::Panels);
        let reaped_mirrors = self.sync.reap_closed(&mut self.board);
        self.finalize_headless_persistence(ctx, now, workspace_count_before, panel_count_before);
        let _ = self.restamp_browser_manifests_for_placement();
        timing.lap(HomePhase::Persist);
        timing.finish(self.board.panels.len());

        let host_io_news = self.browser_create_host.io.take_applied_news();
        let active = had_panel_output
            || device_status_changed
            || sync_activity
            || grids_fitted
            || reaped_mirrors
            || host_io_news
            || host_activity
            || pickup_activity
            || self.has_active_headless_work();

        HeadlessTickOutcome {
            phase: HeadlessTickPhase::Running,
            had_panel_output,
            sync_activity,
            active,
        }
    }

    fn has_active_headless_work(&self) -> bool {
        !self.delayed_composer_writes.is_empty()
            || self.has_pending_home_message_queues()
            || self.panel_starts.has_waiting()
            || self.panel_restarts.has_in_flight()
            || self.browser_create_host.io.work_in_flight()
            || !self.browser_create_host.pending.is_empty()
            || !self.browser_create_host.pending_closes.is_empty()
            || self.board.has_pending_browser_cleanup()
    }

    /// The planned restart of the home, the wake after it, and the restarts of
    /// agent panels whose program was updated.
    fn poll_restarts(&mut self, ctx: &Context) {
        self.poll_restart_drain(ctx);
        self.poll_restart_wake(ctx);
        self.poll_agent_updates(ctx, super::super::agent_updates::UpdateHost::Windowless);
    }

    /// Applies panel and workspace changes after Sync. Returns whether a terminal grid changed.
    fn settle_headless_board(&mut self, ctx: &Context) -> bool {
        self.apply_panel_transitions(ctx);
        self.queue_panel_starts();
        self.normalize_workspace_state(ctx);
        self.apply_pending_workspace_changes();
        let grids_fitted = self.fit_headless_terminal_grids();
        self.poll_machine_watch(ctx);
        self.refresh_attention(ctx);
        self.poll_restarts(ctx);

        let follows = self.attention.reads() && !self.undrawn.follows_read();
        self.undrawn.set_follows_read(follows);
        if follows {
            ctx.request_repaint_after(READ_TAKES);
        }
        grids_fitted
    }

    fn complete_headless_startup(&mut self, ctx: &Context) -> bool {
        if self.startup_chooser.is_some() {
            return false;
        }
        if self.poll_startup_bootstrap() {
            return true;
        }
        if let Some(failure) = &self.startup_bootstrap_failure {
            match failure {
                StartupBootstrapFailure::ExactValidationFailed { message, .. } => {
                    tracing::warn!(%message, "continuing headless startup without unverified exact resumes");
                    self.handle_startup_bootstrap_failure(StartupBootstrapFailureAction::ContinueWithoutExactResumes);
                }
                StartupBootstrapFailure::WorkerDisconnected => {
                    tracing::warn!(
                        "startup bootstrap worker disconnected; continuing headless startup without exact resumes"
                    );
                    self.handle_startup_bootstrap_failure(StartupBootstrapFailureAction::ContinueWithoutExactResumes);
                }
                StartupBootstrapFailure::RecoverySaveFailed { message } => {
                    tracing::warn!(%message, "opening headless session in memory after recovery save failed");
                    self.handle_startup_bootstrap_failure(StartupBootstrapFailureAction::OpenWithoutSaving);
                }
            }
            if matches!(
                self.startup_bootstrap_failure,
                Some(StartupBootstrapFailure::RecoverySaveFailed { .. })
            ) {
                self.handle_startup_bootstrap_failure(StartupBootstrapFailureAction::OpenWithoutSaving);
            }
        }
        let ready = self.startup_receiver.is_none() && self.startup_bootstrap_failure.is_none();
        if ready {
            ctx.request_repaint();
        }
        ready
    }

    fn finish_headless_post_startup(&mut self, ctx: &Context) {
        // No OS window manager resizes a headless home, so clear the viewport
        // stabilizer immediately so workspace organization and autosave proceed.
        self.root_viewport_stabilizer = None;
        let organization_was_requested = self.startup_workspace_organization_pending;
        let aligned_leftmost_workspace = self.apply_startup_workspace_organization(ctx);
        if !self.initial_pan_done {
            let preserve_restored_selection = organization_was_requested && self.startup_selection_restored;
            self.seed_initial_pan(ctx, aligned_leftmost_workspace, preserve_restored_selection);
        }
        if self.remote_hosts_last_refresh.is_none() {
            self.maybe_start_remote_hosts_refresh(ctx);
        }
    }

    fn poll_headless_host_queues(&mut self, ctx: &Context, manifest_root: &Path) -> bool {
        let browser_create_activity = self.poll_browser_create_requests(ctx);
        let device_activity = self.drain_device_panel_requests(ctx, Some(manifest_root));
        self.settle_device_reveals_without_frame();
        let machine_activity = self.drain_machine_requests(ctx, Some(manifest_root));
        let profile_activity = self.drain_browser_profile_requests(Some(manifest_root));
        let route_activity = self.drain_browser_route_requests(manifest_root);
        let credentials_activity = self.drain_browser_credentials_requests(Some(manifest_root));
        let notify_activity = self.drain_notify_requests(ctx, Some(manifest_root));
        #[cfg(target_os = "linux")]
        self.drain_cast_requests(ctx, Some(manifest_root));
        let forward_activity = self.poll_machine_forwards(ctx);

        browser_create_activity
            || device_activity
            || machine_activity
            || profile_activity
            || route_activity
            || credentials_activity
            || notify_activity
            || forward_activity
    }

    fn finalize_headless_persistence(
        &mut self,
        ctx: &Context,
        now: Instant,
        workspace_count_before: usize,
        panel_count_before: usize,
    ) {
        self.dispatch_session_kills();
        self.refresh_active_session_lease();
        self.poll_lease_answers();

        if (self.board.workspaces.len() != workspace_count_before || self.board.panels.len() != panel_count_before)
            && !self.auto_save_runtime_state()
        {
            self.mark_runtime_dirty();
        }
        self.flush_runtime_if_dirty();
        if let Some(remaining) = self.remaining_runtime_save_debounce(now) {
            ctx.request_repaint_after(remaining);
        }
        if self.holds_session_lease() {
            ctx.request_repaint_after(SESSION_LEASE_WAKE_INTERVAL);
        }
    }

    pub(super) fn flush_settings_io_bounded(&mut self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while self.take_settings_reply() {}
        while self.settings_io.is_busy() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
            while self.take_settings_reply() {}
        }
        if self.settings_io.is_busy() {
            tracing::warn!("exiting headless home before settings worker finished pending writes");
        }
    }

    fn attach_headless_browser_publisher_wakers(&self, ctx: &Context) {
        for panel in &self.board.panels {
            if let Some(browser) = panel.browser()
                && browser.needs_sync_publisher_waker()
            {
                let wake_ctx = ctx.clone();
                browser.set_sync_publisher_waker(std::sync::Arc::new(move || wake_ctx.request_repaint()));
            }
        }
    }
}
