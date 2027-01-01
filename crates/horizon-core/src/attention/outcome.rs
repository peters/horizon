//! The state that one read of a work ledger gives a panel.

use super::AttentionBoard;
use crate::agent_work::{BlockedCause, BlockedKind, TurnLedger, TurnState};
use crate::terminal::{ReportedTurn, TurnReport};

#[derive(Clone)]
pub(super) struct LedgerOutcome {
    pub(super) prompt_id: Option<String>,
    pub(super) updated_at_millis: i64,
    pub(super) state_changed_at_millis: i64,
    pub(super) state: TurnState,
    pub(super) ended_at_millis: Option<i64>,
    pub(super) background_tasks: u32,
    pub(super) blocked_cause: Option<BlockedCause>,
    pub(super) blocked_kind: Option<BlockedKind>,
    pub(super) has_parallel_calls_while_blocked: bool,
    pub(super) open_tool_use_count: usize,
    pub(super) requests: u64,
    pub(super) requested_at_millis: i64,
}

/// Reads `ledger` for attention. A launch that reported no turn shows how the
/// last turn of its session ended before the agent program was started again.
pub(super) fn ledger_outcome(ledger: &TurnLedger) -> LedgerOutcome {
    let resting = ledger.resting();
    let state = resting.map_or_else(|| ledger.shown_state(), |rest| rest.state);
    let state_changed_at_millis = resting.map_or(ledger.state_changed_at_millis, |rest| rest.since_millis);
    let state_at = if state_changed_at_millis > 0 {
        state_changed_at_millis
    } else {
        ledger.updated_at_millis
    };
    let ended_at_millis = match state {
        TurnState::Finished | TurnState::Interrupted | TurnState::Failed => Some(state_at),
        TurnState::Unknown | TurnState::Working | TurnState::Blocked => None,
    };
    LedgerOutcome {
        prompt_id: ledger.prompt_id.clone(),
        updated_at_millis: ledger.updated_at_millis,
        state_changed_at_millis,
        state,
        ended_at_millis,
        background_tasks: ledger.background_tasks,
        blocked_cause: ledger.blocked_cause(),
        blocked_kind: ledger.blocked_kind(),
        has_parallel_calls_while_blocked: ledger.has_parallel_calls_while_blocked(),
        open_tool_use_count: ledger.open_tool_use_count(),
        requests: ledger.requests,
        requested_at_millis: ledger.requested_at_millis,
    }
}

impl AttentionBoard {
    /// What the hooks of the agent in `panel` say about its turn, or `None` while no hook of this launch ran.
    #[must_use]
    pub fn turn_report(&self, panel: &str) -> Option<TurnReport> {
        let held = self
            .panels
            .get(panel)
            .filter(|held| held.hooked && held.observed_at_millis > 0)?;
        let turn = match self.turn_state(panel) {
            TurnState::Blocked if held.open_prompt.answered_at_millis().is_none() => ReportedTurn::Asks,
            TurnState::Blocked | TurnState::Working => ReportedTurn::Works,
            TurnState::Unknown | TurnState::Finished | TurnState::Interrupted | TurnState::Failed => {
                ReportedTurn::Rests
            }
        };
        Some(TurnReport {
            turn,
            updated_at_millis: held.observed_at_millis,
        })
    }
}
