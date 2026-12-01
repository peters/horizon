//! Bounded watcher for remote `tmux` sessions and running agents on registered
//! machines.
//!
//! Horizon starts at most one `ssh` child per registered machine, up to
//! [`MAX_WATCHED_MACHINES`]. The remote command is the single word `sh`
//! ([`REMOTE_PROGRAM`]); the constant POSIX shell probe ([`REMOTE_TEXT`]) is
//! written to the child's standard input and the pipe is closed immediately.
//!
//! Every byte returned by the machine is untrusted. Reports follow one fixed
//! versioned wire format (`WATCH_FORMAT_VERSION`) with strict per-line,
//! per-report, session, pane, command-line, and screen-row bounds. Any report
//! that breaks a bound or format rule is dropped whole. Malformed session names
//! are dropped via [`crate::machines_file::validate_session_name`]. Raw screen
//! rows, pane titles, and `ps` command lines are used only to classify agent
//! kind and state and are never stored in [`MachineWatchSnapshot`].
//!
//! See `docs/review/trust-boundaries/machine-watch.md` for the full trust
//! boundary.

use std::time::Duration;

mod agents;
mod reader;
mod remote;
mod report;
mod snapshot;
mod state;
mod supervisor;
#[cfg(test)]
mod tests;

pub use agents::{AgentObservation, AgentPrograms, observations};
pub use remote::{
    REMOTE_CLAUDE_SETTINGS_JSON, REMOTE_PROGRAM, REMOTE_TEXT, WatchTarget, args_pass_claude_settings,
    attach_session_options, extract_attached_tmux_session,
};
pub use report::{MachineNote, PaneReport, Report, ReportError, parse_report};
pub use snapshot::{
    MachineWatchLink, MachineWatchSnapshot, MachineWatchState, Shared, WatchRefusal, WatchWake, unix_millis,
};
pub use state::{AgentKind, MachineModel, WatchedAgent, WatchedAgentState, WatchedSession};
pub use supervisor::MachineWatch;

/// Wire format version expected on the header line (`HZ\t<version>`).
pub const WATCH_FORMAT_VERSION: u32 = 1;

/// Polling interval in seconds when `tmux` is active on the remote machine.
pub const WATCH_INTERVAL_SECS: u16 = 2;

/// Polling interval in seconds when `tmux` is missing or no server is running.
pub const SLOW_INTERVAL_SECS: u16 = 30;

/// Maximum byte length of a single report line (excluding line ending).
pub const MAX_LINE_BYTES: usize = 8192;

/// Maximum total byte size of one report.
pub const MAX_REPORT_BYTES: usize = 256 * 1024;

/// Maximum number of lines in one report.
pub const MAX_REPORT_LINES: usize = 768;

/// Maximum number of `tmux` panes accepted in one report.
pub const MAX_PANES: usize = 64;

/// Maximum number of `tmux` sessions accepted in one report.
pub const MAX_SESSIONS: usize = 64;

/// Maximum number of captured bottom screen rows accepted per pane.
pub const MAX_ROWS: usize = 6;

/// Maximum number of interpreter process command lines accepted per pane.
pub const MAX_COMMAND_LINES: usize = 3;

/// Maximum character length kept for a display label, folder basename, or command name.
pub const MAX_NAME_CHARS: usize = 64;

/// Maximum number of machines watched concurrently.
pub const MAX_WATCHED_MACHINES: usize = 8;

/// Maximum wait when stopping a watcher reader thread and its `ssh` child.
pub const STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// Maximum trailing bytes read from `ssh` stderr to classify a connection refusal.
pub const MAX_REFUSAL_BYTES: usize = 1024;
