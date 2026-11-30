//! SSH connection lifecycle and `tmux` session tracking on [`super::Panel`].

use std::time::Duration;

use super::{Panel, PanelKind, current_unix_millis};
use crate::place::SessionKill;
use crate::ssh::SshConnectionStatus;
use crate::terminal::Terminal;

/// Observed exit details for a panel's `ssh` child process, consumed once by the UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SshConnectionEnd {
    pub exit_code: Option<i32>,
    pub connected_for: Option<Duration>,
    pub machine_tied: bool,
}

impl Panel {
    #[must_use]
    pub fn ssh_status(&self) -> Option<SshConnectionStatus> {
        self.ssh_status
    }

    /// Name of the catalog/registered machine this panel was opened on, if any.
    #[must_use]
    pub fn machine(&self) -> Option<&str> {
        self.machine.as_deref()
    }

    /// Deterministic `tmux` session name owned by this panel on its remote machine, if any.
    #[must_use]
    pub fn machine_session(&self) -> Option<&str> {
        self.machine_session.as_deref()
    }

    /// Validated `SessionKill` command to run when this panel is explicitly closed.
    #[must_use]
    pub fn session_kill(&self) -> Option<SessionKill> {
        SessionKill::over(self.ssh_connection.as_ref()?, self.machine_session()?)
    }

    pub(super) fn track_ssh_connection(&mut self, child_exited: bool, had_output: bool) {
        if child_exited {
            if self.ssh_exit_recorded {
                return;
            }
            self.ssh_exit_recorded = true;
            let now = current_unix_millis();
            self.ssh_end = Some(SshConnectionEnd {
                exit_code: self
                    .content
                    .terminal()
                    .and_then(Terminal::child_exit_status)
                    .and_then(|status| status.code()),
                connected_for: self
                    .ssh_connected_at_millis
                    .map(|up| Duration::from_millis(u64::try_from(now.saturating_sub(up)).unwrap_or_default())),
                machine_tied: self.attaches_a_tmux_session(),
            });
            self.ssh_status = Some(SshConnectionStatus::Disconnected);
        } else if had_output && matches!(self.ssh_status, Some(SshConnectionStatus::Connecting)) {
            self.ssh_status = Some(SshConnectionStatus::Connected);
            self.ssh_connected_at_millis = Some(current_unix_millis());
            self.ssh_reconnect_attempt = 0;
        }
    }

    pub(super) fn reset_ssh_tracking(&mut self) {
        self.ssh_exit_recorded = false;
        self.ssh_end = None;
        self.ssh_connected_at_millis = None;
        self.ssh_reconnect_attempt = 0;
    }

    #[must_use]
    pub fn take_ssh_end(&mut self) -> Option<SshConnectionEnd> {
        self.ssh_end.take()
    }

    #[must_use]
    pub fn attaches_a_tmux_session(&self) -> bool {
        self.kind == PanelKind::Ssh
            && crate::place::attaches_a_tmux_session(
                self.ssh_connection
                    .as_ref()
                    .and_then(|connection| connection.remote_command.as_deref()),
            )
    }

    pub fn show_reconnecting(&mut self, attempt: u32) {
        if self.kind != PanelKind::Ssh {
            return;
        }
        self.ssh_status = Some(SshConnectionStatus::Reconnecting);
        self.ssh_reconnect_attempt = attempt;
    }

    #[must_use]
    pub fn ssh_status_attempt(&self) -> Option<u32> {
        matches!(self.ssh_status, Some(SshConnectionStatus::Reconnecting))
            .then_some(self.ssh_reconnect_attempt)
            .filter(|attempt| *attempt > 0)
    }
}
