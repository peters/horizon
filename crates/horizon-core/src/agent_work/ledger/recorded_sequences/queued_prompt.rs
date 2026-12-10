use serde_json::json;

use super::{
    BlockedCause, BlockedKind, Expected, HookEvent, INTERACTIVE_FOREIGN_IDLE_ROWS, IdRel, ModeledTurn, P1, P2, PN,
    SessRel, StopReview, TRANSITION_TABLE, TableEvent, TurnEnd, TurnLedger, TurnState, TurnStep, apply_ev,
    apply_recorded, apply_turn_step, ledger_in_state, s1, table_event,
};

pub(super) fn maybe_run_queued_esc(
    ledger: &mut TurnLedger,
    sid: &str,
    pid: String,
    turn_idx: usize,
    turn: &ModeledTurn,
    clock: &mut i64,
) -> String {
    let Some(queued_steps) = turn.queued_esc.as_deref() else {
        return pid;
    };
    if !ledger.queued_prompt || matches!(turn.end, TurnEnd::Interrupt) {
        return pid;
    }
    let next_pid = format!("queued-{turn_idx}");
    for step in queued_steps {
        if matches!(step, TurnStep::QueuedPromptSameId) {
            continue;
        }
        *clock += 10;
        apply_turn_step(ledger, sid, &next_pid, step, *clock);
    }
    next_pid
}

#[test]
fn claude_queued_prompt_after_esc_closes_on_the_new_prompt_id() {
    // Shape from m2-claude.hooks.jsonl entries 5..=8 and Step 0 Case 1 (tool call + queued prompt + Esc).
    let mut ledger = TurnLedger::default();
    let sid = "11111111-1111-4111-8111-111111111111";
    let p1 = "p1-case-1";
    let p2 = "p2-case-1";
    apply_recorded(
        &mut ledger,
        &[
            (
                100,
                json!({"session_id": sid, "hook_event_name": "SessionStart", "source": "startup"}),
            ),
            (
                200,
                json!({"session_id": sid, "prompt_id": p1, "hook_event_name": "UserPromptSubmit"}),
            ),
            (
                300,
                json!({"session_id": sid, "prompt_id": p1, "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_use_id": "toolu_synthetic_01", "tool_input": {"command": "sleep 12 && echo case1_done"}}),
            ),
            (
                400,
                json!({"session_id": sid, "prompt_id": p1, "hook_event_name": "UserPromptSubmit"}),
            ),
        ],
    );
    assert_eq!(ledger.state, TurnState::Working);
    assert_eq!(ledger.prompt_id.as_deref(), Some(p1));
    assert!(ledger.queued_prompt);
    assert_eq!(ledger.open_tool_use_count(), 1);
    assert_eq!(ledger.state_changed_at_millis, 200);
    assert_eq!(ledger.updated_at_millis, 400);

    // Esc emits no hook; queued turn finishes with Stop carrying a fresh prompt_id.
    apply_ev(
        &mut ledger,
        500,
        json!({"session_id": sid, "prompt_id": p2, "hook_event_name": "Stop", "stop_hook_active": false, "background_tasks": []}),
    );
    assert_eq!(ledger.state, TurnState::Finished);
    assert!(ledger.turn_closed);
    assert_eq!(ledger.prompt_id.as_deref(), Some(p2));
    assert_eq!(ledger.previous_prompt_id.as_deref(), Some(p1));
    assert!(!ledger.queued_prompt);
    assert_eq!(ledger.open_tool_use_count(), 0);
    assert!(ledger.open_tool_input_fingerprints.is_empty());
    assert_eq!(ledger.stop_review, StopReview::Clear);
    assert_eq!(ledger.state_changed_at_millis, 500);
    assert_eq!(ledger.updated_at_millis, 500);
}

#[test]
fn claude_queued_prompt_after_stream_esc_closes_on_the_new_prompt_id() {
    // Shape from Step 0 Case 2 (queued prompt + Esc during text streaming, no tool calls).
    let mut ledger = TurnLedger::default();
    let sid = "22222222-2222-4222-8222-222222222222";
    let p1 = "p1-case-2";
    let p2 = "p2-case-2";
    apply_recorded(
        &mut ledger,
        &[
            (
                100,
                json!({"session_id": sid, "hook_event_name": "SessionStart", "source": "startup"}),
            ),
            (
                200,
                json!({"session_id": sid, "prompt_id": p1, "hook_event_name": "UserPromptSubmit"}),
            ),
            (
                300,
                json!({"session_id": sid, "prompt_id": p1, "hook_event_name": "UserPromptSubmit"}),
            ),
        ],
    );
    assert_eq!(ledger.state, TurnState::Working);
    assert!(ledger.queued_prompt);
    assert_eq!(ledger.state_changed_at_millis, 200);

    apply_ev(
        &mut ledger,
        400,
        json!({"session_id": sid, "prompt_id": p2, "hook_event_name": "Stop", "stop_hook_active": false, "background_tasks": []}),
    );
    assert_eq!(ledger.state, TurnState::Finished);
    assert!(ledger.turn_closed);
    assert_eq!(ledger.prompt_id.as_deref(), Some(p2));
    assert_eq!(ledger.previous_prompt_id.as_deref(), Some(p1));
    assert!(!ledger.queued_prompt);
}

#[test]
fn claude_queued_prompt_without_esc_keeps_open_tools_and_closes_on_same_prompt_id() {
    // Shape from m6-claude.hooks.jsonl (M6d) and Step 0 Case 3 (queued prompt, no Esc normal hand-over).
    let mut ledger = TurnLedger::default();
    let sid = "33333333-3333-4333-8333-333333333333";
    let p1 = "p1-case-3";
    apply_recorded(
        &mut ledger,
        &[
            (
                100,
                json!({"session_id": sid, "hook_event_name": "SessionStart", "source": "startup"}),
            ),
            (
                200,
                json!({"session_id": sid, "prompt_id": p1, "hook_event_name": "UserPromptSubmit"}),
            ),
            (
                300,
                json!({"session_id": sid, "prompt_id": p1, "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_use_id": "toolu_synthetic_02", "tool_input": {"command": "sleep 5 && echo case3_done"}}),
            ),
            (
                400,
                json!({"session_id": sid, "prompt_id": p1, "hook_event_name": "UserPromptSubmit"}),
            ),
        ],
    );
    assert_eq!(ledger.state, TurnState::Working);
    assert!(ledger.queued_prompt);
    assert_eq!(
        ledger.open_tool_use_count(),
        1,
        "queued UserPromptSubmit must keep open tool tracking of the running turn"
    );

    apply_recorded(
        &mut ledger,
        &[
            (
                500,
                json!({"session_id": sid, "prompt_id": p1, "hook_event_name": "PostToolUse", "tool_name": "Bash", "tool_use_id": "toolu_synthetic_02"}),
            ),
            (
                600,
                json!({"session_id": sid, "prompt_id": p1, "hook_event_name": "Stop", "stop_hook_active": false, "background_tasks": []}),
            ),
        ],
    );
    assert_eq!(ledger.state, TurnState::Finished);
    assert!(ledger.turn_closed);
    assert_eq!(ledger.prompt_id.as_deref(), Some(p1));
    assert!(!ledger.queued_prompt);
    assert_eq!(ledger.open_tool_use_count(), 0);
}

#[test]
fn claude_two_queued_prompts_after_esc_close_on_the_new_prompt_id() {
    // Shape from Step 0 Case 4 (two queued prompts during a tool call + Esc -> single combined Stop(p2)).
    let mut ledger = TurnLedger::default();
    let sid = "44444444-4444-4444-8444-444444444444";
    let p1 = "p1-case-4";
    let p2 = "p2-case-4";
    apply_recorded(
        &mut ledger,
        &[
            (
                100,
                json!({"session_id": sid, "hook_event_name": "SessionStart", "source": "startup"}),
            ),
            (
                200,
                json!({"session_id": sid, "prompt_id": p1, "hook_event_name": "UserPromptSubmit"}),
            ),
            (
                300,
                json!({"session_id": sid, "prompt_id": p1, "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_use_id": "toolu_synthetic_03", "tool_input": {"command": "sleep 12 && echo case4_done"}}),
            ),
            (
                400,
                json!({"session_id": sid, "prompt_id": p1, "hook_event_name": "UserPromptSubmit"}),
            ),
            (
                450,
                json!({"session_id": sid, "prompt_id": p1, "hook_event_name": "UserPromptSubmit"}),
            ),
        ],
    );
    assert_eq!(ledger.state, TurnState::Working);
    assert!(ledger.queued_prompt);
    assert_eq!(ledger.open_tool_use_count(), 1);
    assert_eq!(ledger.state_changed_at_millis, 200);

    apply_ev(
        &mut ledger,
        550,
        json!({"session_id": sid, "prompt_id": p2, "hook_event_name": "Stop", "stop_hook_active": false, "background_tasks": []}),
    );
    assert_eq!(ledger.state, TurnState::Finished);
    assert!(ledger.turn_closed);
    assert_eq!(ledger.prompt_id.as_deref(), Some(p2));
    assert_eq!(ledger.previous_prompt_id.as_deref(), Some(p1));
    assert!(!ledger.queued_prompt);
    assert_eq!(ledger.open_tool_use_count(), 0);
}

#[test]
fn claude_queued_prompt_after_esc_adopts_tool_and_permission_on_new_prompt_id() {
    // Shape from Step 0 Case 5 (queued prompt + Esc, then queued turn runs Bash and requests permission).
    let mut ledger = TurnLedger::default();
    let sid = "55555555-5555-4555-8555-555555555555";
    let p1 = "p1-case-5";
    let p2 = "p2-case-5";
    apply_recorded(
        &mut ledger,
        &[
            (
                100,
                json!({"session_id": sid, "hook_event_name": "SessionStart", "source": "startup"}),
            ),
            (
                200,
                json!({"session_id": sid, "prompt_id": p1, "hook_event_name": "UserPromptSubmit"}),
            ),
            (
                300,
                json!({"session_id": sid, "prompt_id": p1, "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_use_id": "toolu_synthetic_04", "tool_input": {"command": "sleep 12 && echo case5_done"}}),
            ),
            (
                400,
                json!({"session_id": sid, "prompt_id": p1, "hook_event_name": "UserPromptSubmit"}),
            ),
        ],
    );
    assert!(ledger.queued_prompt);
    assert_eq!(ledger.open_tool_use_count(), 1);

    // PreToolUse(p2) adopts p2, clears the abandoned tool of p1, records the new tool, and updates timestamps.
    apply_ev(
        &mut ledger,
        500,
        json!({"session_id": sid, "prompt_id": p2, "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_use_id": "toolu_synthetic_05", "tool_input": {"command": "python3 -c \"print('tide_perm')\""}}),
    );
    assert_eq!(ledger.state, TurnState::Working);
    assert_eq!(ledger.prompt_id.as_deref(), Some(p2));
    assert_eq!(ledger.previous_prompt_id.as_deref(), Some(p1));
    assert!(!ledger.queued_prompt);
    assert_eq!(ledger.open_tool_use_count(), 1);
    assert_eq!(ledger.state_changed_at_millis, 500);
    assert_eq!(ledger.updated_at_millis, 500);

    // Id-less PermissionRequest(p2) correlates uniquely to toolu_2 because abandoned toolu_1 was cleared.
    apply_ev(
        &mut ledger,
        550,
        json!({"session_id": sid, "prompt_id": p2, "hook_event_name": "PermissionRequest", "tool_name": "Bash", "tool_input": {"command": "python3 -c \"print('tide_perm')\""}}),
    );
    assert_eq!(ledger.state, TurnState::Blocked);
    assert_eq!(ledger.blocked_cause(), Some(BlockedCause::Permission));
    assert_eq!(ledger.blocked_kind(), Some(BlockedKind::PermissionRequest));
    assert_eq!(ledger.blocked_tool_use_id(), Some("toolu_synthetic_05"));

    // Allow -> PostToolUse(p2) clears Blocked cleanly back to Working.
    apply_ev(
        &mut ledger,
        650,
        json!({"session_id": sid, "prompt_id": p2, "hook_event_name": "PostToolUse", "tool_name": "Bash", "tool_use_id": "toolu_synthetic_05"}),
    );
    assert_eq!(ledger.state, TurnState::Working);
    assert_eq!(ledger.blocked_cause(), None);
    assert_eq!(ledger.open_tool_use_count(), 0);

    // Stop(p2) finishes the queued turn cleanly.
    apply_ev(
        &mut ledger,
        750,
        json!({"session_id": sid, "prompt_id": p2, "hook_event_name": "Stop", "stop_hook_active": false, "background_tasks": []}),
    );
    assert_eq!(ledger.state, TurnState::Finished);
    assert!(ledger.turn_closed);
    assert_eq!(ledger.prompt_id.as_deref(), Some(p2));
    assert!(!ledger.queued_prompt);
}

#[test]
fn queued_prompt_adoption_controls_reject_unqueued_previous_subagent_interrupt_and_missing_ids() {
    // 1. Stop(p2) without a prior queued UPS stays Working.
    let mut unqueued = ledger_in_state(TurnState::Working);
    let before = unqueued.clone();
    apply_ev(
        &mut unqueued,
        100,
        json!({"session_id": "s1", "prompt_id": "p2", "hook_event_name": "Stop"}),
    );
    assert_eq!(unqueued, before);

    // 2. Stop(previous_prompt_id) stays Working even when queued_prompt is true.
    let mut prev = TurnLedger::default();
    apply_recorded(
        &mut prev,
        &[
            (
                10,
                json!({"session_id": "s1", "hook_event_name": "SessionStart", "source": "startup"}),
            ),
            (
                20,
                json!({"session_id": "s1", "prompt_id": "p1", "hook_event_name": "UserPromptSubmit"}),
            ),
            (
                30,
                json!({"session_id": "s1", "prompt_id": "p1", "hook_event_name": "Stop"}),
            ),
            (
                40,
                json!({"session_id": "s1", "prompt_id": "p2", "hook_event_name": "UserPromptSubmit"}),
            ),
            (
                50,
                json!({"session_id": "s1", "prompt_id": "p2", "hook_event_name": "UserPromptSubmit"}),
            ),
        ],
    );
    assert_eq!(prev.previous_prompt_id.as_deref(), Some("p1"));
    assert!(prev.queued_prompt);
    let before_prev = prev.clone();
    for name in ["Stop", "StopFailure", "PreToolUse", "PermissionRequest", "PostToolUse"] {
        apply_ev(
            &mut prev,
            60,
            json!({"session_id": "s1", "prompt_id": "p1", "hook_event_name": name, "tool_name": "Bash", "tool_use_id": "t1"}),
        );
        assert_eq!(prev, before_prev, "late {name}(previous_prompt_id) must be ignored");
    }

    // 3. Sub-agent events with a fresh prompt_id never adopt a queued prompt.
    let mut sub = ledger_in_state(TurnState::Working);
    apply_ev(
        &mut sub,
        50,
        json!({"session_id": "s1", "prompt_id": "p1", "hook_event_name": "UserPromptSubmit"}),
    );
    assert!(sub.queued_prompt);
    let before_sub = sub.clone();
    for name in [
        "PreToolUse",
        "PostToolUse",
        "PostToolUseFailure",
        "PermissionRequest",
        "Elicitation",
        "ElicitationResult",
        "Stop",
        "StopFailure",
    ] {
        apply_ev(
            &mut sub,
            100,
            json!({"session_id": "s1", "prompt_id": "p2", "agent_id": "sub-1", "hook_event_name": name, "tool_name": "Bash", "tool_use_id": "t2"}),
        );
        assert_eq!(sub, before_sub, "sub-agent {name}(p2) must not adopt queued prompt");
    }

    // 4. Interrupt, empty prompt_id, and missing prompt_id never adopt a queued prompt.
    let mut ctrl = before_sub.clone();
    for payload in [
        json!({"session_id": "s1", "prompt_id": "p2", "hook_event_name": "Interrupt"}),
        json!({"session_id": "s1", "prompt_id": "", "hook_event_name": "Stop"}),
        json!({"session_id": "s1", "hook_event_name": "Stop"}),
    ] {
        apply_ev(&mut ctrl, 100, payload);
        assert_eq!(ctrl, before_sub);
    }
}

#[test]
fn queued_ups_keeps_open_tool_uses_blocked_state_and_timestamp_and_permission_adopts_new_id() {
    let mut ledger = TurnLedger::default();
    apply_recorded(
        &mut ledger,
        &[
            (
                10,
                json!({"session_id": "s1", "hook_event_name": "SessionStart", "source": "startup"}),
            ),
            (
                20,
                json!({"session_id": "s1", "prompt_id": "p1", "hook_event_name": "UserPromptSubmit"}),
            ),
            (
                30,
                json!({"session_id": "s1", "prompt_id": "p1", "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_use_id": "b1", "tool_input": {"command": "echo hi"}}),
            ),
            (
                40,
                json!({"session_id": "s1", "prompt_id": "p1", "hook_event_name": "PermissionRequest", "tool_name": "Bash", "tool_input": {"command": "echo hi"}}),
            ),
        ],
    );
    assert_eq!(ledger.state, TurnState::Blocked);
    assert_eq!(ledger.blocked_cause(), Some(BlockedCause::Permission));
    assert_eq!(ledger.blocked_kind(), Some(BlockedKind::PermissionRequest));
    assert_eq!(ledger.blocked_tool_use_id(), Some("b1"));
    assert_eq!(ledger.open_tool_use_count(), 1);
    assert_eq!(ledger.state_changed_at_millis, 40);

    // Queued UPS(p1) while Blocked sets queued_prompt, preserves Blocked, open tools, and state_changed_at_millis.
    apply_ev(
        &mut ledger,
        50,
        json!({"session_id": "s1", "prompt_id": "p1", "hook_event_name": "UserPromptSubmit"}),
    );
    assert!(ledger.queued_prompt);
    assert_eq!(ledger.state, TurnState::Blocked);
    assert_eq!(ledger.blocked_cause(), Some(BlockedCause::Permission));
    assert_eq!(ledger.blocked_kind(), Some(BlockedKind::PermissionRequest));
    assert_eq!(ledger.blocked_tool_use_id(), Some("b1"));
    assert_eq!(ledger.open_tool_use_count(), 1);
    assert_eq!(ledger.state_changed_at_millis, 40);
    assert_eq!(ledger.updated_at_millis, 50);

    // PermissionRequest(p2) after a queued UPS adopts p2, clears b1, and blocks on p2.
    apply_ev(
        &mut ledger,
        60,
        json!({"session_id": "s1", "prompt_id": "p2", "hook_event_name": "PermissionRequest", "tool_name": "Edit", "tool_use_id": "e2"}),
    );
    assert_eq!(ledger.state, TurnState::Blocked);
    assert_eq!(ledger.prompt_id.as_deref(), Some("p2"));
    assert_eq!(ledger.previous_prompt_id.as_deref(), Some("p1"));
    assert!(!ledger.queued_prompt);
    assert_eq!(ledger.blocked_cause(), Some(BlockedCause::Permission));
    assert_eq!(ledger.blocked_tool_use_id(), Some("e2"));
    assert_eq!(ledger.open_tool_use_count(), 0);
    assert_eq!(ledger.state_changed_at_millis, 60);
    assert_eq!(ledger.updated_at_millis, 60);
}

#[test]
fn queued_prompt_does_not_weaken_foreign_session_or_interactive_evidence_rules() {
    let mut ledger = ledger_in_state(TurnState::Working);
    apply_ev(
        &mut ledger,
        50,
        json!({"session_id": "s1", "prompt_id": "p1", "hook_event_name": "UserPromptSubmit"}),
    );
    assert!(ledger.queued_prompt);
    let before = ledger.clone();

    // While open with queued_prompt=true, foreign sessions are still refused even with interactive evidence.
    for interactive in [false, true] {
        for payload in [
            json!({"session_id": "s2", "hook_event_name": "SessionStart", "source": "startup"}),
            json!({"session_id": "s2", "prompt_id": "p2", "hook_event_name": "UserPromptSubmit"}),
            json!({"session_id": "s2", "prompt_id": "p2", "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_use_id": "t2"}),
            json!({"session_id": "s2", "prompt_id": "p2", "hook_event_name": "Stop"}),
        ] {
            let mut ev: HookEvent = serde_json::from_value(payload).expect("foreign event");
            ev.from_interactive_session = interactive;
            assert!(!ledger.accepts_session(&ev));
            ledger.apply(&ev, 100);
            assert_eq!(ledger, before);
        }
    }

    // After Stop(p2) closes the queued turn, idle non-interactive foreign sessions remain refused.
    apply_ev(
        &mut ledger,
        110,
        json!({"session_id": "s1", "prompt_id": "p2", "hook_event_name": "Stop"}),
    );
    assert_eq!(ledger.state, TurnState::Finished);
    assert!(!ledger.queued_prompt);
    let closed = ledger.clone();
    for payload in [
        json!({"session_id": "nested-exec", "hook_event_name": "SessionStart", "source": "startup"}),
        json!({"session_id": "nested-exec", "prompt_id": "pn", "hook_event_name": "UserPromptSubmit"}),
    ] {
        let ev: HookEvent = serde_json::from_value(payload).expect("non-interactive foreign event");
        assert!(!ev.from_interactive_session);
        assert!(!ledger.accepts_session(&ev));
        ledger.apply(&ev, 120);
        assert_eq!(ledger, closed);
    }
}

// Explicit rows for open states (`Working` and `Blocked`) with `queued_prompt = true`,
// `previous_prompt_id = None`, `from_subagent = false`, and `SessRel::Same`.
// Every row of both open states x all 12 events is listed with no wildcard arm.
#[rustfmt::skip]
const QUEUED_OWN_OPEN_ROWS: &[(TurnState, TableEvent, [Expected; 3], [bool; 3])] = {
    use TableEvent::{
        Elicitation as Elic, ElicitationResult as ElicRes, Interrupt as Intr, PermissionRequest as Perm,
        PostToolUse as Post, PostToolUseFailure as PostFail, PreToolUse as Pre, SessionEnd as End,
        SessionStart as Start, Stop, StopFailure as StopFail, UserPromptSubmit as Ups,
    };
    use TurnState::{Blocked as B, Failed as X, Finished as F, Interrupted as I, Unknown as U, Working as W};
    &[
        // Working (s1, Some("p1"), false; queued_prompt = true)
        (W, Start,    [s1(U, PN, false), s1(U, PN, false), s1(U, PN, false)], [false, false, false]),
        (W, Ups,      [s1(W, P1, false), s1(W, P2, false), s1(U, PN, false)], [true,  false, false]),
        (W, End,      [s1(W, P1, false), s1(W, P1, false), s1(W, P1, false)], [true,  true,  true]),
        (W, Stop,     [s1(F, P1, true),  s1(F, P2, true),  s1(W, P1, false)], [false, false, true]),
        (W, StopFail, [s1(X, P1, true),  s1(X, P2, true),  s1(W, P1, false)], [false, false, true]),
        (W, Intr,     [s1(I, P1, true),  s1(W, P1, false), s1(W, P1, false)], [false, true,  true]),
        (W, Pre,      [s1(W, P1, false), s1(W, P2, false), s1(W, P1, false)], [true,  false, true]),
        (W, Post,     [s1(W, P1, false), s1(W, P2, false), s1(W, P1, false)], [true,  false, true]),
        (W, PostFail, [s1(W, P1, false), s1(W, P2, false), s1(W, P1, false)], [true,  false, true]),
        (W, Perm,     [s1(B, P1, false), s1(B, P2, false), s1(W, P1, false)], [true,  false, true]),
        (W, Elic,     [s1(B, P1, false), s1(B, P2, false), s1(W, P1, false)], [true,  false, true]),
        (W, ElicRes,  [s1(W, P1, false), s1(W, P2, false), s1(W, P1, false)], [true,  false, true]),
        // Blocked (s1, Some("p1"), false; pending "t-block"; queued_prompt = true)
        (B, Start,    [s1(U, PN, false), s1(U, PN, false), s1(U, PN, false)], [false, false, false]),
        (B, Ups,      [s1(B, P1, false), s1(W, P2, false), s1(U, PN, false)], [true,  false, false]),
        (B, End,      [s1(B, P1, false), s1(B, P1, false), s1(B, P1, false)], [true,  true,  true]),
        (B, Stop,     [s1(F, P1, true),  s1(F, P2, true),  s1(B, P1, false)], [false, false, true]),
        (B, StopFail, [s1(X, P1, true),  s1(X, P2, true),  s1(B, P1, false)], [false, false, true]),
        (B, Intr,     [s1(I, P1, true),  s1(B, P1, false), s1(B, P1, false)], [false, true,  true]),
        (B, Pre,      [s1(B, P1, false), s1(W, P2, false), s1(B, P1, false)], [true,  false, true]),
        (B, Post,     [s1(W, P1, false), s1(W, P2, false), s1(B, P1, false)], [true,  false, true]),
        (B, PostFail, [s1(W, P1, false), s1(W, P2, false), s1(B, P1, false)], [true,  false, true]),
        (B, Perm,     [s1(B, P1, false), s1(B, P2, false), s1(B, P1, false)], [true,  false, true]),
        (B, Elic,     [s1(B, P1, false), s1(B, P2, false), s1(B, P1, false)], [true,  false, true]),
        (B, ElicRes,  [s1(W, P1, false), s1(W, P2, false), s1(B, P1, false)], [true,  false, true]),
    ]
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QueuedGuard {
    FreshId,
    PreviousId,
    Subagent,
}

fn queued_row_for(state: TurnState, event: TableEvent) -> ([Expected; 3], [bool; 3]) {
    let (_, _, outcomes, queued) = QUEUED_OWN_OPEN_ROWS
        .iter()
        .copied()
        .find(|&(s, e, _, _)| s == state && e == event)
        .expect("QUEUED_OWN_OPEN_ROWS must cover every open state x event");
    (outcomes, queued)
}

fn expected_queued_without_adoption(
    state: TurnState,
    event: TableEvent,
    sess_rel: SessRel,
    id_rel: IdRel,
    expected: Expected,
) -> bool {
    if sess_rel == SessRel::Other {
        return expected.session_id == "s1";
    }
    match event {
        TableEvent::SessionStart => false,
        TableEvent::UserPromptSubmit => id_rel == IdRel::Same,
        TableEvent::Stop | TableEvent::StopFailure | TableEvent::Interrupt => id_rel != IdRel::Same,
        TableEvent::SessionEnd
        | TableEvent::PreToolUse
        | TableEvent::PostToolUse
        | TableEvent::PostToolUseFailure
        | TableEvent::PermissionRequest
        | TableEvent::Elicitation
        | TableEvent::ElicitationResult => {
            matches!(state, TurnState::Working | TurnState::Blocked)
        }
    }
}

#[test]
fn queued_prompt_transition_table_is_total() {
    assert_eq!(QUEUED_OWN_OPEN_ROWS.len(), 2 * TableEvent::ALL.len());
    let mut seen_open = Vec::with_capacity(QUEUED_OWN_OPEN_ROWS.len());
    for &(state, event, _, _) in QUEUED_OWN_OPEN_ROWS {
        assert!(!seen_open.contains(&(state, event)));
        seen_open.push((state, event));
    }

    for &(state, event, sess_rel, base_outcomes) in TRANSITION_TABLE {
        let interactive_outcomes = INTERACTIVE_FOREIGN_IDLE_ROWS
            .iter()
            .find(|&&(s, e, r, _)| s == state && e == event && r == sess_rel)
            .map_or(base_outcomes, |&(_, _, _, outcomes)| outcomes);
        let is_open = matches!(state, TurnState::Working | TurnState::Blocked);
        let guards: &[QueuedGuard] = if is_open {
            &[QueuedGuard::FreshId, QueuedGuard::PreviousId, QueuedGuard::Subagent]
        } else {
            &[QueuedGuard::FreshId]
        };

        for &guard in guards {
            for (interactive, non_adopt_outcomes) in [(false, base_outcomes), (true, interactive_outcomes)] {
                let (outcomes, queued_after) = if is_open && sess_rel == SessRel::Same && guard == QueuedGuard::FreshId
                {
                    queued_row_for(state, event)
                } else {
                    let q = [
                        expected_queued_without_adoption(state, event, sess_rel, IdRel::Same, non_adopt_outcomes[0]),
                        expected_queued_without_adoption(state, event, sess_rel, IdRel::Other, non_adopt_outcomes[1]),
                        expected_queued_without_adoption(state, event, sess_rel, IdRel::Missing, non_adopt_outcomes[2]),
                    ];
                    (non_adopt_outcomes, q)
                };
                for ((id_rel, expected), expect_queued) in [
                    (IdRel::Same, outcomes[0]),
                    (IdRel::Other, outcomes[1]),
                    (IdRel::Missing, outcomes[2]),
                ]
                .into_iter()
                .zip(queued_after)
                {
                    let mut ledger = ledger_in_state(state);
                    if is_open {
                        // Reach queued_prompt = true via the real queued UPS(p1) transition.
                        apply_ev(
                            &mut ledger,
                            50,
                            json!({"session_id": "s1", "prompt_id": "p1", "hook_event_name": "UserPromptSubmit"}),
                        );
                        assert!(ledger.queued_prompt);
                    } else {
                        // Even a manually corrupted closed record with queued_prompt=true must never adopt.
                        ledger.queued_prompt = true;
                    }
                    if guard == QueuedGuard::PreviousId {
                        ledger.previous_prompt_id = Some("p2".to_owned());
                    }
                    let mut ev = table_event(event, id_rel, sess_rel);
                    ev.from_interactive_session = interactive;
                    ev.from_subagent = guard == QueuedGuard::Subagent;
                    let expected_accepted = sess_rel == SessRel::Same || expected.session_id == "s2";
                    assert_eq!(
                        ledger.accepts_session(&ev),
                        expected_accepted,
                        "accepts_session mismatch for ({state:?}, {event:?}, {id_rel:?}, {sess_rel:?}, interactive={interactive}, guard={guard:?})"
                    );
                    ledger.apply(&ev, 100);
                    assert_eq!(
                        (
                            ledger.state,
                            ledger.session_id.as_str(),
                            ledger.prompt_id.as_deref(),
                            ledger.turn_closed,
                        ),
                        (
                            expected.state,
                            expected.session_id,
                            expected.prompt_id,
                            expected.turn_closed,
                        ),
                        "mismatch for ({state:?}, {event:?}, {id_rel:?}, {sess_rel:?}, interactive={interactive}, guard={guard:?})"
                    );
                    if is_open {
                        assert_eq!(
                            ledger.queued_prompt, expect_queued,
                            "queued_prompt mismatch for ({state:?}, {event:?}, {id_rel:?}, {sess_rel:?}, interactive={interactive}, guard={guard:?})"
                        );
                    }
                }
            }
        }
    }
}
