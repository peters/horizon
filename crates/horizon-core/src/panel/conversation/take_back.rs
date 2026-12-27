//! Take a command of Horizon out of the input field of an agent again (CONV-335, SYNC-183).
//!
//! A command that stays in the field joins the next message, and an Enter of somebody runs it later. So the writer of
//! a command that gets no Enter removes it. The key goes out one time, and only when the field shows exactly the
//! command and nobody wrote to the terminal since. Everything else in a field belongs to a person and stays there.

use std::time::{Duration, Instant};

use horizon_conversation::AgentKind;
use horizon_conversation::reader::input_field::AgentInputField;

use super::permission_decision::LiveAgentScreen;
use super::{PanelAgentState, STOP_CLEAR_BYTE, field_text_matches_sent};
use crate::SyncTerminalHandle;

/// The longest wait for the command in the field, and then for the empty field.
const STEP_TIME: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TakeBackLook {
    Again,
    /// The field is empty again.
    Removed,
    /// Nothing proves that the field is empty. The command can still stand there.
    Unknown,
}

pub(crate) struct TakeBack {
    kind: AgentKind,
    terminal: SyncTerminalHandle,
    command: String,
    /// The number of inputs of the terminal with the last one of Horizon.
    count: u64,
    key_is_out: bool,
    until: Instant,
}

impl TakeBack {
    pub(crate) const LONGEST: Duration = STEP_TIME.saturating_mul(2);

    /// `typed`: the number of inputs of `terminal` directly after `command`.
    pub(crate) fn new(kind: AgentKind, terminal: SyncTerminalHandle, command: &str, typed: u64, now: Instant) -> Self {
        Self {
            kind,
            terminal,
            command: command.to_owned(),
            count: typed,
            key_is_out: false,
            until: now + STEP_TIME,
        }
    }

    pub(crate) fn look(&mut self, now: Instant) -> TakeBackLook {
        if now >= self.until || !self.terminal.is_live() || self.terminal.input_count() != self.count {
            return TakeBackLook::Unknown;
        }
        let output = self.terminal.output_wake.generation();
        let screen = LiveAgentScreen::read(self.kind, &self.terminal);
        match screen.state {
            PanelAgentState::WaitingForInput | PanelAgentState::Working => {}
            // The agent can draw its field again.
            PanelAgentState::Starting => return TakeBackLook::Again,
            // The key would go to something else.
            _ => return TakeBackLook::Unknown,
        }
        if self.terminal.output_wake.generation() != output {
            return TakeBackLook::Again;
        }
        if self.key_is_out {
            return if screen.field == AgentInputField::Empty {
                TakeBackLook::Removed
            } else {
                TakeBackLook::Again
            };
        }
        let shown = screen.field.text();
        if shown.is_some_and(|shown| field_text_matches_sent(&self.command, shown)) {
            let Some(count) = self.terminal.write_input_if_untouched(self.count, &[STOP_CLEAR_BYTE]) else {
                return TakeBackLook::Unknown;
            };
            self.count = count;
            self.key_is_out = true;
            self.until = now + STEP_TIME;
        }
        TakeBackLook::Again
    }
}
