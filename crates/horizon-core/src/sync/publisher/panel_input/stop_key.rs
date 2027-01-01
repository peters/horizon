//! A key from a device that stops the agent (`SYNC-247`, CONV-355).
//!
//! The messages that wait on the home stay there, and they wait for the person from then on. The home reads the screen
//! before the key goes out, because the same key to an open card or menu of the agent is another command.

use std::time::Instant;

use horizon_conversation::{AgentKind, QuestionCardForm};
use horizon_sync_protocol::ClientInput;

use super::{SyncPanelRegistration, message_guard};
use crate::{PanelAgentState, SyncTerminalHandle};

/// Write the `bytes` of a device to its terminal. Returns whether they went out.
pub(super) fn write(
    input: &ClientInput,
    panel: Option<&SyncPanelRegistration>,
    terminal: &SyncTerminalHandle,
    bytes: &[u8],
    now: Instant,
) -> bool {
    let stop = StopKey::read(input, panel, terminal, bytes);
    let Some(typed) = terminal.write_counted_input(bytes) else {
        return false;
    };
    if let Some(stop) = stop {
        stop.went_out(terminal, typed, now);
    }
    true
}

struct StopKey {
    kind: AgentKind,
    /// The Stop of a device. In the Terminal view the person writes each key.
    completes: bool,
}

impl StopKey {
    /// `None` when `bytes` stop no agent of `panel`.
    fn read(
        input: &ClientInput,
        panel: Option<&SyncPanelRegistration>,
        terminal: &SyncTerminalHandle,
        bytes: &[u8],
    ) -> Option<Self> {
        if !crate::is_interrupt_like_terminal_bytes(bytes) {
            return None;
        }
        let panel = panel?;
        let (kind, state) = message_guard::live_agent_state(panel, terminal)?;
        if !crate::stops_agent(kind, bytes) {
            return None;
        }
        let working = state == PanelAgentState::Working;
        // The turn can end while the key is on its way. In the Terminal view the key has more uses for an idle agent.
        let just_ended = matches!(
            state,
            PanelAgentState::WaitingForInput | PanelAgentState::QuestionOpen(QuestionCardForm::Queued)
        );
        let typed = input.direct_terminal_input;
        (working || (just_ended && !typed)).then_some(Self {
            kind,
            completes: working && !typed,
        })
    }

    /// The key went out as input `typed` of the terminal.
    fn went_out(&self, terminal: &SyncTerminalHandle, typed: u64, now: Instant) {
        terminal.message_queue().keep_all_after_away_stop(now);
        if self.completes {
            terminal.finish_stop(self.kind, typed);
        }
    }
}
