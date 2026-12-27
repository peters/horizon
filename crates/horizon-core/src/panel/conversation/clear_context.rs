//! **Clear context** (CONV-335): the command that makes an agent forget its conversation, typed one time into the
//! terminal of this computer.
//!
//! The command goes out only into an empty input line of an agent that waits. Joined with a text of somebody it would
//! be another message, and in a prompt its Enter would be an answer. So each step reads the live screen again, and
//! each write goes out only when nobody else wrote to the terminal since that read. A check that fails before the
//! command leaves the terminal as it was. When a check fails between the command and its Enter, Horizon takes its own
//! command out of the input line again ([`TakeBack`]). It leaves the line alone after an input of somebody or in a
//! prompt, and then the person learns that the command can stand there. Horizon never types the command again by itself.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use horizon_conversation::reader::input_field::AgentInputField;
use horizon_conversation::{
    AgentKind, BRACKETED_PASTE_END, BRACKETED_PASTE_START, PROMPT_SUBMIT_ENTER_DELAY, SUBMIT_ENTER_BYTES,
    clear_command_for_agent,
};

use super::live_line::SHOW_TIME;
use super::model_picker::{ModelSwitchRefusal, model_switch_state_refusal};
use super::permission_decision::LiveAgentScreen;
use super::take_back::{TakeBack, TakeBackLook};
use super::{PanelAgentState, active_permission, active_question, field_text_matches_sent};
use crate::SyncTerminalHandle;

/// The longest wait for a readable input line and for a pause of the input of other devices.
const READY_TIME: Duration = Duration::from_secs(2);
/// An input line that does not show the command alone after this time shows something else.
const COMMAND_SHOW_TIME: Duration = Duration::from_secs(5);
const LOOK_INTERVAL: Duration = Duration::from_millis(50);

/// Why the context of an agent cannot be cleared now. The agent received nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClearContextRefusal {
    /// The agent does not wait for a message with an empty input line. The rule is the one of a model change.
    NotWaiting(ModelSwitchRefusal),
    /// Horizon has no proved command for this agent.
    UnsupportedAgent,
    AlreadyRunning,
    ModelChangeRunning,
    MessageOnItsWay,
    /// The reader does not find the input line, or the line can be older than the last key.
    LineNotRead,
    SomebodyTyped,
    Stopped,
    /// This device may only read the panel, or its home is not connected.
    ReadOnly,
    HomeOffline,
    /// The home of this panel does not take the command and its Enter as one input.
    HomeCannotClear,
}

impl ClearContextRefusal {
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::NotWaiting(reason) => match reason {
                ModelSwitchRefusal::AgentBusy => "Wait for the agent to finish before clearing the context.",
                ModelSwitchRefusal::PermissionOpen => "Respond to the permission prompt before clearing the context.",
                ModelSwitchRefusal::OverlayOpen => "Close the agent menu before clearing the context.",
                ModelSwitchRefusal::QuestionOpen => "Answer the open question before clearing the context.",
                ModelSwitchRefusal::CardOpen => "Finish the open prompt before clearing the context.",
                ModelSwitchRefusal::SwitchInFlight => Self::ModelChangeRunning.message(),
                ModelSwitchRefusal::UnsupportedAgent
                | ModelSwitchRefusal::UnknownModel
                | ModelSwitchRefusal::UnknownEffort => Self::UnsupportedAgent.message(),
                // These texts do not name the model.
                ModelSwitchRefusal::UnknownPromptOpen
                | ModelSwitchRefusal::AgentStarting
                | ModelSwitchRefusal::AgentExited
                | ModelSwitchRefusal::AlternateScreenActive
                | ModelSwitchRefusal::StopClearInProgress
                | ModelSwitchRefusal::TerminalInputNotEmpty => reason.message(),
            },
            Self::UnsupportedAgent => "Horizon cannot clear the context of this agent.",
            Self::AlreadyRunning => "The context of this agent is being cleared.",
            Self::ModelChangeRunning => "A model change is running. Clear the context when it ends.",
            Self::MessageOnItsWay => "A message is on its way to the agent. Try again in a moment.",
            Self::LineNotRead => {
                "Horizon cannot read the terminal input of the agent now, so nothing was typed. Try again in a moment."
            }
            Self::SomebodyTyped => "Somebody typed in this terminal at the same moment. The context was not cleared.",
            Self::Stopped => "The context was not cleared.",
            Self::ReadOnly => "This device can only read this panel. Clear the context on its home.",
            Self::HomeOffline => "The home of this panel is not connected. The context was not cleared.",
            Self::HomeCannotClear => {
                "The home of this panel did not take the command. Try again in a moment, or update Horizon on the home."
            }
        }
    }

    /// Whether the reason ends by itself when the panel leaves its state.
    #[must_use]
    pub const fn is_state_bound(self) -> bool {
        match self {
            Self::NotWaiting(reason) => reason.is_state_bound(),
            _ => false,
        }
    }
}

/// `None` only while the agent waits for a message and no card is open: the rule of a model change.
#[must_use]
pub const fn clear_context_state_refusal(state: PanelAgentState, card_open: bool) -> Option<ClearContextRefusal> {
    match model_switch_state_refusal(state, card_open) {
        Some(reason) => Some(ClearContextRefusal::NotWaiting(reason)),
        None => None,
    }
}

/// Why the command has no Enter although it went out, and can still stand in the input line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClearContextUnsent {
    SomebodyTyped,
    PromptOpened,
    AgentEnded,
    Stopped,
    NotShown,
}

impl ClearContextUnsent {
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::SomebodyTyped => {
                "The context was not cleared: somebody typed in this terminal. The command can stand in its input."
            }
            Self::PromptOpened => {
                "The context was not cleared: a prompt opened first. The command can stand in the terminal input."
            }
            Self::AgentEnded => "The context was not cleared: the agent ended.",
            Self::Stopped => "The context was not cleared. The command can stand in the terminal input.",
            Self::NotShown => {
                "The context was not cleared: the terminal did not show only the command. It can stand in the terminal input."
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClearContextEnd {
    /// The command and its Enter went out.
    Sent,
    /// Nothing went out.
    Refused(ClearContextRefusal),
    /// The command went out without its Enter, and the input line is empty again.
    TakenBack,
    /// The command went out without its Enter.
    Unsent(ClearContextUnsent),
}

impl ClearContextEnd {
    /// The text for the person, or `None` when the command went out.
    #[must_use]
    pub const fn message(self) -> Option<&'static str> {
        match self {
            Self::Sent => None,
            Self::Refused(reason) => Some(reason.message()),
            Self::TakenBack => {
                Some("The context was not cleared. Horizon removed its command from the terminal input.")
            }
            Self::Unsent(reason) => Some(reason.message()),
        }
    }
}

/// One click on **Clear context** for a panel of this computer.
pub struct ClearContextJob {
    pub kind: AgentKind,
    pub terminal: SyncTerminalHandle,
    /// Whether the input of other devices to this panel waits. It owns the hold, so the end of the job frees them.
    pub is_alone: Box<dyn Fn() -> bool + Send>,
    /// Ends the job before its next write.
    pub stop: Arc<AtomicBool>,
}

impl ClearContextJob {
    /// Type the command and its Enter, or say why not. This waits up to 9 s and reads the terminal, so call it on a
    /// thread of its own.
    #[must_use]
    pub fn run(self) -> ClearContextEnd {
        self.run_within(READY_TIME, COMMAND_SHOW_TIME)
    }

    fn run_within(&self, ready_time: Duration, show_time: Duration) -> ClearContextEnd {
        let Some(command) = clear_command_for_agent(self.kind) else {
            return ClearContextEnd::Refused(ClearContextRefusal::UnsupportedAgent);
        };
        match self.type_command(command, ready_time) {
            Err(reason) => ClearContextEnd::Refused(reason),
            Ok(typed) => match self.submit(command, typed, show_time) {
                Err(ClearContextUnsent::Stopped | ClearContextUnsent::NotShown) if self.take_back(command, typed) => {
                    ClearContextEnd::TakenBack
                }
                Err(reason) => ClearContextEnd::Unsent(reason),
                Ok(()) => ClearContextEnd::Sent,
            },
        }
    }

    /// Whether the input line is empty again.
    fn take_back(&self, command: &str, typed: u64) -> bool {
        let mut take_back = TakeBack::new(self.kind, self.terminal.clone(), command, typed, Instant::now());
        loop {
            match take_back.look(Instant::now()) {
                TakeBackLook::Again => sleep(LOOK_INTERVAL),
                TakeBackLook::Removed => return true,
                TakeBackLook::Unknown => return false,
            }
        }
    }

    /// Returns the number of inputs of the terminal with the command as the last one.
    fn type_command(&self, command: &str, ready_time: Duration) -> Result<u64, ClearContextRefusal> {
        let until = Instant::now() + ready_time;
        loop {
            // The count and the output come before the screen: a change during the read makes the read old.
            let count = self.terminal.input_count();
            let output = self.terminal.output_wake.generation();
            let is_drawn = self.terminal.last_input_at().elapsed() >= SHOW_TIME;
            let screen = LiveAgentScreen::read(self.kind, &self.terminal);
            if let Some(reason) = state_refusal(&screen) {
                return Err(reason);
            }
            if screen.field.is_non_empty() {
                return Err(ClearContextRefusal::NotWaiting(
                    ModelSwitchRefusal::TerminalInputNotEmpty,
                ));
            }
            if self.stop.load(Ordering::Acquire) {
                return Err(ClearContextRefusal::Stopped);
            }
            let is_empty = screen.field == AgentInputField::Empty && screen.field_is_free && is_drawn;
            if is_empty && (self.is_alone)() && self.terminal.output_wake.generation() == output {
                let paste = if self.terminal.takes_bracketed_paste() {
                    [BRACKETED_PASTE_START, command.as_bytes(), BRACKETED_PASTE_END].concat()
                } else {
                    command.as_bytes().to_vec()
                };
                return match self.terminal.write_input_if_untouched(count, &paste) {
                    Some(typed) => Ok(typed),
                    None if self.terminal.is_live() => Err(ClearContextRefusal::SomebodyTyped),
                    None => Err(ClearContextRefusal::NotWaiting(ModelSwitchRefusal::AgentExited)),
                };
            }
            if Instant::now() >= until {
                return Err(if is_empty && !(self.is_alone)() {
                    ClearContextRefusal::MessageOnItsWay
                } else {
                    ClearContextRefusal::LineNotRead
                });
            }
            sleep(LOOK_INTERVAL);
        }
    }

    /// Write the Enter one time, directly after a look that finds the command alone in the input line.
    fn submit(&self, command: &str, typed: u64, show_time: Duration) -> Result<(), ClearContextUnsent> {
        let start = Instant::now();
        while start.elapsed() < show_time {
            sleep(LOOK_INTERVAL);
            if self.stop.load(Ordering::Acquire) {
                return Err(ClearContextUnsent::Stopped);
            }
            if !self.terminal.is_live() {
                return Err(ClearContextUnsent::AgentEnded);
            }
            if self.terminal.input_count() != typed {
                return Err(ClearContextUnsent::SomebodyTyped);
            }
            let output = self.terminal.output_wake.generation();
            let screen = LiveAgentScreen::read(self.kind, &self.terminal);
            match state_refusal(&screen) {
                Some(ClearContextRefusal::NotWaiting(reason)) if reason_is_prompt(reason) => {
                    return Err(ClearContextUnsent::PromptOpened);
                }
                Some(_) => continue,
                None => {}
            }
            let shown = screen.field.text().filter(|_| screen.field_is_free);
            let shows_command = shown.is_some_and(|shown| field_text_matches_sent(command, shown));
            let is_ready = shows_command
                && screen.command_menu.runs(command)
                && start.elapsed() >= PROMPT_SUBMIT_ENTER_DELAY
                && (self.is_alone)()
                && self.terminal.output_wake.generation() == output;
            if is_ready {
                return match self.terminal.write_input_if_untouched(typed, SUBMIT_ENTER_BYTES) {
                    Some(_) => Ok(()),
                    None if self.terminal.is_live() => Err(ClearContextUnsent::SomebodyTyped),
                    None => Err(ClearContextUnsent::AgentEnded),
                };
            }
        }
        Err(ClearContextUnsent::NotShown)
    }
}

fn state_refusal(screen: &LiveAgentScreen) -> Option<ClearContextRefusal> {
    let document = screen.document.as_ref();
    let card_open = active_permission(document).is_some() || active_question(document).is_some();
    clear_context_state_refusal(screen.state, card_open)
}

/// Something that reads an Enter as an answer is open.
const fn reason_is_prompt(reason: ModelSwitchRefusal) -> bool {
    matches!(
        reason,
        ModelSwitchRefusal::PermissionOpen
            | ModelSwitchRefusal::UnknownPromptOpen
            | ModelSwitchRefusal::OverlayOpen
            | ModelSwitchRefusal::QuestionOpen
            | ModelSwitchRefusal::CardOpen
    )
}

#[cfg(test)]
mod tests;
