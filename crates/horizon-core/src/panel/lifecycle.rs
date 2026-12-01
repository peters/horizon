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
    pub(crate) fn work_owner_token(&self) -> Option<&str> {
        self.terminal()
            .and_then(|terminal| terminal.work_owner.as_deref())
            .map(crate::agent_work::WorkOwner::token)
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
        if self.child_exited()
            || !self.kind.supports_session_binding()
            || !valid_observed_session_id(self.kind, session_id)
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
            PanelContent::Device(_) => {}
            PanelContent::Browser(browser) => {
                let _ = browser.shutdown_with_timeout(std::time::Duration::from_secs(2));
            }
        }
    }
}

fn valid_observed_session_id(kind: PanelKind, session_id: &str) -> bool {
    !session_id.is_empty()
        && session_id.len() <= 512
        && session_id != "."
        && session_id != ".."
        && !session_id.contains(['/', '\\'])
        && !session_id.chars().any(char::is_control)
        && (kind != PanelKind::Claude
            || session_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::agent_work::{HookInput, TurnLedger, WorkOwner, WorkStore};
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
        board
            .panel_mut(first)
            .expect("panel")
            .terminal_mut()
            .expect("terminal")
            .work_owner = Some(WorkOwner::for_test(store.clone(), &local_id, "owner-1"));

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
    }
}
