use crate::error::{Error, Result};
use crate::runtime_state::claude_session_transcript_exists;
use crate::ssh::SshConnectionStatus;
use crate::terminal::{Terminal, TerminalSpawnOptions};

use super::spawn::{
    AgentLaunchContext, agent_env, current_unix_millis, kitty_keyboard_for_kind, resolve_launch_command,
    scrollback_limit_for_kind,
};
use super::{DEFAULT_CELL_HEIGHT, DEFAULT_CELL_WIDTH, Panel, PanelContent, PanelKind};

impl Panel {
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
        if self.remote_workspace.is_some() {
            return Err(Error::State(
                "Remote development has been removed. Restart cannot run this retired task locally.".into(),
            ));
        }
        if let PanelContent::Browser(browser) = &mut self.content {
            browser.relaunch();
            return Ok(());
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
        let mut env = agent_env(self.kind, &self.local_id, self.launch_command.is_none());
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
            replay_bytes: Vec::new(),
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
