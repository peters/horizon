use crate::agent_work::valid_observed_session_id;
use crate::error::{Error, Result};
use crate::runtime_state::{AgentSessionBinding, claude_session_transcript_exists};
use crate::ssh::SshConnectionStatus;
use crate::terminal::{Terminal, TerminalSpawnOptions};

use super::spawn::{
    AgentLaunchContext, current_unix_millis, kitty_keyboard_for_kind, prepare_terminal_env_and_replay,
    resolve_launch_command, scrollback_limit_for_kind,
};
use super::{DEFAULT_CELL_HEIGHT, DEFAULT_CELL_WIDTH, Panel, PanelContent, PanelKind, PanelResume};

impl Panel {
    /// The working directory of this panel on this computer, or `None` for
    /// remote panels and synced mirrors.
    #[must_use]
    pub fn local_working_directory(&self) -> Option<&std::path::Path> {
        if !super::panel_runs_a_local_process(self.kind) || self.terminal().is_some_and(Terminal::is_synced_mirror) {
            return None;
        }
        self.launch_cwd.as_deref()
    }

    pub(crate) fn work_owner_token(&self) -> Option<&str> {
        self.terminal()
            .and_then(|terminal| terminal.work_owner.as_deref())
            .map(crate::agent_work::WorkOwner::token)
    }

    /// Whether this is a Claude panel of this computer that Horizon started without its hooks: the integration is off,
    /// or the panel has an own command that Horizon cannot extend. Unknown for the panel of another home, so `false`.
    #[must_use]
    pub fn is_claude_without_hooks(&self) -> bool {
        self.kind == PanelKind::Claude
            && self
                .terminal()
                .is_some_and(|terminal| !terminal.is_synced_mirror() && terminal.work_owner.is_none())
    }

    pub(crate) fn live_claude_probe(&self) -> Option<crate::runtime_state::LiveClaudePanelProbe> {
        if self.kind != PanelKind::Claude || self.child_exited() {
            return None;
        }
        let process = self.terminal()?.live_process()?;
        Some(crate::runtime_state::LiveClaudePanelProbe {
            local_id: self.local_id.clone(),
            process,
            expected_cwd: self.launch_cwd.clone(),
        })
    }

    pub(crate) fn watched_agent_panel(&self) -> Option<crate::agent_work::WatchedAgentPanel> {
        if !self.kind.is_agent() || self.child_exited() {
            return None;
        }
        Some(crate::agent_work::WatchedAgentPanel {
            panel_id: self.id,
            local_id: self.local_id.clone(),
            kind: self.kind,
            work_owner_token: self.work_owner_token().map(str::to_owned),
            claude_probe: self.live_claude_probe(),
        })
    }

    pub(crate) fn needs_restart_session_sync(&self) -> bool {
        self.kind.supports_session_binding() && (!self.child_exited() || self.work_owner_token().is_some())
    }

    pub(crate) fn restart_watched_agent_panel(&self) -> Option<crate::agent_work::WatchedAgentPanel> {
        if !self.needs_restart_session_sync() {
            return None;
        }
        Some(crate::agent_work::WatchedAgentPanel {
            panel_id: self.id,
            local_id: self.local_id.clone(),
            kind: self.kind,
            work_owner_token: self.work_owner_token().map(str::to_owned),
            claude_probe: self.live_claude_probe(),
        })
    }

    pub(crate) fn observed_work_session_from_store(&self) -> Option<(String, i64)> {
        if self.child_exited() || !self.kind.supports_session_binding() {
            return None;
        }
        self.terminal()
            .and_then(|terminal| terminal.work_owner.as_deref())
            .and_then(crate::agent_work::WorkOwner::observed_session)
    }

    pub(crate) fn apply_observed_work_session(&mut self, session_id: &str, updated_at_millis: i64) -> bool {
        if self.child_exited() {
            return false;
        }
        self.apply_reconciled_session_binding(session_id, updated_at_millis)
    }

    pub(crate) fn apply_reconciled_session_binding(&mut self, session_id: &str, updated_at_millis: i64) -> bool {
        if !self.kind.supports_session_binding()
            || !valid_observed_session_id(self.kind, session_id)
            || crate::runtime_state::saved_session_deletion_pending(self.kind, session_id)
        {
            return false;
        }
        let resume_changed = if let PanelResume::Session { session_id: current } = &mut self.resume {
            if current == session_id {
                false
            } else {
                session_id.clone_into(current);
                true
            }
        } else {
            false
        };
        if self
            .session_binding
            .as_ref()
            .is_some_and(|binding| binding.kind == self.kind && binding.session_id == session_id)
        {
            return resume_changed;
        }
        let cwd = self.launch_cwd.as_ref().map(|path| path.display().to_string());
        self.session_binding = Some(AgentSessionBinding::new(
            self.kind,
            session_id.to_owned(),
            cwd,
            None,
            Some(updated_at_millis),
        ));
        true
    }

    /// Restart panel content while keeping the same identity and layout.
    /// Terminal agent panels resume their existing session. Browser panels
    /// only schedule an asynchronous relaunch; `Ok(())` confirms that the
    /// request was accepted, while launch failures arrive through Browser
    /// status/events.
    ///
    /// # Errors
    ///
    /// Returns an error if a terminal cannot be spawned or a retired remote
    /// task is requested. Continuation also refuses stale authorization,
    /// unverifiable saved history or launch ownership, and incomplete shutdown
    /// of the previous process.
    pub fn restart(&mut self) -> Result<()> {
        self.restart_inner(true)
    }

    pub(crate) fn restart_inner(&mut self, sync_from_store: bool) -> Result<()> {
        if self.remote_workspace.is_some() {
            return Err(Error::State(
                "Remote development has been removed. Restart cannot run this retired task locally.".into(),
            ));
        }
        if let PanelContent::Browser(browser) = &mut self.content {
            browser.relaunch();
            return Ok(());
        }
        if sync_from_store && let Some((session_id, updated_at)) = self.observed_work_session_from_store() {
            let _ = self.apply_observed_work_session(&session_id, updated_at);
        }

        let work_brief = self.requested_work_brief()?;
        let Some(terminal) = self.content.terminal_mut() else {
            return Ok(());
        };
        let rows = terminal.rows();
        let cols = terminal.cols();
        self.starting = false;

        if let Some(failure) = self.working_directory_failure() {
            self.show_working_directory_failure(&failure)?;
            return Ok(());
        }

        // A pre-assigned Claude binding may not have a transcript yet (panel
        // never received a message); resuming it would fail, so relaunch
        // fresh under the same session id instead.
        let should_resume = self.kind.supports_session_binding()
            && self.session_binding.as_ref().is_some_and(|binding| {
                self.kind != PanelKind::Claude || claude_session_transcript_exists(&binding.session_id)
            });
        let (program, mut launch_args) = resolve_launch_command(
            self.launch_command.clone(),
            self.launch_args.clone(),
            self.ssh_connection.clone(),
            self.kind,
            AgentLaunchContext {
                resume: &self.resume,
                session_binding: self.session_binding.as_ref(),
                should_resume_binding: should_resume,
                is_restore: true,
            },
        );

        if self.kind.is_agent() {
            tracing::info!(
                panel_id = self.id.0,
                kind = ?self.kind,
                resume = ?self.resume,
                session_id = self.session_binding.as_ref().map(|b| b.session_id.as_str()),
                should_resume,
                cwd = self.launch_cwd.as_ref().map(|p| p.display().to_string()).as_deref(),
                cmd = %format!("{program} {}", launch_args.join(" ")),
                "restarting agent panel"
            );
        }

        if work_brief.is_some() && !should_resume {
            return Err(Error::State("The saved conversation is no longer available.".into()));
        }
        let mut replay_bytes = Vec::new();
        let mut env = prepare_terminal_env_and_replay(
            self.kind,
            &self.local_id,
            self.launch_command.is_none(),
            self.ssh_connection.as_ref(),
            self.machine.as_deref(),
            &mut replay_bytes,
        );
        let owned = self.preflight_restart_work(&program, &launch_args, &env, work_brief.as_deref())?;
        // Refuse unusable continuation targets while the existing terminal is
        // still available. Register the replacement owner only after teardown.
        super::work_resume::shutdown_for_restart(
            self.terminal_mut()
                .ok_or_else(|| Error::State("No terminal to restart".into()))?,
            work_brief.is_some(),
        )?;
        let work = self.prepare_restart_work(owned.as_deref(), &mut launch_args, &mut env, work_brief.as_deref())?;
        self.content = PanelContent::Terminal(Terminal::spawn(TerminalSpawnOptions {
            program,
            args: launch_args,
            cwd: self.launch_cwd.clone(),
            rows,
            cols,
            cell_width: DEFAULT_CELL_WIDTH,
            cell_height: DEFAULT_CELL_HEIGHT,
            scrollback_limit: scrollback_limit_for_kind(self.kind),
            window_id: self.id.0,
            replay_bytes,
            env,
            kitty_keyboard: kitty_keyboard_for_kind(self.kind),
        })?);

        if let Some(terminal) = self.terminal_mut() {
            terminal.work_owner = work.owner;
            terminal.work_continuation = work.state;
        }
        self.launched_at_millis = current_unix_millis();
        self.reset_ssh_tracking();
        self.ssh_status = if self.kind == PanelKind::Ssh {
            Some(SshConnectionStatus::Connecting)
        } else {
            None
        };
        tracing::info!("restarted panel '{}' (id={})", self.title, self.id.0);
        Ok(())
    }

    /// Ends the program of this panel and the processes that it started, with
    /// the bounded `SIGTERM` and `SIGKILL` steps of a terminal close.
    ///
    /// This waits up to those bounds, so callers on the UI thread must not
    /// call it; use [`Self::request_shutdown`] on the UI thread instead.
    pub fn end_program(&mut self) {
        match &mut self.content {
            PanelContent::Terminal(terminal) => terminal.end_program(&self.title),
            PanelContent::Device(_) | PanelContent::SyncPlaceholder(_) => {}
            PanelContent::Browser(browser) => {
                let _ = browser.shutdown_with_timeout(std::time::Duration::from_secs(2));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::agent_work::{
        ForeignSession, HookInput, SuspendRecord, TranscriptSnapshot, TurnLedger, TurnState, WorkOwner, WorkStore,
        codex_session_is_interactive,
    };
    use crate::{Board, PanelId, PanelOptions, WorkspaceId};

    fn spawn_claude_panel(board: &mut Board, workspace: WorkspaceId, cwd: &Path, session_id: &str) -> PanelId {
        board
            .create_panel(
                PanelOptions {
                    kind: PanelKind::Claude,
                    command: Some("sleep".into()),
                    args: vec!["30".into()],
                    cwd: Some(cwd.to_path_buf()),
                    resume: PanelResume::Session {
                        session_id: session_id.into(),
                    },
                    session_binding: Some(AgentSessionBinding::new(
                        PanelKind::Claude,
                        session_id.into(),
                        Some(cwd.display().to_string()),
                        Some("old label".into()),
                        Some(1),
                    )),
                    ..PanelOptions::default()
                },
                workspace,
            )
            .expect("claude panel")
    }

    fn apply_clear_start(store: &WorkStore, local_id: &str, cwd: &Path, session_id: &str, at: i64) -> TurnLedger {
        let transcript = cwd.join(format!("{session_id}.jsonl"));
        std::fs::write(&transcript, "{}\n").expect("transcript");
        let input: HookInput = serde_json::from_value(serde_json::json!({
            "session_id": session_id,
            "hook_event_name": "SessionStart",
            "source": "clear",
            "cwd": cwd,
            "transcript_path": transcript,
        }))
        .expect("input");
        store
            .apply_hook(local_id, PanelKind::Claude, "owner-1", &input, at)
            .expect("clear hook");
        store.read(local_id).expect("healthy").expect("record").ledger
    }

    #[test]
    fn observed_work_session_updates_binding_only_for_matching_live_owner_and_unique_session() {
        let temp = tempfile::tempdir().expect("fixture");
        let store = WorkStore::new(temp.path());
        let mut board = Board::new();
        let workspace = board.create_workspace("alpha");
        let first = spawn_claude_panel(&mut board, workspace, temp.path(), "s1");
        let second = spawn_claude_panel(&mut board, workspace, temp.path(), "occupied");

        let local_id = board.panel(first).expect("panel").local_id.clone();
        store
            .register_owner(&local_id, PanelKind::Claude, "owner-1", Some("s1"), temp.path())
            .expect("register");
        assert!(board.panel(first).expect("panel").is_claude_without_hooks());
        board
            .panel_mut(first)
            .expect("panel")
            .terminal_mut()
            .expect("terminal")
            .work_owner = Some(WorkOwner::for_test(store.clone(), &local_id, "owner-1"));
        assert!(!board.panel(first).expect("panel").is_claude_without_hooks());

        let ledger = apply_clear_start(&store, &local_id, temp.path(), "s2", 20);
        assert!(!board.sync_observed_work_session(first, "wrong-owner", &ledger));
        assert_eq!(board.panel(first).expect("panel").session_id(), Some("s1"));

        let mut occupied = ledger.clone();
        occupied.session_id = "occupied".into();
        assert!(!board.sync_observed_work_session(first, "owner-1", &occupied));
        assert_eq!(board.panel(second).expect("panel").session_id(), Some("occupied"));

        assert!(board.sync_observed_work_session(first, "owner-1", &ledger));
        assert!(!board.sync_observed_work_session(first, "owner-1", &ledger));
        let updated = board.panel(first).expect("panel");
        assert_eq!(updated.session_id(), Some("s2"));
        assert_eq!(
            updated.resume,
            PanelResume::Session {
                session_id: "s2".into()
            }
        );
        assert_eq!(updated.session_binding.as_ref().and_then(|b| b.label.as_deref()), None);

        let _ = apply_clear_start(&store, &local_id, temp.path(), "s3", 30);
        let (observed_id, observed_at) = board
            .panel(first)
            .expect("panel")
            .observed_work_session_from_store()
            .expect("observed from store");
        assert_eq!((observed_id.as_str(), observed_at), ("s3", 30));
        board.shutdown_terminal_panels();
    }

    #[cfg(unix)]
    fn write_executable_script(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;

        std::fs::write(path, body).expect("write script");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("chmod script");
    }

    #[cfg(unix)]
    fn spawn_script_claude_panel(
        board: &mut Board,
        workspace: WorkspaceId,
        script: &Path,
        cwd: &Path,
        session_id: &str,
    ) -> PanelId {
        board
            .create_panel(
                PanelOptions {
                    kind: PanelKind::Claude,
                    command: Some(script.display().to_string()),
                    cwd: Some(cwd.to_path_buf()),
                    resume: PanelResume::Session {
                        session_id: session_id.into(),
                    },
                    session_binding: Some(AgentSessionBinding::new(
                        PanelKind::Claude,
                        session_id.into(),
                        Some(cwd.display().to_string()),
                        None,
                        Some(1),
                    )),
                    ..PanelOptions::default()
                },
                workspace,
            )
            .expect("claude panel")
    }

    #[cfg(unix)]
    #[test]
    fn live_claude_registry_reconciles_clear_resume_and_compact_without_hooks_and_enforces_uniqueness() {
        use std::time::{Duration, Instant};

        let temp = tempfile::tempdir().expect("fixture");
        let home = temp.path().join("home");
        let sessions_dir = home.join(".claude/sessions");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&sessions_dir).expect("sessions dir");
        std::fs::create_dir_all(&repo).expect("repo dir");

        let pid_file = temp.path().join("descendant.pid");
        let wrapper_script = temp.path().join("wrapper.sh");
        write_executable_script(
            &wrapper_script,
            &format!(
                "#!/bin/sh\nsh -c 'echo $$ > \"{}\"; exec sleep 30'\n",
                pid_file.display()
            ),
        );
        let idle_script = temp.path().join("idle.sh");
        write_executable_script(&idle_script, "#!/bin/sh\nexec sleep 30\n");

        let s_initial = "00000000-0000-0000-0000-000000000001";
        let s_clear = "00000000-0000-0000-0000-000000000002";
        let s_resumed = "00000000-0000-0000-0000-000000000003";
        let s_compact = "00000000-0000-0000-0000-000000000004";
        let s_occupied = "00000000-0000-0000-0000-000000000005";
        let s_foreign = "00000000-0000-0000-0000-000000000006";

        let store = WorkStore::new(&home.join(".horizon"));
        let mut board = Board::new();
        let workspace = board.create_workspace("alpha");
        let first = spawn_script_claude_panel(&mut board, workspace, &wrapper_script, &repo, s_initial);
        let second = spawn_script_claude_panel(&mut board, workspace, &idle_script, &repo, s_occupied);

        let local_id = board.panel(first).expect("panel").local_id.clone();
        store
            .register_owner(&local_id, PanelKind::Claude, "owner-1", Some(s_initial), &repo)
            .expect("register");
        board
            .panel_mut(first)
            .expect("panel")
            .terminal_mut()
            .expect("terminal")
            .work_owner = Some(WorkOwner::for_test(store.clone(), &local_id, "owner-1"));

        let deadline = Instant::now() + Duration::from_secs(5);
        while !pid_file.is_file() {
            assert!(Instant::now() < deadline, "wrapper child did not write pid");
            std::thread::sleep(Duration::from_millis(10));
        }
        let child_pid: u32 = std::fs::read_to_string(&pid_file)
            .expect("pid file")
            .trim()
            .parse()
            .expect("valid pid");
        let child_entry = sessions_dir.join(format!("{child_pid}.json"));

        for expected_sid in [s_clear, s_resumed, s_compact] {
            std::fs::write(
                &child_entry,
                serde_json::json!({"pid": child_pid, "sessionId": expected_sid, "cwd": repo}).to_string(),
            )
            .expect("write live entry");
            let watched = board.watched_agent_panels();
            let poll = crate::agent_work::poll_watched_agent_panels(&store, Some(&home), &watched);
            assert!(board.apply_polled_agent_sessions(&poll.sessions, &poll.foreign_claude_sessions));
            let panel = board.panel(first).expect("panel");
            assert_eq!(panel.session_id(), Some(expected_sid));
            assert_eq!(
                panel.resume,
                PanelResume::Session {
                    session_id: expected_sid.into(),
                }
            );
            assert_eq!(
                store
                    .read_report(&local_id)
                    .expect("report")
                    .expect("record")
                    .ledger
                    .session_id,
                expected_sid
            );
        }

        // Duplicate-panel guard: cannot rebind Panel 1 onto Panel 2's session.
        std::fs::write(
            &child_entry,
            serde_json::json!({"pid": child_pid, "sessionId": s_occupied, "cwd": repo}).to_string(),
        )
        .expect("occupied entry");
        let poll = crate::agent_work::poll_watched_agent_panels(&store, Some(&home), &board.watched_agent_panels());
        assert!(!board.apply_polled_agent_sessions(&poll.sessions, &poll.foreign_claude_sessions));
        assert_eq!(board.panel(first).expect("panel").session_id(), Some(s_compact));
        assert_eq!(board.panel(second).expect("panel").session_id(), Some(s_occupied));

        // Foreign live PID guard: cannot attach to a session owned by an outside live process.
        let foreign_pid = std::process::id();
        std::fs::write(
            sessions_dir.join(format!("{foreign_pid}.json")),
            serde_json::json!({"pid": foreign_pid, "sessionId": s_foreign, "cwd": repo}).to_string(),
        )
        .expect("foreign entry");
        let _ = apply_clear_start(&store, &local_id, &repo, s_foreign, 900);
        std::fs::remove_file(&child_entry).expect("remove child entry");
        let poll = crate::agent_work::poll_watched_agent_panels(&store, Some(&home), &board.watched_agent_panels());
        assert!(poll.foreign_claude_sessions.contains(s_foreign));
        assert!(!board.apply_polled_agent_sessions(&poll.sessions, &poll.foreign_claude_sessions));
        assert_eq!(board.panel(first).expect("panel").session_id(), Some(s_compact));

        board.shutdown_terminal_panels_with_homes(Some(&home.join(".horizon")), Some(&home));
    }

    fn write_codex_rollout(rollout: &Path, session_id: &str, source: &str, with_task_started: bool) {
        let mut body =
            format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{session_id}\",\"source\":\"{source}\"}}}}\n");
        if with_task_started {
            body.push_str("{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_started\"}}\n");
        }
        std::fs::write(rollout, body).expect("rollout");
    }

    fn codex_hook_input(payload: serde_json::Value) -> HookInput {
        let mut input: HookInput = serde_json::from_value(payload).expect("hook input");
        if matches!(
            input.event.hook_event_name.as_str(),
            "SessionStart" | "UserPromptSubmit"
        ) {
            input.event.from_interactive_session =
                codex_session_is_interactive(&input.transcript_path, &input.event.session_id);
        }
        input
    }

    fn apply_codex_turn(
        store: &WorkStore,
        local_id: &str,
        repo: &Path,
        rollout: &Path,
        session_id: &str,
        turn_id: &str,
        start_at: i64,
    ) {
        write_codex_rollout(rollout, session_id, "cli", false);
        for (offset, payload) in [
            (
                0,
                serde_json::json!({"session_id": session_id, "hook_event_name": "SessionStart", "source": "startup", "cwd": repo, "transcript_path": rollout}),
            ),
            (
                10,
                serde_json::json!({"session_id": session_id, "turn_id": turn_id, "hook_event_name": "UserPromptSubmit", "cwd": repo, "transcript_path": rollout}),
            ),
            (
                20,
                serde_json::json!({"session_id": session_id, "turn_id": turn_id, "hook_event_name": "Stop", "cwd": repo, "transcript_path": rollout}),
            ),
        ] {
            let input = codex_hook_input(payload);
            store
                .apply_hook(local_id, PanelKind::Codex, "codex-owner", &input, start_at + offset)
                .expect("hook succeeds");
        }
    }

    fn assert_codex_resume_launch(
        resume: &PanelResume,
        binding: Option<&AgentSessionBinding>,
        expected: &str,
        rejected: &str,
    ) {
        let (_, launch_args) = resolve_launch_command(
            None,
            Vec::new(),
            None,
            PanelKind::Codex,
            AgentLaunchContext {
                resume,
                session_binding: binding,
                should_resume_binding: binding.is_some(),
                is_restore: true,
            },
        );
        let joined = launch_args.join(" ");
        assert!(
            joined.contains(&format!("resume {expected}")),
            "expected resume {expected}, got {joined}"
        );
        assert!(
            !joined.contains(rejected),
            "must not resume old session {rejected}: {joined}"
        );
    }

    fn setup_codex_panel(
        temp: &tempfile::TempDir,
        resume: PanelResume,
    ) -> (PathBuf, WorkStore, Board, PanelId, String) {
        let repo = temp.path().join("tide-pool");
        std::fs::create_dir_all(&repo).expect("repo");
        let store = WorkStore::new(temp.path());
        let mut board = Board::new();
        let workspace = board.create_workspace("alpha");
        let panel_id = board
            .create_panel(
                PanelOptions {
                    kind: PanelKind::Codex,
                    command: Some("sleep".into()),
                    args: vec!["30".into()],
                    cwd: Some(repo.clone()),
                    resume,
                    ..PanelOptions::default()
                },
                workspace,
            )
            .expect("codex panel");
        let local_id = board.panel(panel_id).expect("panel").local_id.clone();
        store
            .register_owner(&local_id, PanelKind::Codex, "codex-owner", None, &repo)
            .expect("register");
        board
            .panel_mut(panel_id)
            .expect("panel")
            .terminal_mut()
            .expect("terminal")
            .work_owner = Some(WorkOwner::for_test(store.clone(), &local_id, "codex-owner"));
        (repo, store, board, panel_id, local_id)
    }

    #[test]
    fn codex_new_session_moves_binding_and_resumes_new_session_on_restart() {
        let temp = tempfile::tempdir().expect("fixture");
        let (repo, store, mut board, panel_id, local_id) = setup_codex_panel(&temp, PanelResume::Fresh);

        let s1 = "01a25da4-0a94-73f1-8042-c669a64111f9";
        let s2 = "01a25da4-6da3-7401-aca6-320e174f3924";
        apply_codex_turn(
            &store,
            &local_id,
            &repo,
            &repo.join("rollout-s1.jsonl"),
            s1,
            "turn-1",
            10,
        );
        let poll1 = crate::agent_work::poll_watched_agent_panels(&store, None, &board.watched_agent_panels());
        assert!(board.apply_polled_agent_sessions(&poll1.sessions, &poll1.foreign_claude_sessions));
        assert_eq!(board.panel(panel_id).expect("panel").session_id(), Some(s1));

        // Codex /new starts s2 without SessionEnd; Turn 2 updates both ledger and panel binding.
        apply_codex_turn(
            &store,
            &local_id,
            &repo,
            &repo.join("rollout-s2.jsonl"),
            s2,
            "turn-2",
            40,
        );
        let poll2 = crate::agent_work::poll_watched_agent_panels(&store, None, &board.watched_agent_panels());
        assert!(board.apply_polled_agent_sessions(&poll2.sessions, &poll2.foreign_claude_sessions));
        let panel = board.panel(panel_id).expect("panel");
        assert_eq!(panel.session_id(), Some(s2));
        assert_eq!(panel.observed_work_session_from_store(), Some((s2.to_owned(), 60)));
        assert_codex_resume_launch(&panel.resume, panel.session_binding.as_ref(), s2, s1);

        board.shutdown_terminal_panels();
    }

    #[test]
    fn codex_new_session_startup_repair_resumes_new_session() {
        use std::collections::HashSet;

        use crate::runtime_state::{PanelState, RuntimeState, WorkspaceState};

        let temp = tempfile::tempdir().expect("fixture");
        let repo = temp.path().join("tide-pool");
        std::fs::create_dir_all(&repo).expect("repo");
        let store = WorkStore::new(temp.path());
        let local_id = "codex-panel-1".to_owned();
        let s1 = "01a25da4-0a94-73f1-8042-c669a64111f9";
        let s2 = "01a25da4-6da3-7401-aca6-320e174f3924";
        store
            .register_owner(&local_id, PanelKind::Codex, "codex-owner", Some(s1), &repo)
            .expect("register");
        apply_codex_turn(
            &store,
            &local_id,
            &repo,
            &repo.join("rollout-s1.jsonl"),
            s1,
            "turn-1",
            10,
        );
        apply_codex_turn(
            &store,
            &local_id,
            &repo,
            &repo.join("rollout-s2.jsonl"),
            s2,
            "turn-2",
            40,
        );

        let cwd_str = Some(repo.display().to_string());
        let mut saved = RuntimeState {
            workspaces: vec![WorkspaceState {
                local_id: "ws".into(),
                cwd: cwd_str.clone(),
                panels: vec![PanelState {
                    local_id,
                    kind: PanelKind::Codex,
                    cwd: cwd_str.clone(),
                    resume: PanelResume::Session { session_id: s1.into() },
                    session_binding: Some(AgentSessionBinding::new(
                        PanelKind::Codex,
                        s1.into(),
                        cwd_str,
                        None,
                        Some(30),
                    )),
                    ..PanelState::default()
                }],
                ..WorkspaceState::default()
            }],
            ..RuntimeState::default()
        };
        assert!(
            saved
                .repair_drifted_bindings_from_work_store(&store, &HashSet::new())
                .changed
        );
        assert_eq!(
            saved.exact_session_ids_requiring_validation(),
            HashSet::from([s2.to_owned()])
        );
        let repaired = &saved.workspaces[0].panels[0];
        assert_eq!(repaired.stored_session_id(), Some(s2));
        assert_eq!(repaired.resume, PanelResume::Session { session_id: s2.into() });
        assert_codex_resume_launch(&repaired.resume, repaired.session_binding.as_ref(), s2, s1);
    }

    fn seed_idle_codex_s1_with_handoff(store: &WorkStore, local_id: &str, repo: &Path, s1: &str) -> u64 {
        let rollout_s1 = repo.join("rollout-s1.jsonl");
        write_codex_rollout(&rollout_s1, s1, "cli", true);
        for (at, payload) in [
            (
                10,
                serde_json::json!({"session_id": s1, "hook_event_name": "SessionStart", "source": "startup", "cwd": repo, "transcript_path": &rollout_s1}),
            ),
            (
                20,
                serde_json::json!({"session_id": s1, "turn_id": "turn-1", "hook_event_name": "UserPromptSubmit", "cwd": repo, "transcript_path": &rollout_s1}),
            ),
        ] {
            store
                .apply_hook(
                    local_id,
                    PanelKind::Codex,
                    "codex-owner",
                    &codex_hook_input(payload),
                    at,
                )
                .expect("s1 start/prompt");
        }
        let active = store.read(local_id).expect("healthy").expect("record");
        store
            .save_handoff(
                "codex-owner",
                SuspendRecord {
                    kind: PanelKind::Codex,
                    before_cancel: Some(
                        TranscriptSnapshot::read(&rollout_s1, PanelKind::Codex).expect("working snapshot"),
                    ),
                    panel_local_id: local_id.to_owned(),
                    session_id: s1.into(),
                    prompt_id: "turn-1".into(),
                    generation: active.ledger.generation,
                    suspended_at_millis: 25,
                    cwd: repo.display().to_string(),
                    repo_fingerprint: None,
                    final_transcript: None,
                    cancelled_by_horizon: true,
                },
            )
            .expect("save handoff");
        store
            .apply_hook(
                local_id,
                PanelKind::Codex,
                "codex-owner",
                &codex_hook_input(serde_json::json!({
                    "session_id": s1,
                    "turn_id": "turn-1",
                    "hook_event_name": "Stop",
                    "cwd": repo,
                    "transcript_path": &rollout_s1,
                })),
                30,
            )
            .expect("s1 stop");
        let before = store.read(local_id).expect("healthy").expect("record");
        assert_eq!(before.ledger.session_id, s1);
        assert_eq!(before.ledger.state, TurnState::Finished);
        assert!(before.handoff.is_some());
        before.ledger.generation
    }

    #[test]
    fn a_nested_session_on_an_idle_codex_panel_keeps_binding_resume_and_handoff() {
        use std::collections::HashSet;

        use crate::runtime_state::{PanelState, RuntimeState, WorkspaceState};

        let s1 = "01a25da4-0a94-73f1-8042-c669a64111f9";
        let s_nested = "01a25e71-2000-79b1-b7bb-19df6fb875a7";
        let temp = tempfile::tempdir().expect("fixture");
        let (repo, store, mut board, panel_id, local_id) =
            setup_codex_panel(&temp, PanelResume::Session { session_id: s1.into() });
        let gen_before = seed_idle_codex_s1_with_handoff(&store, &local_id, &repo, s1);

        let poll1 = crate::agent_work::poll_watched_agent_panels(&store, None, &board.watched_agent_panels());
        let _ = board.apply_polled_agent_sessions(&poll1.sessions, &poll1.foreign_claude_sessions);
        assert_eq!(board.panel(panel_id).expect("panel").session_id(), Some(s1));
        assert_eq!(
            board.panel(panel_id).expect("panel").resume,
            PanelResume::Session { session_id: s1.into() }
        );

        // Nested `codex exec` runs all 4 hooks while the panel is idle on s1.
        let rollout_nested = repo.join("rollout-nested.jsonl");
        write_codex_rollout(&rollout_nested, s_nested, "exec", false);
        for (at, payload) in [
            (
                40,
                serde_json::json!({"session_id": s_nested, "hook_event_name": "SessionStart", "source": "startup", "cwd": &repo, "transcript_path": &rollout_nested}),
            ),
            (
                50,
                serde_json::json!({"session_id": s_nested, "turn_id": "turn-n", "hook_event_name": "UserPromptSubmit", "cwd": &repo, "transcript_path": &rollout_nested}),
            ),
            (
                60,
                serde_json::json!({"session_id": s_nested, "turn_id": "turn-n", "hook_event_name": "Stop", "cwd": &repo, "transcript_path": &rollout_nested}),
            ),
            (
                70,
                serde_json::json!({"session_id": s_nested, "hook_event_name": "SessionEnd", "reason": "other", "cwd": &repo, "transcript_path": &rollout_nested}),
            ),
        ] {
            let input = codex_hook_input(payload);
            assert!(!input.event.from_interactive_session);
            let err = store
                .apply_hook(&local_id, PanelKind::Codex, "codex-owner", &input, at)
                .expect_err("nested exec event must be refused");
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
            assert!(
                matches!(err.get_ref(), Some(inner) if inner.is::<ForeignSession>()),
                "expected ForeignSession, got {err:?}"
            );
        }

        let poll2 = crate::agent_work::poll_watched_agent_panels(&store, None, &board.watched_agent_panels());
        assert!(!board.apply_polled_agent_sessions(&poll2.sessions, &poll2.foreign_claude_sessions));
        let after = store.read_report(&local_id).expect("report").expect("record");
        assert_eq!(after.ledger.session_id, s1);
        assert_eq!(after.ledger.generation, gen_before);
        assert_eq!(after.ledger.state, TurnState::Finished);
        assert_eq!(
            after.handoff.as_ref().map(|handoff| handoff.session_id.as_str()),
            Some(s1)
        );

        let panel = board.panel(panel_id).expect("panel");
        assert_eq!(panel.session_id(), Some(s1));
        assert_eq!(panel.resume, PanelResume::Session { session_id: s1.into() });
        assert_codex_resume_launch(&panel.resume, panel.session_binding.as_ref(), s1, s_nested);

        let cwd_str = Some(repo.display().to_string());
        let mut saved = RuntimeState {
            workspaces: vec![WorkspaceState {
                local_id: "ws".into(),
                cwd: cwd_str.clone(),
                panels: vec![PanelState {
                    local_id,
                    kind: PanelKind::Codex,
                    cwd: cwd_str,
                    resume: panel.resume.clone(),
                    session_binding: panel.session_binding.clone(),
                    ..PanelState::default()
                }],
                ..WorkspaceState::default()
            }],
            ..RuntimeState::default()
        };
        assert!(
            !saved
                .repair_drifted_bindings_from_work_store(&store, &HashSet::new())
                .changed
        );
        let restored = &saved.workspaces[0].panels[0];
        assert_eq!(restored.stored_session_id(), Some(s1));
        assert_eq!(restored.resume, PanelResume::Session { session_id: s1.into() });
        assert_codex_resume_launch(&restored.resume, restored.session_binding.as_ref(), s1, s_nested);

        board.shutdown_terminal_panels();
    }
}
