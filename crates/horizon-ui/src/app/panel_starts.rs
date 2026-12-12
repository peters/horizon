//! Panels whose preparation and PTY spawn run on the coordination worker.
//!
//! Creating a terminal or agent panel inserts a waiting panel on the board
//! immediately so the UI shows it on the very next frame. Transcript restore,
//! working-directory checks, session/work-resume preparation, environment setup,
//! and `Terminal::spawn` all run on [`super::HorizonApp::browser_create_host`]'s
//! coordination worker. When the worker finishes, [`HorizonApp::apply_panel_start`]
//! swaps the ready terminal (or startup error) into the panel in < 1 ms, or
//! drops it cleanly if the panel was closed or the board was replaced in flight.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use horizon_core::{ConversationPtyWidthMode, PanelId, PanelStart, TerminalGridSize, prepare_panel_start};

use super::HorizonApp;
use super::panels::panel_body_size_for_panel_size;
use crate::terminal_widget::{
    PanelPtyResizeOrigin, apply_start_request_pty_size, initial_viewport_for_available_space, resolve_panel_pty_grid,
};

/// Tracks panels currently waiting on the coordination worker to finish
/// preparing and spawning their terminal process.
#[derive(Default)]
pub(in crate::app) struct PanelStarts {
    waiting: HashMap<PanelId, Arc<AtomicBool>>,
}

impl PanelStarts {
    /// Cancels an in-flight start for a panel that was closed before its
    /// worker job completed.
    pub(in crate::app) fn cancel(&mut self, id: PanelId) {
        if let Some(cancelled) = self.waiting.remove(&id) {
            cancelled.store(true, Ordering::Release);
        }
    }

    /// Cancels all in-flight starts because the board was replaced or is
    /// shutting down.
    pub(in crate::app) fn clear(&mut self) {
        for (_, cancelled) in self.waiting.drain() {
            cancelled.store(true, Ordering::Release);
        }
    }

    /// Whether any panel is currently waiting for its background start.
    #[must_use]
    pub(in crate::app) fn has_waiting(&self) -> bool {
        !self.waiting.is_empty()
    }

    /// How many panels are currently waiting for their background start.
    #[cfg(test)]
    #[must_use]
    pub(in crate::app) fn waiting_count(&self) -> usize {
        self.waiting.len()
    }
}

impl HorizonApp {
    /// Hands any newly created waiting panels from [`Self::board`] off to the
    /// coordination worker so preparation and PTY spawning run off the UI thread.
    pub(in crate::app) fn queue_panel_starts(&mut self) {
        let home = self.session_store.home().clone();
        let keep_agents_through_restart = self.template_config.features.keep_agents_through_restart;
        for mut request in self.board.take_pending_starts() {
            let id = request.id;
            if self.panel_starts.waiting.contains_key(&id) {
                continue;
            }
            let insets = self.panel_body_insets_for_id(id);
            let pty_policy = self.conversation_pty_policy();
            let resize_locked = self.sync.has_active_home_fit_lease(id);
            let Some(panel) = self.board.panel_mut(id) else {
                continue;
            };
            let size_for_start = !request.is_restore
                || (pty_policy.pty_width_mode == ConversationPtyWidthMode::Fixed
                    && pty_policy.conversation_view_enabled
                    && panel.has_opened_conversation(true));
            if size_for_start {
                let has_row2 =
                    super::panel_chrome::panel_shows_view_tabs(panel.kind, pty_policy.conversation_view_enabled);
                let chrome_boost = if pty_policy.conversation_view_enabled && panel.has_opened_conversation(true) {
                    1.0
                } else {
                    horizon_core::panel_chrome_boost(
                        self.canvas_view.zoom,
                        self.template_config.features.zoom_text_boost,
                    )
                };
                let body_size =
                    panel_body_size_for_panel_size(panel.layout.size.into(), has_row2, insets, chrome_boost);
                let viewport = initial_viewport_for_available_space(body_size);
                let action = resolve_panel_pty_grid(
                    panel,
                    TerminalGridSize::new(viewport.rows, viewport.cols),
                    pty_policy,
                    resize_locked,
                );
                apply_start_request_pty_size(
                    &mut request,
                    panel,
                    action,
                    viewport.cell_width,
                    viewport.cell_height,
                    PanelPtyResizeOrigin::PanelStart,
                );
            }
            request.home = home.clone();
            request.keep_agents_through_restart = keep_agents_through_restart;
            request.restart_wake = request.is_restore && self.takes_restart_seed_wake(&request.local_id);
            let cancel = Arc::new(AtomicBool::new(false));
            self.panel_starts.waiting.insert(id, Arc::clone(&cancel));
            self.browser_create_host.io.then(
                move || prepare_panel_start(request, &cancel),
                move |app, start| {
                    app.apply_panel_start(id, start);
                },
            );
        }
    }

    /// Queues any pending panel starts and waits for the coordination worker
    /// to finish and apply them.
    #[cfg(test)]
    pub(in crate::app) fn settle_panel_starts(&mut self) {
        self.queue_panel_starts();
        self.settle_browser_host_io();
    }

    /// Swaps a completed background start into its waiting panel. If the panel
    /// was closed or the board was replaced while startup was in flight, the
    /// returned [`PanelStart`] is dropped and terminates any spawned process
    /// off the UI thread.
    fn apply_panel_start(&mut self, id: PanelId, start: Option<PanelStart>) {
        if self.browser_create_host.io.applying_stale() {
            return;
        }
        if self.panel_starts.waiting.remove(&id).is_none() {
            return;
        }
        if let Some(start) = start {
            if self.board.apply_panel_start(id, start) {
                self.panel_render_caches.terminal_grid_cache.remove(&id);
                self.panel_render_caches.terminal_scroll_state.remove(&id);
                self.sync.invalidate_catalog();
            }
        } else {
            tracing::error!(
                panel_id = id.0,
                "the coordination worker panicked while starting a panel"
            );
            if self.board.fail_panel_start(id, "Panel startup worker panicked") {
                self.panel_render_caches.terminal_grid_cache.remove(&id);
                self.panel_render_caches.terminal_scroll_state.remove(&id);
                self.sync.invalidate_catalog();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::mpsc::channel;
    use std::time::{Duration, Instant};

    #[cfg(target_os = "linux")]
    use horizon_core::RuntimeState;
    use horizon_core::{PanelKind, PanelOptions};

    use crate::app::test_support::{end_board_programs, run_app_frame, test_app};

    fn wait_for_file_text(path: &Path, timeout: Duration) -> String {
        let deadline = Instant::now() + timeout;
        loop {
            if let Ok(text) = std::fs::read_to_string(path)
                && !text.trim().is_empty()
            {
                return text;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {}", path.display());
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[cfg(target_os = "linux")]
    fn process_is_alive(pid: u32) -> bool {
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            return false;
        };
        let state = stat
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().next());
        state.is_some_and(|state| state != "Z")
    }

    #[cfg(target_os = "linux")]
    fn wait_for_process_exit(pid: u32, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while process_is_alive(pid) {
            assert!(
                Instant::now() < deadline,
                "child process {pid} leaked after abandoned panel start"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn new_panel_appears_immediately_before_worker_settles_and_then_attaches_process() {
        let (temp, mut app) = test_app();
        let workspace = app.board.ensure_workspace();
        let marker = temp.path().join("started.txt");

        // Hold the coordination worker so we can observe the immediate UI state.
        let (release, released) = channel::<()>();
        app.browser_create_host.io.write(move || {
            let _ = released.recv();
        });

        let options = PanelOptions {
            name: Some("Async Shell".into()),
            kind: PanelKind::Command,
            command: Some("/bin/sh".into()),
            args: vec!["-c".into(), format!("echo ready > '{}'", marker.display())],
            cwd: Some(temp.path().to_path_buf()),
            ..PanelOptions::default()
        };
        let panel_id = app
            .create_panel_with_options(options, workspace)
            .expect("waiting panel should be created immediately");

        // Panel is already on the board, focused, and showing its starting text.
        assert_eq!(app.panel_starts.waiting_count(), 1);
        let panel = app.board.panel(panel_id).expect("panel should exist immediately");
        assert!(
            panel.is_starting(),
            "panel should be in starting state before worker runs"
        );
        assert_eq!(app.board.focused, Some(panel_id));
        let starting_text = panel
            .terminal()
            .expect("waiting panel has a static terminal")
            .last_lines_text(5);
        assert!(
            starting_text.contains("Starting panel..."),
            "unexpected waiting screen: {starting_text:?}"
        );
        assert!(
            !marker.exists(),
            "child process must not spawn on the UI thread before worker runs"
        );

        // Rendering a frame while startup is in flight must succeed cleanly.
        let ctx = egui::Context::default();
        run_app_frame(&ctx, &mut app);
        assert!(app.board.panel(panel_id).expect("panel").is_starting());

        // Release the worker and settle the async start.
        release.send(()).expect("release worker");
        app.settle_panel_starts();

        assert_eq!(app.panel_starts.waiting_count(), 0);
        let panel = app.board.panel(panel_id).expect("panel still present");
        assert!(!panel.is_starting(), "panel should no longer be starting after settle");
        let content = wait_for_file_text(&marker, Duration::from_secs(5));
        assert_eq!(content.trim(), "ready");

        end_board_programs(&mut app);
    }

    #[test]
    fn agent_panel_keeps_its_actor_identity_across_async_start() {
        let (temp, mut app) = test_app();
        let workspace = app.board.ensure_workspace();
        let marker = temp.path().join("actor.txt");

        let options = PanelOptions {
            kind: PanelKind::Codex,
            command: Some("/bin/sh".into()),
            args: vec![
                "-c".into(),
                format!("printf '%s\\n' \"$HORIZON_BROWSER_ACTOR\" > '{}'", marker.display()),
            ],
            cwd: Some(temp.path().to_path_buf()),
            ..PanelOptions::default()
        };
        let panel_id = app
            .create_panel_with_options(options, workspace)
            .expect("agent panel should be created");
        let local_id = app.board.panel(panel_id).expect("panel").local_id.clone();

        app.settle_panel_starts();

        let actor = wait_for_file_text(&marker, Duration::from_secs(5));
        assert_eq!(actor.trim(), horizon_core::browser_actor(&local_id));
        assert_eq!(app.board.panel(panel_id).expect("panel").local_id, local_id);

        end_board_programs(&mut app);
    }

    #[test]
    fn startup_failure_displays_error_in_panel_without_panicking() {
        let (temp, mut app) = test_app();
        let workspace = app.board.ensure_workspace();

        // 1. Missing binary fails Terminal::spawn on the worker.
        let missing_bin = app
            .create_panel_with_options(
                PanelOptions {
                    name: Some("Broken Command".into()),
                    kind: PanelKind::Command,
                    command: Some("/nonexistent/horizon-missing-binary-test".into()),
                    cwd: Some(temp.path().to_path_buf()),
                    ..PanelOptions::default()
                },
                workspace,
            )
            .expect("panel placeholder should still be created");

        // 2. Missing working directory fails cwd validation on the worker.
        let missing_dir = app
            .create_panel_with_options(
                PanelOptions {
                    name: Some("Missing Cwd".into()),
                    kind: PanelKind::Shell,
                    cwd: Some(temp.path().join("does-not-exist")),
                    ..PanelOptions::default()
                },
                workspace,
            )
            .expect("panel placeholder should still be created");

        app.settle_panel_starts();
        assert_eq!(app.panel_starts.waiting_count(), 0);

        let bin_panel = app.board.panel(missing_bin).expect("broken command panel");
        assert!(!bin_panel.is_starting());
        let bin_term = bin_panel.terminal().expect("error terminal");
        assert!(bin_term.child_exited(), "failed start should mark terminal exited");
        let bin_text = bin_term.last_lines_text(10);
        assert!(
            bin_text.contains("Horizon could not start this panel."),
            "expected startup error text, got: {bin_text:?}"
        );

        let dir_panel = app.board.panel(missing_dir).expect("missing cwd panel");
        assert!(!dir_panel.is_starting());
        let dir_term = dir_panel.terminal().expect("error terminal");
        assert!(dir_term.child_exited(), "unusable cwd should mark terminal exited");
        let dir_text = dir_term.last_lines_text(10);
        assert!(
            dir_text.contains("the directory does not exist"),
            "expected missing directory error text, got: {dir_text:?}"
        );
    }

    #[test]
    fn closing_panel_while_queued_cancels_start_before_spawning() {
        let (temp, mut app) = test_app();
        let workspace = app.board.ensure_workspace();
        let marker = temp.path().join("should-not-run.txt");

        let (release, released) = channel::<()>();
        app.browser_create_host.io.write(move || {
            let _ = released.recv();
        });

        let panel_id = app
            .create_panel_with_options(
                PanelOptions {
                    kind: PanelKind::Command,
                    command: Some("/bin/sh".into()),
                    args: vec!["-c".into(), format!("echo ran > '{}'", marker.display())],
                    cwd: Some(temp.path().to_path_buf()),
                    ..PanelOptions::default()
                },
                workspace,
            )
            .expect("waiting panel");
        assert_eq!(app.panel_starts.waiting_count(), 1);

        // Close before the worker reaches the queued start job.
        app.close_panel(panel_id);
        assert_eq!(app.panel_starts.waiting_count(), 0);
        assert!(app.board.panel(panel_id).is_none());

        release.send(()).expect("release worker");
        app.settle_panel_starts();
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            !marker.exists(),
            "cancelled queued panel start must not spawn its process"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn closing_panel_after_worker_spawn_terminates_orphaned_child_process() {
        let (temp, mut app) = test_app();
        let workspace = app.board.ensure_workspace();
        let pid_file = temp.path().join("child.pid");

        let panel_id = app
            .create_panel_with_options(
                PanelOptions {
                    kind: PanelKind::Command,
                    command: Some("/bin/sh".into()),
                    args: vec![
                        "-c".into(),
                        format!("echo $$ > '{}'; exec sleep 60", pid_file.display()),
                    ],
                    cwd: Some(temp.path().to_path_buf()),
                    ..PanelOptions::default()
                },
                workspace,
            )
            .expect("waiting panel");

        // Wait until the worker actually spawned the child process, while its
        // completed `PanelStart` is still sitting unapplied in HostIo's queue.
        let pid: u32 = wait_for_file_text(&pid_file, Duration::from_secs(5))
            .trim()
            .parse()
            .expect("numeric pid");
        assert!(process_is_alive(pid), "child process should be running before close");

        // Close the panel before `apply_browser_host_io` delivers `PanelStart`.
        app.close_panel(panel_id);
        app.settle_panel_starts();

        wait_for_process_exit(pid, Duration::from_secs(5));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn replacing_board_after_worker_spawn_terminates_orphaned_child_process() {
        let (temp, mut app) = test_app();
        let workspace = app.board.ensure_workspace();
        let pid_file = temp.path().join("replaced-child.pid");

        let _panel_id = app
            .create_panel_with_options(
                PanelOptions {
                    kind: PanelKind::Command,
                    command: Some("/bin/sh".into()),
                    args: vec![
                        "-c".into(),
                        format!("echo $$ > '{}'; exec sleep 60", pid_file.display()),
                    ],
                    cwd: Some(temp.path().to_path_buf()),
                    ..PanelOptions::default()
                },
                workspace,
            )
            .expect("waiting panel");

        let pid: u32 = wait_for_file_text(&pid_file, Duration::from_secs(5))
            .trim()
            .parse()
            .expect("numeric pid");
        assert!(
            process_is_alive(pid),
            "child process should be running before board replace"
        );

        // Replace the board before applying the completed `PanelStart`.
        app.activate_ephemeral_session(&RuntimeState::default());
        app.settle_panel_starts();

        wait_for_process_exit(pid, Duration::from_secs(5));
    }

    #[test]
    fn headless_tick_drains_and_attaches_async_panel_start() {
        let (temp, mut app) = test_app();
        let workspace = app.board.ensure_workspace();
        let marker = temp.path().join("headless.txt");

        let panel_id = app
            .create_panel_with_options(
                PanelOptions {
                    kind: PanelKind::Command,
                    command: Some("/bin/sh".into()),
                    args: vec!["-c".into(), format!("echo headless > '{}'", marker.display())],
                    cwd: Some(temp.path().to_path_buf()),
                    ..PanelOptions::default()
                },
                workspace,
            )
            .expect("waiting panel");

        let ctx = egui::Context::default();
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.board.panel(panel_id).is_some_and(horizon_core::Panel::is_starting) {
            assert!(Instant::now() < deadline, "headless tick did not settle panel start");
            let _ = app.step_headless_tick(&ctx);
            std::thread::sleep(Duration::from_millis(10));
        }

        let content = wait_for_file_text(&marker, Duration::from_secs(5));
        assert_eq!(content.trim(), "headless");

        end_board_programs(&mut app);
    }

    #[test]
    fn input_written_while_starting_is_delivered_once_panel_attaches() {
        let (temp, mut app) = test_app();
        let workspace = app.board.ensure_workspace();
        let marker = temp.path().join("buffered-input.txt");

        let (release, released) = channel::<()>();
        app.browser_create_host.io.write(move || {
            let _ = released.recv();
        });

        let panel_id = app
            .create_panel_with_options(
                PanelOptions {
                    kind: PanelKind::Command,
                    command: Some("/bin/sh".into()),
                    args: vec![
                        "-c".into(),
                        format!("IFS= read -r line && printf '%s\\n' \"$line\" > '{}'", marker.display()),
                    ],
                    cwd: Some(temp.path().to_path_buf()),
                    ..PanelOptions::default()
                },
                workspace,
            )
            .expect("waiting panel");

        assert!(app.board.panel(panel_id).expect("panel").is_starting());

        // Write via both `Panel::write_input` and direct `Terminal::write_input`
        // while the panel is still waiting for the coordination worker.
        app.board.panel_mut(panel_id).expect("panel").write_input(b"hello-");
        app.board
            .panel(panel_id)
            .expect("panel")
            .terminal()
            .expect("waiting terminal")
            .write_input(b"while-starting\n");

        release.send(()).expect("release worker");
        app.settle_panel_starts();

        let content = wait_for_file_text(&marker, Duration::from_secs(5));
        assert_eq!(content.trim(), "hello-while-starting");

        end_board_programs(&mut app);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn restarting_panel_while_starting_cancels_pending_start_and_leaves_no_orphan() {
        let (temp, mut app) = test_app();
        let workspace = app.board.ensure_workspace();
        let pid_file = temp.path().join("restart-while-starting.pid");

        let panel_id = app
            .create_panel_with_options(
                PanelOptions {
                    kind: PanelKind::Command,
                    command: Some("/bin/sh".into()),
                    args: vec![
                        "-c".into(),
                        format!("echo $$ >> '{}'; exec sleep 60", pid_file.display()),
                    ],
                    cwd: Some(temp.path().to_path_buf()),
                    ..PanelOptions::default()
                },
                workspace,
            )
            .expect("waiting panel");

        // Wait until the worker spawned the first child process while its
        // completed `PanelStart` is still waiting to be applied.
        let first_pid: u32 = wait_for_file_text(&pid_file, Duration::from_secs(5))
            .lines()
            .next()
            .expect("first pid line")
            .trim()
            .parse()
            .expect("numeric first pid");
        assert!(process_is_alive(first_pid));

        // Restart the panel before `apply_panel_start` runs.
        app.finish_panel_restart(panel_id);
        assert_eq!(app.panel_starts.waiting_count(), 0);
        assert_eq!(app.panel_restarts.in_flight_count(), 1);
        assert!(app.board.panel(panel_id).expect("panel").is_starting());

        // Settling the queued `PanelStart` and `PanelRestart` must drop the
        // stale worker start (terminating `first_pid`) and attach the
        // restarted panel.
        app.settle_panel_starts();
        assert_eq!(app.panel_restarts.in_flight_count(), 0);
        assert!(!app.board.panel(panel_id).expect("panel").is_starting());
        wait_for_process_exit(first_pid, Duration::from_secs(5));

        let restarted_pid: u32 = {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let text = std::fs::read_to_string(&pid_file).unwrap_or_default();
                let mut lines = text.lines();
                let _ = lines.next();
                if let Some(second) = lines.next()
                    && let Ok(pid) = second.trim().parse::<u32>()
                {
                    break pid;
                }
                assert!(Instant::now() < deadline, "restarted process did not record pid");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        assert_ne!(first_pid, restarted_pid);
        assert!(process_is_alive(restarted_pid), "restarted process should remain live");

        end_board_programs(&mut app);
        wait_for_process_exit(restarted_pid, Duration::from_secs(5));
    }
}
