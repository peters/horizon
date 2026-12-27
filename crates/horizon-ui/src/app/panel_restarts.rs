//! Panels whose restart preflight, teardown, and PTY spawn run on the
//! coordination worker.
//!
//! Restarting a terminal or agent panel swaps a waiting terminal into the panel
//! on the UI thread in < 1 ms and moves the previous [`horizon_core::Terminal`]
//! to [`super::HorizonApp::browser_create_host`]'s coordination worker. All
//! preflight checks, bounded shutdown of the previous process (up to 2 s), and
//! replacement PTY spawning run on the worker. When the worker finishes,
//! [`HorizonApp::apply_panel_restart`] attaches the replacement terminal and
//! flushes any buffered keystrokes, or drops it cleanly if the panel was closed
//! or the board was replaced in flight.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use horizon_core::{PanelId, PanelRestart, prepare_panel_restart};

use super::HorizonApp;

struct InFlightRestart {
    generation: u64,
    cancel: Arc<AtomicBool>,
}

/// Tracks panels currently waiting on the coordination worker to finish
/// shutting down their previous process and spawning the replacement.
#[derive(Default)]
pub(in crate::app) struct PanelRestarts {
    next_generation: u64,
    /// Follows a menu request through session reconciliation, until the worker takes it.
    pending_notices: HashSet<PanelId>,
    in_flight: HashMap<PanelId, InFlightRestart>,
}

impl PanelRestarts {
    pub(super) fn request_notice(&mut self, id: PanelId) {
        self.pending_notices.insert(id);
    }

    /// Whether `id` already has a restart in flight on the coordination worker.
    #[must_use]
    pub(in crate::app) fn is_in_flight(&self, id: PanelId) -> bool {
        self.in_flight.contains_key(&id)
    }

    /// Whether any panel currently has a restart in flight.
    #[must_use]
    pub(in crate::app) fn has_in_flight(&self) -> bool {
        !self.in_flight.is_empty()
    }

    fn begin(&mut self, id: PanelId) -> (u64, Arc<AtomicBool>) {
        self.next_generation = self.next_generation.wrapping_add(1);
        let generation = self.next_generation;
        let cancel = Arc::new(AtomicBool::new(false));
        if let Some(previous) = self.in_flight.insert(
            id,
            InFlightRestart {
                generation,
                cancel: Arc::clone(&cancel),
            },
        ) {
            previous.cancel.store(true, Ordering::Release);
        }
        (generation, cancel)
    }

    fn take_matching(&mut self, id: PanelId, generation: u64) -> bool {
        if self
            .in_flight
            .get(&id)
            .is_some_and(|entry| entry.generation == generation)
        {
            self.in_flight.remove(&id);
            true
        } else {
            false
        }
    }

    /// Cancels an in-flight restart for a panel that was closed or superseded
    /// (for example by an explicit conversation rebind) before its worker job
    /// completed.
    pub(in crate::app) fn cancel(&mut self, id: PanelId) {
        self.pending_notices.remove(&id);
        if let Some(entry) = self.in_flight.remove(&id) {
            entry.cancel.store(true, Ordering::Release);
        }
    }

    /// Cancels all in-flight restarts because the board was replaced or is
    /// shutting down.
    pub(in crate::app) fn clear(&mut self) {
        self.pending_notices.clear();
        for (_, entry) in self.in_flight.drain() {
            entry.cancel.store(true, Ordering::Release);
        }
    }

    /// How many panels currently have a restart in flight.
    #[cfg(test)]
    #[must_use]
    pub(in crate::app) fn in_flight_count(&self) -> usize {
        self.in_flight.len()
    }
}

impl HorizonApp {
    /// Hands a presynced panel restart off to the coordination worker so
    /// preflight, previous-process shutdown, and replacement PTY spawn run off
    /// the UI thread. A panel that already has a restart in flight is ignored
    /// so it never restarts twice concurrently.
    pub(in crate::app) fn finish_panel_restart(&mut self, panel_id: PanelId) {
        if self.panel_restarts.is_in_flight(panel_id) {
            return;
        }
        let notify_on_resume = self.panel_restarts.pending_notices.remove(&panel_id);
        self.panel_starts.cancel(panel_id);
        let _timing = crate::desktop_profile::operation("restart_panel");
        match self.board.begin_panel_restart_presynced(panel_id) {
            Ok(Some(mut request)) => {
                request.home = self.session_store.home().clone();
                request.notify_on_resume = notify_on_resume;
                request.keep_agents_through_restart = self.template_config.features.keep_agents_through_restart;
                let (generation, cancel) = self.panel_restarts.begin(panel_id);
                self.panel_render_caches.terminal_grid_cache.remove(&panel_id);
                self.panel_render_caches.terminal_scroll_state.remove(&panel_id);
                self.panel_render_caches.conversation_views.remove(&panel_id);
                self.conversation_find_worker.cancel_panel(panel_id);
                self.panel_render_caches.conversation_finds.remove(&panel_id);
                self.panel_render_caches.conversation_image_caches.remove(&panel_id);
                self.delayed_composer_writes.cancel_panel(panel_id);
                self.stop_prompt_recoveries.remove(&panel_id);
                self.forget_clear_context(panel_id);
                if let Some(panel) = self.board.panel_mut(panel_id) {
                    panel.conversation_mut().reset(Some(&self.conversation_worker));
                }
                self.sync.invalidate_catalog();
                self.browser_create_host.io.then(
                    move || prepare_panel_restart(request, &cancel),
                    move |app, restart| {
                        app.apply_panel_restart(panel_id, generation, restart);
                    },
                );
            }
            Ok(None) => {
                self.panel_render_caches.terminal_grid_cache.remove(&panel_id);
                self.panel_render_caches.terminal_scroll_state.remove(&panel_id);
                self.panel_render_caches.conversation_views.remove(&panel_id);
                self.conversation_find_worker.cancel_panel(panel_id);
                self.panel_render_caches.conversation_finds.remove(&panel_id);
                self.panel_render_caches.conversation_image_caches.remove(&panel_id);
                self.delayed_composer_writes.cancel_panel(panel_id);
                self.stop_prompt_recoveries.remove(&panel_id);
                self.forget_clear_context(panel_id);
                if let Some(panel) = self.board.panel_mut(panel_id) {
                    panel.conversation_mut().reset(Some(&self.conversation_worker));
                }
                self.panel_render_caches.browser_ui_state.remove(&panel_id);
                self.panel_render_caches.device_ui_state.remove(&panel_id);
                self.sync.invalidate_catalog();
            }
            Err(error) => {
                tracing::error!(panel_id = panel_id.0, %error, "failed to restart panel");
            }
        }
    }

    /// Waits for all queued panel restarts on the coordination worker to finish
    /// and apply to the board.
    #[cfg(test)]
    pub(in crate::app) fn settle_panel_restarts(&mut self) {
        self.settle_browser_host_io();
    }

    /// Swaps a completed background restart into its waiting panel. If the
    /// panel was closed, superseded by a rebound restart, or the board was
    /// replaced while restart was in flight, the returned [`PanelRestart`] is
    /// dropped and terminates any live process off the UI thread.
    fn apply_panel_restart(&mut self, id: PanelId, generation: u64, restart: Option<PanelRestart>) {
        if self.browser_create_host.io.applying_stale() {
            return;
        }
        if !self.panel_restarts.take_matching(id, generation) {
            return;
        }
        let _timing = crate::desktop_profile::operation("restart_panel_apply");
        if let Some(restart) = restart {
            if let Some(error) = restart.error() {
                tracing::error!(panel_id = id.0, %error, "failed to restart panel");
            }
            if self.board.apply_panel_restart(id, restart) {
                self.panel_render_caches.terminal_grid_cache.remove(&id);
                self.panel_render_caches.terminal_scroll_state.remove(&id);
                self.panel_render_caches.browser_ui_state.remove(&id);
                self.panel_render_caches.device_ui_state.remove(&id);
                self.sync.invalidate_catalog();
            }
        } else {
            tracing::error!(
                panel_id = id.0,
                "the coordination worker panicked while restarting a panel"
            );
            if self.board.fail_panel_start(id, "Panel restart worker panicked") {
                self.panel_render_caches.terminal_grid_cache.remove(&id);
                self.panel_render_caches.terminal_scroll_state.remove(&id);
                self.sync.invalidate_catalog();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    mod context;

    use std::path::Path;
    use std::sync::mpsc::channel;
    use std::time::{Duration, Instant};

    #[cfg(target_os = "linux")]
    use horizon_core::RuntimeState;
    use horizon_core::{AgentSessionBinding, PanelKind, PanelOptions, PanelResume};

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

    fn wait_for_line_count(path: &Path, expected: usize, timeout: Duration) -> Vec<String> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Ok(text) = std::fs::read_to_string(path) {
                let lines: Vec<String> = text
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .map(str::to_owned)
                    .collect();
                if lines.len() >= expected {
                    return lines;
                }
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {expected} lines in {}",
                path.display()
            );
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
                "child process {pid} leaked after panel restart"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn slow_stopping_panel_restart_submits_without_blocking_ui_thread() {
        let (temp, mut app) = test_app();
        let workspace = app.board.ensure_workspace();
        let launches = temp.path().join("slow-stop-launches.log");

        let panel_id = app
            .create_panel_with_options(
                PanelOptions {
                    name: Some("Slow Stop".into()),
                    kind: PanelKind::Command,
                    command: Some("/bin/sh".into()),
                    args: vec![
                        "-c".into(),
                        format!("trap '' HUP; echo $$ >> '{}'; sleep 60", launches.display()),
                    ],
                    cwd: Some(temp.path().to_path_buf()),
                    ..PanelOptions::default()
                },
                workspace,
            )
            .expect("panel");
        app.settle_panel_starts();
        let first_lines = wait_for_line_count(&launches, 1, Duration::from_secs(5));
        #[cfg(target_os = "linux")]
        let first_pid: u32 = first_lines[0].parse().expect("first pid");

        // Submitting the restart must return immediately on the UI thread even
        // though the old process ignores SIGHUP and takes up to 2 s to tear down.
        let started = Instant::now();
        app.finish_panel_restart(panel_id);
        let submit_elapsed = started.elapsed();
        assert!(
            submit_elapsed < Duration::from_millis(100),
            "UI-thread restart submit should not block on teardown, took {submit_elapsed:?}"
        );
        assert_eq!(app.panel_restarts.in_flight_count(), 1);
        assert!(app.board.panel(panel_id).expect("panel").is_starting());

        // Rendering a frame while the restart is in flight must stay clean.
        let ctx = egui::Context::default();
        run_app_frame(&ctx, &mut app);

        app.settle_panel_restarts();
        assert_eq!(app.panel_restarts.in_flight_count(), 0);
        assert!(!app.board.panel(panel_id).expect("panel").is_starting());

        let lines = wait_for_line_count(&launches, 2, Duration::from_secs(5));
        assert_ne!(lines[0], lines[1], "replacement process should have a new pid");
        #[cfg(target_os = "linux")]
        {
            wait_for_process_exit(first_pid, Duration::from_secs(5));
            let second_pid: u32 = lines[1].parse().expect("second pid");
            end_board_programs(&mut app);
            wait_for_process_exit(second_pid, Duration::from_secs(5));
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = first_lines;
            end_board_programs(&mut app);
        }
    }

    #[test]
    fn duplicate_restart_request_while_in_flight_is_deduplicated() {
        let (temp, mut app) = test_app();
        let workspace = app.board.ensure_workspace();
        let launches = temp.path().join("dedup-launches.log");

        let panel_id = app
            .create_panel_with_options(
                PanelOptions {
                    kind: PanelKind::Command,
                    command: Some("/bin/sh".into()),
                    args: vec![
                        "-c".into(),
                        format!("echo $$ >> '{}'; exec sleep 60", launches.display()),
                    ],
                    cwd: Some(temp.path().to_path_buf()),
                    ..PanelOptions::default()
                },
                workspace,
            )
            .expect("panel");
        app.settle_panel_starts();
        let _ = wait_for_line_count(&launches, 1, Duration::from_secs(5));

        // Hold the coordination worker so the first restart remains in flight.
        let (release, released) = channel::<()>();
        app.browser_create_host.io.write(move || {
            let _ = released.recv();
        });

        app.finish_panel_restart(panel_id);
        assert_eq!(app.panel_restarts.in_flight_count(), 1);

        // Both a direct duplicate and a queued duplicate must be ignored.
        app.finish_panel_restart(panel_id);
        app.queue_panel_restart(panel_id);
        assert!(app.panels_to_restart.is_empty());
        assert_eq!(app.panel_restarts.in_flight_count(), 1);

        release.send(()).expect("release worker");
        app.settle_panel_restarts();
        assert_eq!(app.panel_restarts.in_flight_count(), 0);

        let lines = wait_for_line_count(&launches, 2, Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(50));
        let final_text = std::fs::read_to_string(&launches).expect("launches");
        assert_eq!(
            final_text.lines().count(),
            2,
            "deduplicated restart must spawn only one replacement (got {lines:?})"
        );

        end_board_programs(&mut app);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn closing_panel_while_restart_in_flight_cancels_cleanly_without_leaking_processes() {
        let (temp, mut app) = test_app();
        let workspace = app.board.ensure_workspace();
        let pid_file = temp.path().join("close-during-restart.pid");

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
            .expect("panel");
        app.settle_panel_starts();
        let first_pid: u32 = wait_for_line_count(&pid_file, 1, Duration::from_secs(5))[0]
            .parse()
            .expect("first pid");
        assert!(process_is_alive(first_pid));

        // Hold the worker so we close while the restart is queued.
        let (release, released) = channel::<()>();
        app.browser_create_host.io.write(move || {
            let _ = released.recv();
        });

        app.finish_panel_restart(panel_id);
        assert_eq!(app.panel_restarts.in_flight_count(), 1);

        app.close_panel(panel_id);
        assert_eq!(app.panel_restarts.in_flight_count(), 0);
        assert!(app.board.panel(panel_id).is_none());

        release.send(()).expect("release worker");
        app.settle_panel_restarts();

        // The old process must be terminated on the worker and no replacement spawned.
        wait_for_process_exit(first_pid, Duration::from_secs(5));
        let lines = std::fs::read_to_string(&pid_file).expect("pid file");
        assert_eq!(lines.lines().count(), 1, "cancelled restart must not spawn replacement");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn replacing_board_after_worker_restart_spawn_terminates_orphaned_process() {
        let (temp, mut app) = test_app();
        let workspace = app.board.ensure_workspace();
        let pid_file = temp.path().join("replace-during-restart.pid");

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
            .expect("panel");
        app.settle_panel_starts();
        let first_pid: u32 = wait_for_line_count(&pid_file, 1, Duration::from_secs(5))[0]
            .parse()
            .expect("first pid");

        app.finish_panel_restart(panel_id);

        // Wait until the worker spawned the replacement while its `PanelRestart`
        // is still sitting unapplied in HostIo's queue.
        let pids = wait_for_line_count(&pid_file, 2, Duration::from_secs(5));
        let second_pid: u32 = pids[1].parse().expect("second pid");
        assert!(process_is_alive(second_pid));

        // Replace the board before `apply_browser_host_io` delivers `PanelRestart`.
        app.activate_ephemeral_session(&RuntimeState::default());
        assert_eq!(app.panel_restarts.in_flight_count(), 0);
        app.settle_panel_restarts();

        wait_for_process_exit(first_pid, Duration::from_secs(5));
        wait_for_process_exit(second_pid, Duration::from_secs(5));
    }

    #[test]
    fn restart_preserves_identity_cwd_session_binding_and_buffered_input() {
        let (temp, mut app) = test_app();
        let workspace = app.board.ensure_workspace();
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        let output = temp.path().join("preserved.txt");
        let session_id = "00000000-0000-0000-0000-000000000424";

        let panel_id = app
            .create_panel_with_options(
                PanelOptions {
                    name: Some("Agent".into()),
                    kind: PanelKind::Codex,
                    command: Some("/bin/sh".into()),
                    args: vec![
                        "-c".into(),
                        format!(
                            "IFS= read -r line && printf '%s|%s|%s\\n' \"$PWD\" \"$HORIZON_BROWSER_ACTOR\" \"$line\" > '{}'",
                            output.display()
                        ),
                    ],
                    cwd: Some(repo.clone()),
                    resume: PanelResume::Session {
                        session_id: session_id.into(),
                    },
                    session_binding: Some(AgentSessionBinding::new(
                        PanelKind::Codex,
                        session_id.into(),
                        Some(repo.display().to_string()),
                        None,
                        Some(1),
                    )),
                    ..PanelOptions::default()
                },
                workspace,
            )
            .expect("panel");
        app.settle_panel_starts();
        let local_id = app.board.panel(panel_id).expect("panel").local_id.clone();

        // Hold the worker so we can type into the panel while restarting.
        let (release, released) = channel::<()>();
        app.browser_create_host.io.write(move || {
            let _ = released.recv();
        });

        app.finish_panel_restart(panel_id);
        assert!(app.board.panel(panel_id).expect("panel").is_starting());
        app.board
            .panel_mut(panel_id)
            .expect("panel")
            .write_input(b"hello-after-restart\n");

        release.send(()).expect("release worker");
        app.settle_panel_restarts();

        let panel = app.board.panel(panel_id).expect("panel");
        assert!(!panel.is_starting());
        assert_eq!(panel.id, panel_id);
        assert_eq!(panel.local_id, local_id);
        assert_eq!(panel.session_id(), Some(session_id));
        assert_eq!(panel.launch_cwd.as_deref(), Some(repo.as_path()));

        let text = wait_for_file_text(&output, Duration::from_secs(5));
        let expected_cwd = std::fs::canonicalize(&repo).unwrap_or_else(|_| repo.clone());
        let expected_actor = horizon_core::browser_actor(&local_id);
        let parts: Vec<&str> = text.trim().split('|').collect();
        assert_eq!(parts.len(), 3, "unexpected output: {text:?}");
        assert_eq!(
            std::fs::canonicalize(parts[0]).unwrap_or_else(|_| parts[0].into()),
            expected_cwd
        );
        assert_eq!(parts[1], expected_actor);
        assert_eq!(parts[2], "hello-after-restart");

        end_board_programs(&mut app);
    }

    #[test]
    fn headless_tick_settles_async_panel_restart_and_invalidates_sync_catalog() {
        let (temp, mut app) = test_app();
        let workspace = app.board.ensure_workspace();
        let launches = temp.path().join("headless-restart.log");

        let panel_id = app
            .create_panel_with_options(
                PanelOptions {
                    kind: PanelKind::Command,
                    command: Some("/bin/sh".into()),
                    args: vec![
                        "-c".into(),
                        format!("echo $$ >> '{}'; exec sleep 60", launches.display()),
                    ],
                    cwd: Some(temp.path().to_path_buf()),
                    ..PanelOptions::default()
                },
                workspace,
            )
            .expect("panel");
        app.settle_panel_starts();
        let _ = wait_for_line_count(&launches, 1, Duration::from_secs(5));

        app.queue_panel_restart(panel_id);
        let ctx = egui::Context::default();
        let first_tick = app.step_headless_tick(&ctx);
        assert!(
            first_tick.active,
            "headless tick must stay active while an async panel restart is in flight"
        );

        let deadline = Instant::now() + Duration::from_secs(5);
        while app.panel_restarts.has_in_flight()
            || app.board.panel(panel_id).is_some_and(horizon_core::Panel::is_starting)
        {
            assert!(Instant::now() < deadline, "headless tick did not settle panel restart");
            let _ = app.step_headless_tick(&ctx);
            std::thread::sleep(Duration::from_millis(10));
        }

        let lines = wait_for_line_count(&launches, 2, Duration::from_secs(5));
        assert_ne!(lines[0], lines[1]);

        end_board_programs(&mut app);
    }

    #[test]
    fn rebind_while_restart_in_flight_supersedes_old_restart_and_resumes_new_session() {
        let (temp, mut app) = test_app();
        let workspace = app.board.ensure_workspace();
        let launches = temp.path().join("rebind-in-flight.log");
        let s_old = "00000000-0000-0000-0000-000000000601";
        let s_new = "00000000-0000-0000-0000-000000000602";

        let panel_id = app
            .create_panel_with_options(
                PanelOptions {
                    name: Some("Rebind Agent".into()),
                    kind: PanelKind::Codex,
                    command: Some("/bin/sh".into()),
                    args: vec![
                        "-c".into(),
                        format!(
                            "printf '%s|%s\\n' \"$$\" \"$*\" >> '{}'; exec sleep 60",
                            launches.display()
                        ),
                        "sh".into(),
                    ],
                    cwd: Some(temp.path().to_path_buf()),
                    resume: PanelResume::Session {
                        session_id: s_old.into(),
                    },
                    session_binding: Some(AgentSessionBinding::new(
                        PanelKind::Codex,
                        s_old.into(),
                        Some(temp.path().display().to_string()),
                        None,
                        Some(1),
                    )),
                    ..PanelOptions::default()
                },
                workspace,
            )
            .expect("panel");
        app.settle_panel_starts();
        let initial_lines = wait_for_line_count(&launches, 1, Duration::from_secs(5));
        assert!(
            initial_lines[0].contains(s_old),
            "initial launch should use s_old: {:?}",
            initial_lines[0]
        );
        #[cfg(target_os = "linux")]
        let initial_pid: u32 = initial_lines[0]
            .split('|')
            .next()
            .expect("initial pid")
            .parse()
            .expect("numeric pid");

        // Hold the coordination worker so the first restart remains in flight.
        let (release, released) = channel::<()>();
        app.browser_create_host.io.write(move || {
            let _ = released.recv();
        });

        app.finish_panel_restart(panel_id);
        assert_eq!(app.panel_restarts.in_flight_count(), 1);

        // Rebind to s_new while the old restart is still in flight.
        assert!(app.rebind_and_restart_panel_session(
            panel_id,
            AgentSessionBinding::new(
                PanelKind::Codex,
                s_new.into(),
                Some(temp.path().display().to_string()),
                None,
                Some(2),
            ),
        ));
        assert_eq!(app.panels_to_restart, vec![panel_id]);

        let ctx = egui::Context::default();
        app.apply_panel_transitions(&ctx);
        assert!(
            !app.attention.take_rebound_restart(panel_id),
            "rebound flag must be consumed"
        );
        assert_eq!(app.panel_restarts.in_flight_count(), 1);

        release.send(()).expect("release worker");
        app.settle_panel_restarts();
        assert_eq!(app.panel_restarts.in_flight_count(), 0);

        let lines = wait_for_line_count(&launches, 2, Duration::from_secs(5));
        assert_eq!(lines.len(), 2, "cancelled old restart must not spawn s_old again");
        assert!(
            lines[1].contains(s_new),
            "superseding restart should launch s_new, got {:?}",
            lines[1]
        );
        assert_eq!(app.board.panel(panel_id).expect("panel").session_id(), Some(s_new));
        assert!(!app.board.panel(panel_id).expect("panel").is_starting());

        #[cfg(target_os = "linux")]
        {
            wait_for_process_exit(initial_pid, Duration::from_secs(5));
            let new_pid: u32 = lines[1]
                .split('|')
                .next()
                .expect("new pid")
                .parse()
                .expect("numeric pid");
            end_board_programs(&mut app);
            wait_for_process_exit(new_pid, Duration::from_secs(5));
        }
        #[cfg(not(target_os = "linux"))]
        end_board_programs(&mut app);
    }
}
