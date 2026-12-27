//! The input line of an agent, read from its live terminal directly before a command goes into it (SYNC-195).
//!
//! The conversation of a panel keeps the line of its last background read, which can be many seconds old. A command
//! that clears the line first must not trust it: an old "empty" hides a draft that the command then removes, and an old
//! text refuses a change for a line that is empty.

use std::time::{Duration, Instant};

use horizon_conversation::AgentKind;
use horizon_conversation::reader::input_field::AgentInputField;

use super::model_picker::{ModelSwitchRefusal, model_switch_state_refusal};
use super::permission_decision::LiveAgentScreen;
use super::{AgentProcessLife, active_permission, active_question, derive_agent_state};
use crate::SyncTerminalHandle;

/// An agent shows a key within this time. Until then its line can look empty with a text of somebody in it.
pub(super) const SHOW_TIME: Duration = Duration::from_millis(250);

/// What one read says about a command that starts with an empty input line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveLineVerdict {
    /// The agent waits for input and its line is empty.
    Empty,
    /// The agent waits for input, but the reader does not know where its line is.
    NotFound,
    /// A command must not go out now.
    Refused(ModelSwitchRefusal),
}

/// One read of the live input line, with what the terminal had received and shown when the read started.
#[derive(Debug)]
pub struct LiveInputLine {
    verdict: LiveLineVerdict,
    mark: TerminalMark,
}

#[derive(Debug, PartialEq, Eq)]
struct TerminalMark {
    terminal: u64,
    inputs: u64,
    output: u64,
}

impl TerminalMark {
    fn of(terminal: &SyncTerminalHandle) -> Self {
        Self {
            terminal: terminal.output_wake.instance_id(),
            inputs: terminal.input_count(),
            output: terminal.output_wake.generation(),
        }
    }
}

impl LiveInputLine {
    /// Read the screen of `terminal`, whose program has the given `life`. This copies and parses the terminal, so call
    /// it on a worker thread.
    #[must_use]
    pub fn read(kind: AgentKind, life: AgentProcessLife, terminal: &SyncTerminalHandle) -> Self {
        // The mark comes first: a change during the read makes the read old, never the other way round.
        let mark = TerminalMark::of(terminal);
        let shown = Instant::now().saturating_duration_since(terminal.last_input_at()) >= SHOW_TIME;
        let screen = LiveAgentScreen::read(kind, terminal);
        Self {
            verdict: verdict(&screen, life, shown),
            mark,
        }
    }

    #[must_use]
    pub const fn verdict(&self) -> LiveLineVerdict {
        self.verdict
    }

    /// Whether `terminal` is the same one and received and showed nothing since this read.
    #[must_use]
    pub fn is_current(&self, terminal: &SyncTerminalHandle) -> bool {
        self.mark == TerminalMark::of(terminal)
    }
}

fn verdict(screen: &LiveAgentScreen, life: AgentProcessLife, shown: bool) -> LiveLineVerdict {
    let document = screen.document.as_ref();
    // Only the alternate screen has no document.
    let state = derive_agent_state(document, life, document.is_none());
    let card_open = active_permission(document).is_some() || active_question(document).is_some();
    if let Some(reason) = model_switch_state_refusal(state, card_open) {
        return LiveLineVerdict::Refused(reason);
    }
    match screen.field {
        AgentInputField::NonEmpty { .. } => LiveLineVerdict::Refused(ModelSwitchRefusal::TerminalInputNotEmpty),
        AgentInputField::Unavailable => LiveLineVerdict::NotFound,
        AgentInputField::Empty if shown => LiveLineVerdict::Empty,
        AgentInputField::Empty => LiveLineVerdict::Refused(ModelSwitchRefusal::AgentBusy),
    }
}

#[cfg(test)]
mod tests;
