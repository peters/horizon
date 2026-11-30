//! Main-window close behavior and running-program counts for close confirmation.
//!
//! `features.when_window_closes` selects one of three policies:
//! - `Ask` (default): ask before closing while local programs run; exit
//!   immediately when none run.
//! - `KeepRunning`: hide the main window and keep local programs running.
//! - `Quit`: end all local programs and exit without asking.

use serde::{Deserialize, Serialize};

use crate::agents::AgentStatus;
use crate::board::Board;
use crate::panel::{Panel, PanelKind};

/// What closing the main window does (`features.when_window_closes`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowCloseSetting {
    /// Ask while a local program runs, and exit at once when none run.
    #[default]
    Ask,
    /// Hide the main window and keep local programs running.
    KeepRunning,
    /// End all local programs and exit.
    Quit,
}

impl WindowCloseSetting {
    /// All values in Settings display order.
    pub const VALUES: [Self; 3] = [Self::Ask, Self::KeepRunning, Self::Quit];

    /// Human-readable label shown in Settings.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ask => "Ask",
            Self::KeepRunning => "Keep Horizon running",
            Self::Quit => "Quit Horizon",
        }
    }
}

/// Snapshot of local programs running on the board when a close is requested.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RunningPrograms {
    /// Local terminal panels whose child process has not exited.
    pub here: usize,
    /// Agent panels counted in `here` that are currently in the working state.
    pub working_agents: usize,
}

impl RunningPrograms {
    /// Whether closing the window would end no running local program.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.here == 0
    }

    /// Summary sentence describing running local programs and working agents.
    #[must_use]
    pub fn programs_line(&self) -> Option<String> {
        let programs = match self.here {
            0 => return None,
            1 => "1 program is running.".to_owned(),
            here => format!("{here} programs are running."),
        };
        Some(match self.working_agents {
            0 => programs,
            1 => format!("{programs} 1 agent is working."),
            working => format!("{programs} {working} agents are working."),
        })
    }

    /// Heading for the `Quit Horizon` menu confirmation dialog.
    #[must_use]
    pub fn quit_question(&self) -> String {
        match self.here {
            0 => "Quit Horizon?".to_owned(),
            1 => "End 1 program and quit?".to_owned(),
            here => format!("End {here} programs and quit?"),
        }
    }
}

impl Panel {
    /// Whether this panel owns a live local program on this computer (a shell,
    /// command, or agent whose child process has not exited). SSH, browser,
    /// device, snapshot, and exited terminal panels return `false`.
    #[must_use]
    pub fn runs_a_program_here(&self) -> bool {
        self.kind != PanelKind::Ssh && self.content.terminal().is_some_and(|terminal| !terminal.child_exited())
    }
}

impl Board {
    /// Counts the local terminal panels on this board whose child process is
    /// still running, and how many of them are working agents.
    #[must_use]
    pub fn running_programs(&self) -> RunningPrograms {
        let mut running = RunningPrograms::default();
        for panel in &self.panels {
            if panel.runs_a_program_here() {
                running.here += 1;
                if panel.agent_status() == AgentStatus::Working {
                    running.working_agents += 1;
                }
            }
        }
        running
    }
}

#[cfg(test)]
mod tests {
    use crate::{Board, PanelKind, PanelOptions, RunningPrograms, WindowCloseSetting};

    #[test]
    fn default_setting_is_ask_and_labels_match() {
        assert_eq!(WindowCloseSetting::default(), WindowCloseSetting::Ask);
        assert_eq!(WindowCloseSetting::Ask.label(), "Ask");
        assert_eq!(WindowCloseSetting::KeepRunning.label(), "Keep Horizon running");
        assert_eq!(WindowCloseSetting::Quit.label(), "Quit Horizon");
    }

    #[test]
    fn running_programs_formats_singular_and_plural_lines() {
        assert!(RunningPrograms::default().is_empty());
        assert_eq!(RunningPrograms::default().programs_line(), None);
        assert_eq!(RunningPrograms::default().quit_question(), "Quit Horizon?");

        let one = RunningPrograms {
            here: 1,
            working_agents: 0,
        };
        assert_eq!(one.programs_line().as_deref(), Some("1 program is running."));
        assert_eq!(one.quit_question(), "End 1 program and quit?");

        let one_working = RunningPrograms {
            here: 1,
            working_agents: 1,
        };
        assert_eq!(
            one_working.programs_line().as_deref(),
            Some("1 program is running. 1 agent is working.")
        );

        let many = RunningPrograms {
            here: 3,
            working_agents: 2,
        };
        assert_eq!(
            many.programs_line().as_deref(),
            Some("3 programs are running. 2 agents are working.")
        );
        assert_eq!(many.quit_question(), "End 3 programs and quit?");
    }

    #[test]
    fn board_running_programs_skips_device_and_snapshot_panels() {
        let mut board = Board::new();
        let workspace = board.create_workspace("dev");
        board
            .create_panel(
                PanelOptions {
                    kind: PanelKind::Device,
                    command: Some("127.0.0.1:5900".to_owned()),
                    ..PanelOptions::default()
                },
                workspace,
            )
            .expect("device panel");
        assert!(board.running_programs().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn board_running_programs_counts_live_local_terminal_and_drops_exited_one() {
        let mut board = Board::new();
        let workspace = board.create_workspace("work");
        let panel_id = board
            .create_panel(
                PanelOptions {
                    kind: PanelKind::Command,
                    command: Some("sh".to_owned()),
                    args: vec!["-c".to_owned(), "sleep 30".to_owned()],
                    ..PanelOptions::default()
                },
                workspace,
            )
            .expect("live command panel");

        assert_eq!(
            board.running_programs(),
            RunningPrograms {
                here: 1,
                working_agents: 0,
            }
        );

        board.close_panel(panel_id);
        assert!(board.running_programs().is_empty());
    }
}
