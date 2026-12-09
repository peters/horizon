use super::super::{Attention, AttentionBoard, TerminalStateObservation};
use crate::PanelAgentState;
use crate::agent_work::{BlockedKind, HookEvent, TurnLedger, TurnState};
use horizon_conversation::{InterruptMarker, InterruptMarkerKind, PermissionPromptForm};

fn idle_observation() -> TerminalStateObservation {
    TerminalStateObservation {
        panel_state: PanelAgentState::WaitingForInput,
        settled: true,
        terminal_working: false,
        title_working: false,
        interrupt_marker: None,
    }
}

fn permission_observation(option_count: usize) -> TerminalStateObservation {
    TerminalStateObservation {
        panel_state: PanelAgentState::PermissionOpen(PermissionPromptForm::Parsed {
            option_count,
            has_default: false,
        }),
        settled: true,
        terminal_working: false,
        title_working: false,
        interrupt_marker: None,
    }
}

fn interrupted_observation(kind: InterruptMarkerKind, line_id: u64) -> TerminalStateObservation {
    TerminalStateObservation {
        panel_state: PanelAgentState::WaitingForInput,
        settled: true,
        terminal_working: false,
        title_working: false,
        interrupt_marker: Some(InterruptMarker { kind, line_id }),
    }
}

fn reconcile_obs_after_fresh_read(
    board: &mut AttentionBoard,
    panel: &str,
    unchanged_ledger: &TurnLedger,
    observation: TerminalStateObservation,
    idle_at: i64,
    read_at: i64,
) -> bool {
    if board.reconcile_terminal_state(panel, observation, idle_at) {
        return true;
    }
    let Some(seq) = board.begin_fresh_ledger_read() else {
        return false;
    };
    let _ = board.observe_ledger(panel, unchanged_ledger, read_at);
    board.finish_fresh_ledger_read(seq);
    board.reconcile_terminal_state(panel, observation, read_at)
}

fn parse_hook(value: serde_json::Value) -> HookEvent {
    serde_json::from_value(value).expect("hook event")
}

fn pre_bash(id: &str, command: &str) -> HookEvent {
    parse_hook(serde_json::json!({
        "session_id": "s1",
        "prompt_id": "p1",
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_use_id": id,
        "tool_input": {"command": command}
    }))
}

fn perm_bash(command: &str, description: &str) -> HookEvent {
    parse_hook(serde_json::json!({
        "session_id": "s1",
        "prompt_id": "p1",
        "hook_event_name": "PermissionRequest",
        "tool_name": "Bash",
        "tool_input": {"command": command, "description": description}
    }))
}

fn post_bash(id: &str) -> HookEvent {
    parse_hook(serde_json::json!({
        "session_id": "s1",
        "prompt_id": "p1",
        "hook_event_name": "PostToolUse",
        "tool_name": "Bash",
        "tool_use_id": id
    }))
}

#[test]
fn reconcile_blocked_with_parallel_permission_requests_and_one_answered() {
    let mut board = AttentionBoard::default();
    let mut ledger = TurnLedger::default();

    ledger.apply(
        &parse_hook(serde_json::json!({
            "session_id": "s1", "prompt_id": "p1", "hook_event_name": "UserPromptSubmit"
        })),
        100,
    );
    ledger.apply(&pre_bash("exec-1", "cargo test"), 110);
    ledger.apply(&pre_bash("exec-2", "rm -rf /tmp/build"), 120);

    // First id-less permission request correlates to exec-1 while exec-2 is still running.
    ledger.apply(&perm_bash("cargo test", "Run tests"), 130);
    assert_eq!(ledger.state, TurnState::Blocked);
    assert_eq!(ledger.blocked_kind(), Some(BlockedKind::PermissionRequest));
    assert!(ledger.has_parallel_calls_while_blocked());

    board.observe_ledger("codex", &ledger, 130);
    assert_eq!(board.state("codex"), Attention::NeedsYou);
    assert!(!board.reconcile_terminal_state("codex", permission_observation(2), 140));
    assert!(!reconcile_obs_after_fresh_read(
        &mut board,
        "codex",
        &ledger,
        idle_observation(),
        150,
        160,
    ));
    assert_eq!(board.state("codex"), Attention::NeedsYou);

    // Second id-less permission request correlates to exec-2 so both calls are blocked.
    ledger.apply(&perm_bash("rm -rf /tmp/build", "Clean build"), 170);
    assert!(ledger.has_parallel_calls_while_blocked());
    board.observe_ledger("codex", &ledger, 170);
    assert!(!board.reconcile_terminal_state("codex", permission_observation(2), 180));
    assert!(!reconcile_obs_after_fresh_read(
        &mut board,
        "codex",
        &ledger,
        idle_observation(),
        190,
        200,
    ));
    assert_eq!(board.state("codex"), Attention::NeedsYou);

    // Answering exec-1 leaves exec-2 as the sole blocked call; earlier screen observation
    // must not clear exec-2 without observing exec-2's prompt first.
    ledger.apply(&post_bash("exec-1"), 210);
    assert_eq!(ledger.state, TurnState::Blocked);
    assert_eq!(ledger.blocked_kind(), Some(BlockedKind::PermissionRequest));
    assert!(!ledger.has_parallel_calls_while_blocked());
    board.observe_ledger("codex", &ledger, 210);
    assert_eq!(board.state("codex"), Attention::NeedsYou);
    assert!(!reconcile_obs_after_fresh_read(
        &mut board,
        "codex",
        &ledger,
        idle_observation(),
        220,
        230,
    ));
    assert_eq!(board.state("codex"), Attention::NeedsYou);

    // Once exec-2's prompt is positively observed and dismissed, reconciliation clears it.
    assert!(!board.reconcile_terminal_state("codex", permission_observation(2), 240));
    assert!(reconcile_obs_after_fresh_read(
        &mut board,
        "codex",
        &ledger,
        idle_observation(),
        250,
        260,
    ));
    assert_eq!(board.state("codex"), Attention::Idle);
}

#[test]
fn reconcile_esc_with_two_parallel_tools() {
    // Part A: Two parallel tools running (Working), Esc prints a positive ToolInterrupted marker.
    let mut board = AttentionBoard::default();
    let mut running = TurnLedger::default();
    running.apply(
        &parse_hook(serde_json::json!({
            "session_id": "s1", "prompt_id": "p1", "hook_event_name": "UserPromptSubmit"
        })),
        100,
    );
    running.apply(&pre_bash("exec-1", "sleep 10"), 110);
    running.apply(&pre_bash("exec-2", "sleep 20"), 120);
    board.observe_ledger("claude", &running, 120);
    assert_eq!(board.state("claude"), Attention::Working);
    assert!(reconcile_obs_after_fresh_read(
        &mut board,
        "claude",
        &running,
        interrupted_observation(InterruptMarkerKind::ToolInterrupted, 42),
        150,
        160,
    ));
    assert_eq!(board.state("claude"), Attention::Idle);

    // Part B: Two parallel tools with exec-1 blocked and exec-2 running.
    // Esc without a hook does not clear Blocked while exec-2 is open;
    // PostToolUseFailure(is_interrupt: true) on exec-1 closes the turn as Interrupted.
    let mut board_b = AttentionBoard::default();
    let mut blocked = running.clone();
    blocked.apply(&perm_bash("sleep 10", "Sleep"), 130);
    board_b.observe_ledger("claude", &blocked, 130);
    assert_eq!(board_b.state("claude"), Attention::NeedsYou);
    assert!(!board_b.reconcile_terminal_state("claude", permission_observation(2), 140));
    assert!(!reconcile_obs_after_fresh_read(
        &mut board_b,
        "claude",
        &blocked,
        interrupted_observation(InterruptMarkerKind::ToolInterrupted, 50),
        150,
        160,
    ));
    assert_eq!(board_b.state("claude"), Attention::NeedsYou);

    blocked.apply(
        &parse_hook(serde_json::json!({
            "session_id": "s1",
            "prompt_id": "p1",
            "hook_event_name": "PostToolUseFailure",
            "tool_name": "Bash",
            "tool_use_id": "exec-1",
            "is_interrupt": true
        })),
        170,
    );
    assert_eq!(blocked.state, TurnState::Interrupted);
    assert!(board_b.observe_ledger("claude", &blocked, 170));
    board_b.note_focused("claude", 170);
    assert_eq!(board_b.state("claude"), Attention::Idle);
}

#[test]
fn auto_reviewed_codex_permission_stays_working_and_advances_interrupt_baseline() {
    let mut board = AttentionBoard::default();
    let mut ledger = TurnLedger::default();

    ledger.apply(
        &parse_hook(serde_json::json!({
            "session_id": "s1", "prompt_id": "p1", "hook_event_name": "UserPromptSubmit"
        })),
        100,
    );
    board.observe_ledger("codex", &ledger, 100);
    // Record an existing interrupt marker at line 10 before the auto-reviewed permission arrives.
    assert!(!board.reconcile_terminal_state(
        "codex",
        TerminalStateObservation {
            panel_state: PanelAgentState::Working,
            settled: true,
            terminal_working: true,
            title_working: true,
            interrupt_marker: Some(InterruptMarker {
                kind: InterruptMarkerKind::ToolInterrupted,
                line_id: 10,
            }),
        },
        120,
    ));

    ledger.apply(&pre_bash("exec-1", "git push"), 150);
    let mut auto_perm = perm_bash("git push", "Push branch");
    auto_perm.reviewed_by_agent = true;
    ledger.apply(&auto_perm, 200);

    assert_eq!(ledger.state, TurnState::Working);
    assert_eq!(ledger.blocked_cause(), None);
    assert_eq!(ledger.blocked_kind(), None);
    assert_eq!(ledger.updated_at_millis, 200);
    assert_eq!(ledger.state_changed_at_millis, 100);

    board.observe_ledger("codex", &ledger, 200);
    assert_eq!(board.state("codex"), Attention::Working);

    // No prompt ever appears and the old line-10 marker cannot clear Working because
    // turn_baseline_interrupt_line advanced to 10 on the auto-reviewed PermissionRequest.
    assert!(!reconcile_obs_after_fresh_read(
        &mut board,
        "codex",
        &ledger,
        idle_observation(),
        210,
        220,
    ));
    assert!(!reconcile_obs_after_fresh_read(
        &mut board,
        "codex",
        &ledger,
        interrupted_observation(InterruptMarkerKind::ToolInterrupted, 10),
        230,
        240,
    ));
    assert_eq!(board.state("codex"), Attention::Working);

    // A strictly newer interrupt marker after the auto-reviewed permission clears Working.
    assert!(reconcile_obs_after_fresh_read(
        &mut board,
        "codex",
        &ledger,
        interrupted_observation(InterruptMarkerKind::ToolInterrupted, 25),
        250,
        260,
    ));
    assert_eq!(board.state("codex"), Attention::Idle);
}
