use std::time::{Duration, Instant};

use horizon_core::ForcedBrowserShutdownStatus;

use super::HorizonApp;
use crate::loading_spinner;

const MAX_SHUTDOWN_WAIT: Duration = Duration::from_secs(10);
const FORCED_BROWSER_SHUTDOWN_WAIT: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BrowserShutdownOutcome {
    Pending,
    Complete,
    ForcedCleanupFailed,
}

const fn shutdown_ready_to_exit(complete: bool, timed_out: bool, browser: BrowserShutdownOutcome) -> bool {
    match browser {
        BrowserShutdownOutcome::Pending => false,
        BrowserShutdownOutcome::Complete => complete || timed_out,
        BrowserShutdownOutcome::ForcedCleanupFailed => timed_out,
    }
}

impl HorizonApp {
    /// Starts asynchronous panel shutdown. State is saved immediately, and
    /// background threads join terminal event loops and browser drivers.
    #[profiling::function]
    pub(in crate::app) fn begin_shutdown(&mut self) {
        self.machine_forwards.begin_stop();
        self.machine_watch.begin_stop();
        self.conversation_worker.shutdown();
        self.conversation_find_worker.shutdown();
        self.panel_render_caches.conversation_finds.clear();
        self.conversation_image_worker.shutdown();
        self.panel_render_caches.conversation_image_caches.clear();
        self.panel_starts.clear();
        self.panel_restarts.clear();
        #[cfg(target_os = "linux")]
        self.casting.stop_all();
        if self.shutdown_progress.is_some() {
            return;
        }

        let _ = self.drain_panel_output();
        self.flush_recent_folder_events();
        let _ = self.auto_save_runtime_state();
        self.abandon_device_reveals("Horizon is exiting");
        self.panel_render_caches.device_ui_state.clear();
        self.retire_browser_requests();
        let mut progress = self
            .pending_session_switch
            .take()
            .map(|pending| pending.shutdown_progress)
            .unwrap_or_else(|| {
                let horizon_root = self.session_store.home().root();
                let user_home = horizon_core::agent_work::user_home_for_horizon_root(horizon_root);
                self.board
                    .begin_async_shutdown_with_homes(Some(horizon_root), user_home.as_deref())
            });
        progress.restart_timeout_window();
        self.shutdown_progress = Some(progress);
    }

    #[profiling::function]
    pub(in crate::app) fn poll_shutdown_progress(&mut self) {
        if !self.finish_saved_session_deletion_for_shutdown() {
            return;
        }
        let Some(progress) = &self.shutdown_progress else {
            return;
        };
        let complete = progress.is_complete();
        #[cfg(target_os = "linux")]
        let complete = complete && self.casting.finished();
        let timed_out = progress.started_at().elapsed() > MAX_SHUTDOWN_WAIT;
        let mut browser_outcome = if progress.browser_shutdown_is_complete() {
            BrowserShutdownOutcome::Complete
        } else {
            BrowserShutdownOutcome::Pending
        };
        if timed_out && browser_outcome == BrowserShutdownOutcome::Pending {
            browser_outcome = match progress.force_browser_shutdown_in_background(FORCED_BROWSER_SHUTDOWN_WAIT) {
                ForcedBrowserShutdownStatus::NotStarted | ForcedBrowserShutdownStatus::Running => return,
                ForcedBrowserShutdownStatus::Succeeded => BrowserShutdownOutcome::Complete,
                ForcedBrowserShutdownStatus::Failed => BrowserShutdownOutcome::ForcedCleanupFailed,
            };
        }
        if !shutdown_ready_to_exit(complete, timed_out, browser_outcome) {
            return;
        }
        // Requests claimed and results queued are answered before the exit,
        // within a bound, so no agent waits for a request Horizon took.
        if self.browser_host_io_holds_exit() {
            return;
        }
        if self.session_saves_hold_exit() {
            return;
        }
        self.abandon_device_reveals("Horizon is exiting");
        #[cfg(target_os = "linux")]
        self.observed_keyboard_inputs.clear_native_transfer_files();
        self.exit_cleanup_complete = true;
        self.close_dir_picker_for_exit();
        self.flush_recent_folder_events();
        let _ = self.recent_folders.flush(Duration::from_secs(2));
        let _ = self.stories.shutdown();
        self.release_active_session_lease();
        if browser_outcome == BrowserShutdownOutcome::ForcedCleanupFailed {
            tracing::error!("forced browser cleanup failed; exiting after the bounded shutdown deadline");
            crate::plugin_install::exit_after_releasing_plugins(1);
        }
        crate::plugin_install::exit_after_releasing_plugins(0);
    }

    #[profiling::function]
    pub(in crate::app) fn render_shutdown_overlay(&self, ui: &mut egui::Ui) {
        let Some(progress) = &self.shutdown_progress else {
            return;
        };
        let completed = progress.panels_completed();
        let total = progress.panel_count();

        egui::CentralPanel::default().show(ui, |ui| {
            if self.saved_session_deletion_is_running() {
                loading_spinner::show_with_detail(
                    ui,
                    egui::Id::unique("shutdown_deletion"),
                    "Closing Horizon…",
                    "Finishing saved conversation deletion safely…",
                );
                ui.ctx().request_repaint_after(Duration::from_millis(100));
            } else if total > 0 {
                loading_spinner::show_with_detail(
                    ui,
                    egui::Id::unique("shutdown_spinner"),
                    "Closing Horizon\u{2026}",
                    &format!("{completed} / {total} panels shut down"),
                );
            } else {
                loading_spinner::show(
                    ui,
                    egui::Id::unique("shutdown_spinner"),
                    Some("Closing Horizon\u{2026}"),
                );
            }
        });
    }

    /// Synchronous fallback for the `on_exit` eframe callback.
    #[profiling::function]
    pub(in crate::app) fn run_exit_cleanup(&mut self) {
        if self.exit_cleanup_complete {
            return;
        }

        self.machine_forwards.stop_blocking();
        self.machine_watch.stop_blocking();

        #[cfg(target_os = "linux")]
        if !self.casting.stop_and_wait(MAX_SHUTDOWN_WAIT) {
            tracing::warn!("timed out waiting for casting teardown during exit cleanup");
        }

        self.wait_for_saved_session_deletion();
        #[cfg(target_os = "linux")]
        self.observed_keyboard_inputs.clear_native_transfer_files();
        self.retire_browser_requests();
        self.exit_cleanup_complete = true;
        // Outcomes that the flush applies can still change the board, so they
        // land before the saves below.
        self.flush_browser_host_io();
        let _ = self.drain_panel_output();
        let _ = self.auto_save_runtime_state();
        if let Some(progress) = self
            .pending_session_switch
            .take()
            .map(|pending| pending.shutdown_progress)
        {
            if !progress.wait_for_browser_shutdown(MAX_SHUTDOWN_WAIT) {
                tracing::warn!("failed to terminate every browser during session-switch exit cleanup");
            }
            if !progress.wait_for_completion(MAX_SHUTDOWN_WAIT) {
                tracing::warn!(
                    completed = progress.panels_completed(),
                    total = progress.panel_count(),
                    "timed out waiting for session-switch terminal shutdown during exit"
                );
            }
            let _ = self.board.apply_shutdown_reconciled_sessions(&progress);
        }
        let horizon_root = self.session_store.home().root().to_path_buf();
        let user_home = horizon_core::agent_work::user_home_for_horizon_root(&horizon_root);
        self.board
            .shutdown_terminal_panels_with_homes(Some(&horizon_root), user_home.as_deref());
        if let Some(progress) = &self.shutdown_progress {
            if !progress.wait_for_browser_shutdown(MAX_SHUTDOWN_WAIT) {
                tracing::warn!("failed to terminate every browser during asynchronous exit cleanup");
            }
            if !progress.wait_for_completion(MAX_SHUTDOWN_WAIT) {
                tracing::warn!(
                    completed = progress.panels_completed(),
                    total = progress.panel_count(),
                    "timed out waiting for asynchronous terminal shutdown during exit"
                );
            }
            let _ = self.board.apply_shutdown_reconciled_sessions(progress);
        }
        let _ = self.drain_panel_output();
        self.flush_recent_folder_events();
        let _ = self.auto_save_runtime_state();
        self.release_active_session_lease();
        let _ = self.recent_folders.flush(Duration::from_secs(2));
        let _ = self.stories.shutdown();
        self.flush_session_saves_for_exit();
    }

    /// Queues the last save once, then holds the exit on each frame until the session
    /// writer made every save durable, for at most [`MAX_SHUTDOWN_WAIT`]. The frames do
    /// not wait for the writer.
    fn session_saves_hold_exit(&mut self) -> bool {
        let deadline = if let Some(deadline) = self.exit_save_deadline {
            deadline
        } else {
            // Browser sessions publish their committed URL and agent panels
            // publish their reconciled live session before resolving teardown.
            // Persist that final state only after teardown has finished.
            if let Some(progress) = &self.shutdown_progress {
                let _ = self.board.apply_shutdown_reconciled_sessions(progress);
            }
            let _ = self.drain_panel_output();
            let _ = self.auto_save_runtime_state();
            self.release_active_session_lease();
            *self.exit_save_deadline.insert(Instant::now() + MAX_SHUTDOWN_WAIT)
        };
        self.named_secrets.poll();
        if !self.session_store.runtime_states_pending() && !self.named_secrets.is_busy() {
            if !self.session_store.flush_runtime_states(Duration::ZERO) {
                tracing::warn!("exiting with a session save that failed");
            }
            return false;
        }
        if Instant::now() < deadline {
            return true;
        }
        if self.named_secrets.is_busy() {
            tracing::warn!("exiting before the named secrets worker finished pending operations");
        }
        if self.session_store.runtime_states_pending() {
            tracing::warn!("exiting before the session writer saved the newest board");
        }
        false
    }

    /// The session writer saves on its own thread; the last saves land before the exit,
    /// within the shutdown limit. The exit that runs without further frames uses it.
    fn flush_session_saves_for_exit(&mut self) {
        if !self.named_secrets.wait_until_idle(Duration::from_secs(2)) {
            tracing::warn!("exiting before the named secrets worker finished pending operations");
        }
        if !self.session_store.flush_runtime_states(MAX_SHUTDOWN_WAIT) {
            tracing::warn!("exiting before the session writer saved the newest board");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{BrowserShutdownOutcome, shutdown_ready_to_exit};

    #[cfg(target_os = "linux")]
    #[test]
    fn explicit_exit_cleanup_removes_native_images_with_observers_still_alive() {
        let (_temp, mut app) = crate::app::test_support::test_app();
        let observer = app.observed_keyboard_inputs.clone();
        let files = observer
            .decode_native_transfer(
                observer.native_transfer_generation(),
                "image/png",
                include_bytes!("../../../../horizon-wayland/src/fixtures/image.png"),
            )
            .unwrap();
        let directory = files[0].parent().unwrap().to_path_buf();
        assert!(files[0].exists());
        app.run_exit_cleanup();
        assert!(!files[0].exists());
        assert!(!directory.exists());
        app.run_exit_cleanup();
    }

    #[test]
    fn timeout_never_bypasses_browser_teardown() {
        assert!(!shutdown_ready_to_exit(false, true, BrowserShutdownOutcome::Pending));
        assert!(!shutdown_ready_to_exit(true, false, BrowserShutdownOutcome::Pending));
        assert!(shutdown_ready_to_exit(false, true, BrowserShutdownOutcome::Complete));
        assert!(shutdown_ready_to_exit(true, false, BrowserShutdownOutcome::Complete));
    }

    #[test]
    fn failed_forced_cleanup_has_a_bounded_terminal_outcome() {
        assert!(!shutdown_ready_to_exit(
            false,
            false,
            BrowserShutdownOutcome::ForcedCleanupFailed
        ));
        assert!(shutdown_ready_to_exit(
            false,
            true,
            BrowserShutdownOutcome::ForcedCleanupFailed
        ));
    }

    #[cfg(unix)]
    mod session_saves {
        use std::time::{Duration, Instant};

        use horizon_core::{RuntimeState, StartupDecision};

        use crate::app::HorizonApp;
        use crate::app::test_support::{editor_workspace_state, test_app_with_startup, wait_for_pid_file};

        fn persistent_app() -> (tempfile::TempDir, HorizonApp, String, std::path::PathBuf) {
            let state = RuntimeState {
                workspaces: vec![editor_workspace_state("workspace", [0.0, 0.0])],
                ..RuntimeState::default()
            };
            let (temp, _ctx, mut app) = test_app_with_startup(StartupDecision::Ephemeral {
                runtime_state: Box::new(state.clone()),
            });
            let session = app.session_store.create_session_from_runtime(state).expect("session");
            app.activate_persistent_session(&session);
            app.root_viewport_stabilizer = None;
            crate::app::test_support::wait_for_session_saves(&app);
            (temp, app, session.session_id, session.runtime_state_path)
        }

        /// Calls the exit hook on each frame until it lets the exit go, and returns how long it held.
        fn frames_until_exit(app: &mut HorizonApp) -> Duration {
            let started = Instant::now();
            while app.session_saves_hold_exit() {
                assert!(started.elapsed() < Duration::from_secs(30), "the exit is never let go");
                std::thread::sleep(Duration::from_millis(5));
            }
            started.elapsed()
        }

        #[test]
        fn the_exit_queues_the_last_save_once_and_frames_do_not_wait_for_the_disk() {
            let (_temp, mut app, session_id, _) = persistent_app();
            // A named pipe at the session index holds the writer in the last save until the
            // test answers it.
            let index = app.session_store.home().session_index_path();
            let saved_index = std::fs::read_to_string(&index).unwrap();
            std::fs::remove_file(&index).unwrap();
            assert!(
                std::process::Command::new("mkfifo")
                    .arg(&index)
                    .status()
                    .unwrap()
                    .success()
            );
            let before = app.session_store.queued_runtime_state(&session_id);
            let started = Instant::now();
            assert!(app.session_saves_hold_exit(), "the exit waits for the last save");
            let last = app.session_store.queued_runtime_state(&session_id);
            assert!(last > before, "the first exit frame queues the last save");
            for _ in 0..20 {
                assert!(app.session_saves_hold_exit());
            }
            assert_eq!(
                app.session_store.queued_runtime_state(&session_id),
                last,
                "the last save is queued once"
            );
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "a frame never waits for the disk"
            );
            std::fs::write(&index, saved_index).unwrap();
            frames_until_exit(&mut app);
            assert!(
                app.session_store.flush_runtime_states(Duration::ZERO),
                "the last save is durable"
            );
        }

        #[test]
        fn the_exit_does_not_wait_for_a_last_save_that_fails() {
            let (_temp, mut app, _, runtime) = persistent_app();
            // A folder where the board goes refuses every save of the session.
            std::fs::remove_file(&runtime).unwrap();
            std::fs::create_dir(&runtime).unwrap();
            let held = frames_until_exit(&mut app);
            assert!(
                held < super::super::MAX_SHUTDOWN_WAIT / 2,
                "a failed save lets the exit go before the shutdown limit"
            );
            assert!(
                !app.session_store.flush_runtime_states(Duration::ZERO),
                "the save failed"
            );
        }

        #[cfg(unix)]
        fn write_fake_claude_script(
            script: &std::path::Path,
            pid_file: &std::path::Path,
            sessions_dir: &std::path::Path,
        ) {
            use std::os::unix::fs::PermissionsExt;

            std::fs::write(
                script,
                format!(
                    "#!/bin/sh\npid=$$\necho \"$pid\" > \"{}\"\nsleep 30 &\nchild=$!\ntrap 'rm -f \"{}/$pid.json\"; kill \"$child\" 2>/dev/null; exit 0' HUP TERM INT EXIT\nwait \"$child\"\n",
                    pid_file.display(),
                    sessions_dir.display()
                ),
            )
            .unwrap();
            std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        #[cfg(unix)]
        #[test]
        fn shutdown_reconciles_live_claude_session_before_persisting_final_runtime_state() {
            use horizon_core::{AgentSessionBinding, PanelKind, PanelOptions, PanelResume};

            for use_exit_cleanup in [false, true] {
                let (temp, mut app, _, runtime_path) = persistent_app();
                let repo = temp.path().join("repo");
                let sessions_dir = temp.path().join(".claude/sessions");
                std::fs::create_dir_all(&repo).unwrap();
                std::fs::create_dir_all(&sessions_dir).unwrap();

                let pid_file = temp.path().join("claude.pid");
                let script = temp.path().join("fake-claude.sh");
                write_fake_claude_script(&script, &pid_file, &sessions_dir);

                let s_old = "00000000-0000-0000-0000-000000000111";
                let s_new = "00000000-0000-0000-0000-000000000222";
                let ws_id = app.board.workspaces[0].id;
                let panel_id = app
                    .board
                    .create_panel(
                        PanelOptions {
                            name: Some("Claude".into()),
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
                    .unwrap();
                let local_id = app.board.panel(panel_id).unwrap().local_id.clone();

                let child_pid = wait_for_pid_file(&pid_file);
                std::fs::write(
                    sessions_dir.join(format!("{child_pid}.json")),
                    serde_json::json!({"pid": child_pid, "sessionId": s_new, "cwd": repo}).to_string(),
                )
                .unwrap();

                // Quit immediately without running AttentionWorker polling.
                if use_exit_cleanup {
                    app.run_exit_cleanup();
                } else {
                    let started = Instant::now();
                    app.begin_shutdown();
                    assert!(
                        started.elapsed() < Duration::from_secs(2),
                        "begin_shutdown must not block the UI thread"
                    );
                    let wait_deadline = Instant::now() + Duration::from_secs(10);
                    while !app.shutdown_progress.as_ref().unwrap().is_complete() {
                        assert!(Instant::now() < wait_deadline, "shutdown did not complete");
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    frames_until_exit(&mut app);
                }

                let persisted = RuntimeState::load(&runtime_path)
                    .expect("load runtime state")
                    .expect("saved runtime state");
                let saved_panel = persisted.workspaces[0]
                    .panels
                    .iter()
                    .find(|panel| panel.local_id == local_id)
                    .expect("saved claude panel");
                assert_eq!(saved_panel.stored_session_id(), Some(s_new));
                assert_eq!(
                    saved_panel.resume,
                    PanelResume::Session {
                        session_id: s_new.into(),
                    }
                );
            }
        }
    }

    #[cfg(unix)]
    const SIGNAL_CHILD_DIR_ENV: &str = "HORIZON_TEST_SIGNAL_CHILD_DIR";

    #[cfg(unix)]
    struct UnrelatedProcessGuard(std::process::Child);

    #[cfg(unix)]
    impl Drop for UnrelatedProcessGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[cfg(unix)]
    struct SignalChildGuard {
        child: Option<std::process::Child>,
        pid_file: std::path::PathBuf,
    }

    #[cfg(unix)]
    impl Drop for SignalChildGuard {
        fn drop(&mut self) {
            if let Some(mut child) = self.child.take()
                && child.try_wait().ok().flatten().is_none()
            {
                let _ = child.kill();
                let _ = child.wait();
            }
            if let Some(pids) = read_browser_tree_pids(&self.pid_file) {
                for pid in pids {
                    if pid_is_alive(pid) {
                        let _ = std::process::Command::new("/bin/kill")
                            .args(["-KILL", &pid.to_string()])
                            .stdout(std::process::Stdio::null())
                            .stderr(std::process::Stdio::null())
                            .status();
                    }
                }
            }
        }
    }

    #[cfg(unix)]
    fn pid_is_alive(pid: u32) -> bool {
        std::process::Command::new("/bin/kill")
            .args(["-0", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    #[cfg(unix)]
    fn write_stand_in_browser_script(dir: &std::path::Path, pid_file: &std::path::Path) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt as _;

        let tmp_pid_file = dir.join("browser-tree.pids.tmp");
        let script_path = dir.join("fake-browser.sh");
        let script = format!(
            "#!/bin/sh\n\
             sleep 60 &\n\
             child1=$!\n\
             sleep 60 &\n\
             child2=$!\n\
             printf '%s %s %s\\n' \"$$\" \"$child1\" \"$child2\" > \"{tmp}\"\n\
             mv \"{tmp}\" \"{out}\"\n\
             wait\n",
            tmp = tmp_pid_file.display(),
            out = pid_file.display(),
        );
        std::fs::write(&script_path, script).expect("write stand-in browser script");
        std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o700)).expect("chmod stand-in script");
        script_path
    }

    #[cfg(unix)]
    fn read_browser_tree_pids(pid_file: &std::path::Path) -> Option<Vec<u32>> {
        let contents = std::fs::read_to_string(pid_file).ok()?;
        let pids: Vec<u32> = contents
            .split_whitespace()
            .filter_map(|token| token.parse::<u32>().ok())
            .collect();
        (pids.len() == 3).then_some(pids)
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "helper process of the SIGTERM and SIGKILL regression tests"]
    fn signal_cleanup_child_process() {
        use std::path::PathBuf;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::Duration;

        use horizon_core::browser::BrowserConfig;
        use horizon_core::{PanelKind, PanelOptions};

        use crate::native_app::signal::TerminationSignalWatcher;

        let Some(child_dir) = std::env::var_os(SIGNAL_CHILD_DIR_ENV).map(PathBuf::from) else {
            return;
        };

        let (_temp, mut app) = crate::app::test_support::test_app();
        let pid_file = child_dir.join("browser-tree.pids");
        let script_path = write_stand_in_browser_script(&child_dir, &pid_file);

        let workspace_id = app.board.create_workspace("Test");
        let browser_config = BrowserConfig {
            command: Some(script_path.to_string_lossy().into_owned()),
            profile_root: Some(child_dir.join("browser-profiles")),
            ..BrowserConfig::default()
        };
        let options = PanelOptions {
            name: Some("Stand-in Browser".to_string()),
            kind: PanelKind::Browser,
            browser_config: Some(browser_config),
            ..PanelOptions::default()
        };
        app.board
            .create_panel(options, workspace_id)
            .expect("create stand-in browser panel");

        let shutdown_requested = Arc::new(AtomicBool::new(false));
        let (wake_tx, wake_rx) = std::sync::mpsc::sync_channel(1);
        let _watcher = TerminationSignalWatcher::start(Arc::clone(&shutdown_requested), move || {
            let _ = wake_tx.send(());
        })
        .expect("install desktop termination signal watcher");

        let ready_tmp = child_dir.join("ready.tmp");
        let ready_file = child_dir.join("ready");
        std::fs::write(&ready_tmp, b"ready\n").expect("write child ready file");
        std::fs::rename(&ready_tmp, &ready_file).expect("publish child ready file");

        wake_rx
            .recv_timeout(Duration::from_secs(20))
            .expect("signal watcher should wake child on SIGTERM");
        assert!(shutdown_requested.load(Ordering::Acquire));

        app.run_exit_cleanup();
    }

    #[cfg(unix)]
    struct SignalTestHarness {
        child_guard: SignalChildGuard,
        unrelated: UnrelatedProcessGuard,
        _temp: tempfile::TempDir,
        child_pid: u32,
        tree_pids: Vec<u32>,
    }

    #[cfg(unix)]
    fn spawn_signal_test_harness() -> SignalTestHarness {
        use std::os::unix::process::CommandExt as _;
        use std::process::{Command, Stdio};
        use std::time::{Duration, Instant};

        let temp = tempfile::tempdir().expect("create temp dir for signal child");
        let pid_file = temp.path().join("browser-tree.pids");
        let ready_file = temp.path().join("ready");

        let mut unrelated_cmd = Command::new("/bin/sh");
        unrelated_cmd
            .args(["-c", "exec sleep 60"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0);
        let unrelated = UnrelatedProcessGuard(unrelated_cmd.spawn().expect("spawn unrelated process"));
        let unrelated_pid = unrelated.0.id();
        assert!(pid_is_alive(unrelated_pid), "unrelated process should be alive");

        let current_exe = std::env::current_exe().expect("locate current test executable");
        let child = Command::new(current_exe)
            .args([
                "--exact",
                "app::lifecycle::shutdown::tests::signal_cleanup_child_process",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(SIGNAL_CHILD_DIR_ENV, temp.path())
            .spawn()
            .expect("spawn signal cleanup child test process");
        let child_pid = child.id();
        let mut child_guard = SignalChildGuard {
            child: Some(child),
            pid_file: pid_file.clone(),
        };

        let ready_deadline = Instant::now() + Duration::from_secs(20);
        let tree_pids = loop {
            if let Some(status) = child_guard
                .child
                .as_mut()
                .expect("child handle")
                .try_wait()
                .expect("poll signal child")
            {
                child_guard.child = None;
                panic!("signal child process exited before ready with status {status}");
            }
            if ready_file.is_file()
                && let Some(pids) = read_browser_tree_pids(&pid_file)
            {
                break pids;
            }
            assert!(
                Instant::now() < ready_deadline,
                "timed out waiting for child ready file and stand-in browser PID file"
            );
            std::thread::sleep(Duration::from_millis(20));
        };

        for &pid in &tree_pids {
            assert!(pid_is_alive(pid), "stand-in browser tree PID {pid} should be alive");
        }

        SignalTestHarness {
            child_guard,
            unrelated,
            _temp: temp,
            child_pid,
            tree_pids,
        }
    }

    #[cfg(unix)]
    fn wait_for_signal_child_exit(
        child_guard: &mut SignalChildGuard,
        child_pid: u32,
        signal_name: &str,
    ) -> std::process::ExitStatus {
        use std::time::{Duration, Instant};

        let exit_deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(status) = child_guard
                .child
                .as_mut()
                .expect("child handle")
                .try_wait()
                .expect("poll signal child exit")
            {
                child_guard.child = None;
                return status;
            }
            assert!(
                Instant::now() < exit_deadline,
                "timed out waiting for signal child process {child_pid} to exit after {signal_name}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(unix)]
    #[test]
    fn sigterm_triggers_desktop_exit_cleanup_and_reaps_browser_process_tree() {
        use std::process::Command;
        use std::time::{Duration, Instant};

        let mut harness = spawn_signal_test_harness();
        let unrelated_pid = harness.unrelated.0.id();

        let kill_status = Command::new("/bin/kill")
            .args(["-TERM", &harness.child_pid.to_string()])
            .status()
            .expect("send SIGTERM to signal child process");
        assert!(kill_status.success(), "kill -TERM should succeed");

        let exit_status = wait_for_signal_child_exit(&mut harness.child_guard, harness.child_pid, "SIGTERM");
        assert!(
            exit_status.success(),
            "signal child process should exit cleanly after SIGTERM, got {exit_status}"
        );

        let reap_deadline = Instant::now() + Duration::from_secs(5);
        while harness.tree_pids.iter().any(|&pid| pid_is_alive(pid)) && Instant::now() < reap_deadline {
            std::thread::sleep(Duration::from_millis(25));
        }
        for &pid in &harness.tree_pids {
            assert!(
                !pid_is_alive(pid),
                "stand-in browser tree PID {pid} survived desktop SIGTERM exit cleanup"
            );
        }
        assert!(
            pid_is_alive(unrelated_pid),
            "unrelated process {unrelated_pid} must not be terminated by browser cleanup"
        );
    }

    #[cfg(unix)]
    #[test]
    fn sigkill_of_the_process_leaves_no_browser_process_tree() {
        use std::os::unix::process::ExitStatusExt as _;
        use std::process::Command;
        use std::time::{Duration, Instant};

        let mut harness = spawn_signal_test_harness();
        let unrelated_pid = harness.unrelated.0.id();

        let kill_status = Command::new("/bin/kill")
            .args(["-KILL", &harness.child_pid.to_string()])
            .status()
            .expect("send SIGKILL to signal child process");
        assert!(kill_status.success(), "kill -KILL should succeed");

        let exit_status = wait_for_signal_child_exit(&mut harness.child_guard, harness.child_pid, "SIGKILL");
        // The child ran no exit cleanup: only the watchdog of the browser process group can stop the tree.
        assert_eq!(
            exit_status.signal(),
            Some(9),
            "signal child process should end by SIGKILL, got {exit_status}"
        );

        let reap_deadline = Instant::now() + Duration::from_secs(5);
        while harness.tree_pids.iter().any(|&pid| pid_is_alive(pid)) && Instant::now() < reap_deadline {
            std::thread::sleep(Duration::from_millis(25));
        }
        for &pid in &harness.tree_pids {
            assert!(
                !pid_is_alive(pid),
                "stand-in browser tree PID {pid} survived desktop SIGKILL"
            );
        }
        assert!(
            pid_is_alive(unrelated_pid),
            "unrelated process {unrelated_pid} must not be terminated by browser cleanup"
        );
    }
}
