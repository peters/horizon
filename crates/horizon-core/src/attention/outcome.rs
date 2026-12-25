//! The state that one read of a work ledger gives a panel.

use crate::agent_work::{BlockedCause, BlockedKind, TurnLedger, TurnState};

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
