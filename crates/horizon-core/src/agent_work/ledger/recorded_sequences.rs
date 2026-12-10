use proptest::prelude::*;
use serde_json::{Value, json};

use super::{BlockedCause, BlockedKind, HookEvent, StopReview, TurnLedger, TurnState};

mod new_session;
mod queued_prompt;

fn apply_recorded(ledger: &mut TurnLedger, events: &[(i64, Value)]) {
    for (at, payload) in events {
        let event: HookEvent = serde_json::from_value(payload.clone()).expect("recorded hook event");
        ledger.apply(&event, *at);
    }
}

fn apply_ev(ledger: &mut TurnLedger, at: i64, payload: Value) {
    let event: HookEvent = serde_json::from_value(payload).expect("recorded hook event");
    ledger.apply(&event, at);
}

#[test]
fn codex_interrupt_after_denied_permission_closes_as_interrupted() {
    // Shape from m4-codex.hooks.jsonl entries 8..=13 (denied permission prompt).
    let mut ledger = TurnLedger::default();
    let sid = "01a25d9a-6224-79e1-ad44-bf9103925def";
    let tid = "01a25d9a-91d2-7d21-bfa2-8acaaa25f040";
    apply_recorded(
        &mut ledger,
        &[
            (
                100,
                json!({"session_id": sid, "hook_event_name": "SessionStart", "source": "startup"}),
            ),
            (
                200,
                json!({"session_id": sid, "turn_id": tid, "hook_event_name": "UserPromptSubmit"}),
            ),
            (
                300,
                json!({"session_id": sid, "turn_id": tid, "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_use_id": "exec-sandbox-1", "tool_input": {"command": "echo codex-deny-key"}}),
            ),
            (
                400,
                json!({"session_id": sid, "turn_id": tid, "hook_event_name": "PostToolUse", "tool_name": "Bash", "tool_use_id": "exec-sandbox-1", "tool_input": {"command": "echo codex-deny-key"}}),
            ),
            (
                500,
                json!({"session_id": sid, "turn_id": tid, "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_use_id": "exec-escalated-2", "tool_input": {"command": "echo codex-deny-key"}}),
            ),
            (
                600,
                json!({"session_id": sid, "turn_id": tid, "hook_event_name": "PermissionRequest", "tool_name": "Bash", "tool_input": {"command": "echo codex-deny-key", "description": "Run outside sandbox"}}),
            ),
        ],
    );
    assert_eq!(ledger.state, TurnState::Blocked);
    assert_eq!(ledger.blocked_cause(), Some(BlockedCause::Permission));
    assert_eq!(ledger.blocked_kind(), Some(BlockedKind::PermissionRequest));

    apply_recorded(
        &mut ledger,
        &[(
            700,
            json!({"session_id": sid, "turn_id": tid, "hook_event_name": "Interrupt"}),
        )],
    );
    assert_eq!(ledger.state, TurnState::Interrupted);
    assert!(ledger.turn_closed);
    assert_eq!(ledger.blocked_cause(), None);
    assert_eq!(ledger.blocked_kind(), None);
    assert!(ledger.pending_questions.is_empty());
    assert_eq!(ledger.open_tool_use_count(), 0);
    assert!(ledger.open_tool_input_fingerprints.is_empty());
    assert!(ledger.interrupted_while_blocked);
    assert_eq!(ledger.stop_review, StopReview::Vetoed);
}

#[test]
fn codex_interrupt_after_parallel_permission_requests_closes_as_interrupted() {
    // Shape from m4-codex.hooks.jsonl entries 25..=28 (two parallel requests) followed by Interrupt.
    let mut ledger = TurnLedger::default();
    let sid = "01a25d9a-6224-79e1-ad44-bf9103925def";
    let tid = "01a25d9a-e256-7dd0-833f-ce1026e623b8";
    apply_recorded(
        &mut ledger,
        &[
            (
                100,
                json!({"session_id": sid, "hook_event_name": "SessionStart", "source": "startup"}),
            ),
            (
                200,
                json!({"session_id": sid, "turn_id": tid, "hook_event_name": "UserPromptSubmit"}),
            ),
            (
                300,
                json!({"session_id": sid, "turn_id": tid, "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_use_id": "exec-par-2", "tool_input": {"command": "echo cpar-two"}}),
            ),
            (
                310,
                json!({"session_id": sid, "turn_id": tid, "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_use_id": "exec-par-1", "tool_input": {"command": "echo cpar-one"}}),
            ),
            (
                320,
                json!({"session_id": sid, "turn_id": tid, "hook_event_name": "PermissionRequest", "tool_name": "Bash", "tool_input": {"command": "echo cpar-two", "description": "Run cpar-two"}}),
            ),
            (
                330,
                json!({"session_id": sid, "turn_id": tid, "hook_event_name": "PermissionRequest", "tool_name": "Bash", "tool_input": {"command": "echo cpar-one", "description": "Run cpar-one"}}),
            ),
        ],
    );
    assert_eq!(ledger.state, TurnState::Blocked);
    assert_eq!(ledger.pending_questions.len(), 2);
    assert_eq!(ledger.open_tool_use_count(), 2);

    apply_recorded(
        &mut ledger,
        &[(
            400,
            json!({"session_id": sid, "turn_id": tid, "hook_event_name": "Interrupt"}),
        )],
    );
    assert_eq!(ledger.state, TurnState::Interrupted);
    assert!(ledger.turn_closed);
    assert_eq!(ledger.blocked_cause(), None);
    assert_eq!(ledger.blocked_kind(), None);
    assert!(ledger.pending_questions.is_empty());
    assert_eq!(ledger.open_tool_use_count(), 0);
    assert!(ledger.open_tool_input_fingerprints.is_empty());
    assert!(ledger.interrupted_while_blocked);
}

#[test]
fn codex_interrupt_after_declined_question_closes_as_interrupted() {
    // Shape from m5-codex-decline.hooks.jsonl (declined request_user_input).
    let mut ledger = TurnLedger::default();
    let sid = "01a25d9d-0006-79f2-a1d7-063dc0724c27";
    let tid = "01a25d9d-1223-7e61-84ef-94b74741035b";
    apply_recorded(
        &mut ledger,
        &[
            (
                100,
                json!({"session_id": sid, "hook_event_name": "SessionStart", "source": "startup"}),
            ),
            (
                200,
                json!({"session_id": sid, "turn_id": tid, "hook_event_name": "UserPromptSubmit"}),
            ),
            (
                300,
                json!({"session_id": sid, "turn_id": tid, "hook_event_name": "PreToolUse", "tool_name": "request_user_input", "tool_use_id": "call-question-1", "tool_input": {"questions": [{"id": "color", "question": "Pick a color", "options": [{"label": "Blue"}, {"label": "Green"}]}]}}),
            ),
        ],
    );
    assert_eq!(ledger.state, TurnState::Blocked);
    assert_eq!(ledger.blocked_cause(), Some(BlockedCause::Question));
    assert_eq!(ledger.blocked_kind(), Some(BlockedKind::QuestionTool));

    apply_recorded(
        &mut ledger,
        &[(
            400,
            json!({"session_id": sid, "turn_id": tid, "hook_event_name": "Interrupt"}),
        )],
    );
    assert_eq!(ledger.state, TurnState::Interrupted);
    assert!(ledger.turn_closed);
    assert_eq!(ledger.blocked_cause(), None);
    assert_eq!(ledger.blocked_kind(), None);
    assert!(ledger.pending_questions.is_empty());
    assert_eq!(ledger.open_tool_use_count(), 0);
    assert!(ledger.open_tool_input_fingerprints.is_empty());
    assert!(ledger.interrupted_while_blocked);
}

#[test]
fn claude_subagent_tool_events_after_stop_do_not_request_stop_review() {
    // Shape from m7-claude-perm.hooks.jsonl entries 0..=7.
    let mut ledger = TurnLedger::default();
    let sid = "83a1b11d-ecdd-4422-b86b-10753aaed16c";
    let pid = "f1ecd136-19db-49f3-8e1e-d84fe95eca13";
    apply_recorded(
        &mut ledger,
        &[
            (
                100,
                json!({"session_id": sid, "hook_event_name": "SessionStart", "source": "startup"}),
            ),
            (
                200,
                json!({"session_id": sid, "prompt_id": pid, "hook_event_name": "UserPromptSubmit"}),
            ),
            (
                300,
                json!({"session_id": sid, "prompt_id": pid, "hook_event_name": "PreToolUse", "tool_name": "Agent", "tool_use_id": "toolu-agent-1"}),
            ),
            (
                350,
                json!({"session_id": sid, "prompt_id": pid, "hook_event_name": "PostToolUse", "tool_name": "Agent", "tool_use_id": "toolu-agent-1"}),
            ),
            (
                400,
                json!({"session_id": sid, "prompt_id": pid, "agent_id": "a64c0324f39f8d79b", "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_use_id": "toolu-sub-bash", "tool_input": {"command": "python3 -c \"print(4242)\""}}),
            ),
            (
                450,
                json!({"session_id": sid, "prompt_id": pid, "agent_id": "a64c0324f39f8d79b", "hook_event_name": "PermissionRequest", "tool_name": "Bash", "tool_input": {"command": "python3 -c \"print(4242)\""}}),
            ),
        ],
    );
    assert_eq!(
        ledger.state,
        TurnState::Blocked,
        "sub-agent PermissionRequest while open must block"
    );

    apply_recorded(
        &mut ledger,
        &[(
            500,
            json!({"session_id": sid, "prompt_id": pid, "hook_event_name": "Stop", "background_tasks": [{"id": "a64c0324f39f8d79b", "type": "subagent", "status": "running"}]}),
        )],
    );
    assert_eq!(ledger.state, TurnState::Finished);
    assert_eq!(ledger.background_tasks, 1);
    assert!(!ledger.needs_stop_review());

    let after_stop = ledger.clone();
    for (idx, name) in [
        "PostToolUse",
        "PreToolUse",
        "PostToolUseFailure",
        "PermissionRequest",
        "Elicitation",
        "ElicitationResult",
    ]
    .into_iter()
    .enumerate()
    {
        let at = 600 + i64::try_from(idx).expect("index") * 10;
        apply_recorded(
            &mut ledger,
            &[(
                at,
                json!({"session_id": sid, "prompt_id": pid, "agent_id": "a64c0324f39f8d79b", "hook_event_name": name, "tool_name": "Bash", "tool_use_id": "toolu-sub-bash"}),
            )],
        );
        assert!(
            !ledger.needs_stop_review(),
            "post-Stop sub-agent {name} must not request stop_review"
        );
        assert_eq!(ledger, after_stop, "post-Stop sub-agent {name} must not mutate ledger");
    }
    assert!(ledger.pending_questions.is_empty());
    assert_eq!(ledger.open_tool_use_count(), 0);

    // Control: main-agent event without agent_id (or with null agent_id) still requests stop_review.
    for payload in [
        json!({"session_id": sid, "prompt_id": pid, "hook_event_name": "PostToolUse", "tool_name": "Bash", "tool_use_id": "toolu-main-bash"}),
        json!({"session_id": sid, "prompt_id": pid, "agent_id": null, "hook_event_name": "PostToolUse", "tool_name": "Bash", "tool_use_id": "toolu-main-bash"}),
    ] {
        let mut control = after_stop.clone();
        let ev: HookEvent = serde_json::from_value(payload).expect("control event");
        assert!(!ev.from_subagent);
        control.apply(&ev, 700);
        assert_eq!(control.state, TurnState::Finished);
        assert!(control.needs_stop_review());
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum TableEvent {
    SessionStart,
    UserPromptSubmit,
    SessionEnd,
    Stop,
    StopFailure,
    Interrupt,
    PreToolUse,
    PostToolUse,
    PostToolUseFailure,
    PermissionRequest,
    Elicitation,
    ElicitationResult,
}

impl TableEvent {
    const ALL: [Self; 12] = [
        Self::SessionStart,
        Self::UserPromptSubmit,
        Self::SessionEnd,
        Self::Stop,
        Self::StopFailure,
        Self::Interrupt,
        Self::PreToolUse,
        Self::PostToolUse,
        Self::PostToolUseFailure,
        Self::PermissionRequest,
        Self::Elicitation,
        Self::ElicitationResult,
    ];

    const fn name(self) -> &'static str {
        match self {
            Self::SessionStart => "SessionStart",
            Self::UserPromptSubmit => "UserPromptSubmit",
            Self::SessionEnd => "SessionEnd",
            Self::Stop => "Stop",
            Self::StopFailure => "StopFailure",
            Self::Interrupt => "Interrupt",
            Self::PreToolUse => "PreToolUse",
            Self::PostToolUse => "PostToolUse",
            Self::PostToolUseFailure => "PostToolUseFailure",
            Self::PermissionRequest => "PermissionRequest",
            Self::Elicitation => "Elicitation",
            Self::ElicitationResult => "ElicitationResult",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum SessRel {
    Same,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum IdRel {
    Same,
    Other,
    Missing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Expected {
    state: TurnState,
    session_id: &'static str,
    prompt_id: Option<&'static str>,
    turn_closed: bool,
}

const fn s1(state: TurnState, prompt_id: Option<&'static str>, turn_closed: bool) -> Expected {
    Expected {
        state,
        session_id: "s1",
        prompt_id,
        turn_closed,
    }
}

const fn s2(state: TurnState, prompt_id: Option<&'static str>, turn_closed: bool) -> Expected {
    Expected {
        state,
        session_id: "s2",
        prompt_id,
        turn_closed,
    }
}

type TableRow = (TurnState, TableEvent, SessRel, [Expected; 3]);

const P1: Option<&str> = Some("p1");
const P2: Option<&str> = Some("p2");
const PN: Option<&str> = None;

// Total transition table: 6 states x 12 events x 2 sessions x 2 interactive flags x 3 id relations = 864 cells.
// Base rows below give `from_interactive_session = false`; `INTERACTIVE_FOREIGN_IDLE_ROWS` gives the
// 8 rows that differ when `from_interactive_session = true`.
// Array order per row is [IdRel::Same, IdRel::Other, IdRel::Missing].
#[rustfmt::skip]
const TRANSITION_TABLE: &[TableRow] = {
    use SessRel::{Other as Foreign, Same as Own};
    use TableEvent::{
        Elicitation as Elic, ElicitationResult as ElicRes, Interrupt as Intr, PermissionRequest as Perm,
        PostToolUse as Post, PostToolUseFailure as PostFail, PreToolUse as Pre, SessionEnd as End,
        SessionStart as Start, Stop, StopFailure as StopFail, UserPromptSubmit as Ups,
    };
    use TurnState::{Blocked as B, Failed as X, Finished as F, Interrupted as I, Unknown as U, Working as W};
    &[
        // Unknown (s1, None, false)
        (U, Start,    Own,     [s1(U, PN, false), s1(U, PN, false), s1(U, PN, false)]),
        (U, Ups,      Own,     [s1(W, P1, false), s1(W, P2, false), s1(U, PN, false)]),
        (U, End,      Own,     [s1(U, PN, false), s1(U, PN, false), s1(U, PN, false)]),
        (U, Stop,     Own,     [s1(U, PN, false), s1(U, PN, false), s1(U, PN, false)]),
        (U, StopFail, Own,     [s1(U, PN, false), s1(U, PN, false), s1(U, PN, false)]),
        (U, Intr,     Own,     [s1(U, PN, false), s1(U, PN, false), s1(U, PN, false)]),
        (U, Pre,      Own,     [s1(U, PN, false), s1(U, PN, false), s1(U, PN, false)]),
        (U, Post,     Own,     [s1(U, PN, false), s1(U, PN, false), s1(U, PN, false)]),
        (U, PostFail, Own,     [s1(U, PN, false), s1(U, PN, false), s1(U, PN, false)]),
        (U, Perm,     Own,     [s1(U, PN, false), s1(U, PN, false), s1(U, PN, false)]),
        (U, Elic,     Own,     [s1(U, PN, false), s1(U, PN, false), s1(U, PN, false)]),
        (U, ElicRes,  Own,     [s1(U, PN, false), s1(U, PN, false), s1(U, PN, false)]),
        (U, Start,    Foreign, [s1(U, PN, false), s1(U, PN, false), s1(U, PN, false)]),
        (U, Ups,      Foreign, [s1(U, PN, false), s1(U, PN, false), s1(U, PN, false)]),
        (U, End,      Foreign, [s1(U, PN, false), s1(U, PN, false), s1(U, PN, false)]),
        (U, Stop,     Foreign, [s1(U, PN, false), s1(U, PN, false), s1(U, PN, false)]),
        (U, StopFail, Foreign, [s1(U, PN, false), s1(U, PN, false), s1(U, PN, false)]),
        (U, Intr,     Foreign, [s1(U, PN, false), s1(U, PN, false), s1(U, PN, false)]),
        (U, Pre,      Foreign, [s1(U, PN, false), s1(U, PN, false), s1(U, PN, false)]),
        (U, Post,     Foreign, [s1(U, PN, false), s1(U, PN, false), s1(U, PN, false)]),
        (U, PostFail, Foreign, [s1(U, PN, false), s1(U, PN, false), s1(U, PN, false)]),
        (U, Perm,     Foreign, [s1(U, PN, false), s1(U, PN, false), s1(U, PN, false)]),
        (U, Elic,     Foreign, [s1(U, PN, false), s1(U, PN, false), s1(U, PN, false)]),
        (U, ElicRes,  Foreign, [s1(U, PN, false), s1(U, PN, false), s1(U, PN, false)]),
        // Working (s1, Some("p1"), false)
        (W, Start,    Own,     [s1(U, PN, false), s1(U, PN, false), s1(U, PN, false)]),
        (W, Ups,      Own,     [s1(W, P1, false), s1(W, P2, false), s1(U, PN, false)]),
        (W, End,      Own,     [s1(W, P1, false), s1(W, P1, false), s1(W, P1, false)]),
        (W, Stop,     Own,     [s1(F, P1, true),  s1(W, P1, false), s1(W, P1, false)]),
        (W, StopFail, Own,     [s1(X, P1, true),  s1(W, P1, false), s1(W, P1, false)]),
        (W, Intr,     Own,     [s1(I, P1, true),  s1(W, P1, false), s1(W, P1, false)]),
        (W, Pre,      Own,     [s1(W, P1, false), s1(W, P1, false), s1(W, P1, false)]),
        (W, Post,     Own,     [s1(W, P1, false), s1(W, P1, false), s1(W, P1, false)]),
        (W, PostFail, Own,     [s1(W, P1, false), s1(W, P1, false), s1(W, P1, false)]),
        (W, Perm,     Own,     [s1(B, P1, false), s1(W, P1, false), s1(W, P1, false)]),
        (W, Elic,     Own,     [s1(B, P1, false), s1(W, P1, false), s1(W, P1, false)]),
        (W, ElicRes,  Own,     [s1(W, P1, false), s1(W, P1, false), s1(W, P1, false)]),
        (W, Start,    Foreign, [s1(W, P1, false), s1(W, P1, false), s1(W, P1, false)]),
        (W, Ups,      Foreign, [s1(W, P1, false), s1(W, P1, false), s1(W, P1, false)]),
        (W, End,      Foreign, [s1(W, P1, false), s1(W, P1, false), s1(W, P1, false)]),
        (W, Stop,     Foreign, [s1(W, P1, false), s1(W, P1, false), s1(W, P1, false)]),
        (W, StopFail, Foreign, [s1(W, P1, false), s1(W, P1, false), s1(W, P1, false)]),
        (W, Intr,     Foreign, [s1(W, P1, false), s1(W, P1, false), s1(W, P1, false)]),
        (W, Pre,      Foreign, [s1(W, P1, false), s1(W, P1, false), s1(W, P1, false)]),
        (W, Post,     Foreign, [s1(W, P1, false), s1(W, P1, false), s1(W, P1, false)]),
        (W, PostFail, Foreign, [s1(W, P1, false), s1(W, P1, false), s1(W, P1, false)]),
        (W, Perm,     Foreign, [s1(W, P1, false), s1(W, P1, false), s1(W, P1, false)]),
        (W, Elic,     Foreign, [s1(W, P1, false), s1(W, P1, false), s1(W, P1, false)]),
        (W, ElicRes,  Foreign, [s1(W, P1, false), s1(W, P1, false), s1(W, P1, false)]),
        // Blocked (s1, Some("p1"), false; pending blocker "t-block")
        (B, Start,    Own,     [s1(U, PN, false), s1(U, PN, false), s1(U, PN, false)]),
        (B, Ups,      Own,     [s1(B, P1, false), s1(W, P2, false), s1(U, PN, false)]),
        (B, End,      Own,     [s1(B, P1, false), s1(B, P1, false), s1(B, P1, false)]),
        (B, Stop,     Own,     [s1(F, P1, true),  s1(B, P1, false), s1(B, P1, false)]),
        (B, StopFail, Own,     [s1(X, P1, true),  s1(B, P1, false), s1(B, P1, false)]),
        (B, Intr,     Own,     [s1(I, P1, true),  s1(B, P1, false), s1(B, P1, false)]),
        (B, Pre,      Own,     [s1(B, P1, false), s1(B, P1, false), s1(B, P1, false)]),
        (B, Post,     Own,     [s1(W, P1, false), s1(B, P1, false), s1(B, P1, false)]),
        (B, PostFail, Own,     [s1(W, P1, false), s1(B, P1, false), s1(B, P1, false)]),
        (B, Perm,     Own,     [s1(B, P1, false), s1(B, P1, false), s1(B, P1, false)]),
        (B, Elic,     Own,     [s1(B, P1, false), s1(B, P1, false), s1(B, P1, false)]),
        (B, ElicRes,  Own,     [s1(W, P1, false), s1(B, P1, false), s1(B, P1, false)]),
        (B, Start,    Foreign, [s1(B, P1, false), s1(B, P1, false), s1(B, P1, false)]),
        (B, Ups,      Foreign, [s1(B, P1, false), s1(B, P1, false), s1(B, P1, false)]),
        (B, End,      Foreign, [s1(B, P1, false), s1(B, P1, false), s1(B, P1, false)]),
        (B, Stop,     Foreign, [s1(B, P1, false), s1(B, P1, false), s1(B, P1, false)]),
        (B, StopFail, Foreign, [s1(B, P1, false), s1(B, P1, false), s1(B, P1, false)]),
        (B, Intr,     Foreign, [s1(B, P1, false), s1(B, P1, false), s1(B, P1, false)]),
        (B, Pre,      Foreign, [s1(B, P1, false), s1(B, P1, false), s1(B, P1, false)]),
        (B, Post,     Foreign, [s1(B, P1, false), s1(B, P1, false), s1(B, P1, false)]),
        (B, PostFail, Foreign, [s1(B, P1, false), s1(B, P1, false), s1(B, P1, false)]),
        (B, Perm,     Foreign, [s1(B, P1, false), s1(B, P1, false), s1(B, P1, false)]),
        (B, Elic,     Foreign, [s1(B, P1, false), s1(B, P1, false), s1(B, P1, false)]),
        (B, ElicRes,  Foreign, [s1(B, P1, false), s1(B, P1, false), s1(B, P1, false)]),
        // Finished (s1, Some("p1"), true)
        (F, Start,    Own,     [s1(U, PN, false), s1(U, PN, false), s1(U, PN, false)]),
        (F, Ups,      Own,     [s1(W, P1, false), s1(W, P2, false), s1(U, PN, false)]),
        (F, End,      Own,     [s1(F, P1, true),  s1(F, P1, true),  s1(F, P1, true)]),
        (F, Stop,     Own,     [s1(F, P1, true),  s1(F, P1, true),  s1(F, P1, true)]),
        (F, StopFail, Own,     [s1(X, P1, true),  s1(F, P1, true),  s1(F, P1, true)]),
        (F, Intr,     Own,     [s1(F, P1, true),  s1(F, P1, true),  s1(F, P1, true)]),
        (F, Pre,      Own,     [s1(F, P1, true),  s1(F, P1, true),  s1(F, P1, true)]),
        (F, Post,     Own,     [s1(F, P1, true),  s1(F, P1, true),  s1(F, P1, true)]),
        (F, PostFail, Own,     [s1(F, P1, true),  s1(F, P1, true),  s1(F, P1, true)]),
        (F, Perm,     Own,     [s1(F, P1, true),  s1(F, P1, true),  s1(F, P1, true)]),
        (F, Elic,     Own,     [s1(F, P1, true),  s1(F, P1, true),  s1(F, P1, true)]),
        (F, ElicRes,  Own,     [s1(F, P1, true),  s1(F, P1, true),  s1(F, P1, true)]),
        (F, Start,    Foreign, [s1(F, P1, true),  s1(F, P1, true),  s1(F, P1, true)]),
        (F, Ups,      Foreign, [s1(F, P1, true),  s1(F, P1, true),  s1(F, P1, true)]),
        (F, End,      Foreign, [s1(F, P1, true),  s1(F, P1, true),  s1(F, P1, true)]),
        (F, Stop,     Foreign, [s1(F, P1, true),  s1(F, P1, true),  s1(F, P1, true)]),
        (F, StopFail, Foreign, [s1(F, P1, true),  s1(F, P1, true),  s1(F, P1, true)]),
        (F, Intr,     Foreign, [s1(F, P1, true),  s1(F, P1, true),  s1(F, P1, true)]),
        (F, Pre,      Foreign, [s1(F, P1, true),  s1(F, P1, true),  s1(F, P1, true)]),
        (F, Post,     Foreign, [s1(F, P1, true),  s1(F, P1, true),  s1(F, P1, true)]),
        (F, PostFail, Foreign, [s1(F, P1, true),  s1(F, P1, true),  s1(F, P1, true)]),
        (F, Perm,     Foreign, [s1(F, P1, true),  s1(F, P1, true),  s1(F, P1, true)]),
        (F, Elic,     Foreign, [s1(F, P1, true),  s1(F, P1, true),  s1(F, P1, true)]),
        (F, ElicRes,  Foreign, [s1(F, P1, true),  s1(F, P1, true),  s1(F, P1, true)]),
        // Interrupted (s1, Some("p1"), true)
        (I, Start,    Own,     [s1(U, PN, false), s1(U, PN, false), s1(U, PN, false)]),
        (I, Ups,      Own,     [s1(W, P1, false), s1(W, P2, false), s1(U, PN, false)]),
        (I, End,      Own,     [s1(I, P1, true),  s1(I, P1, true),  s1(I, P1, true)]),
        (I, Stop,     Own,     [s1(F, P1, true),  s1(I, P1, true),  s1(I, P1, true)]),
        (I, StopFail, Own,     [s1(X, P1, true),  s1(I, P1, true),  s1(I, P1, true)]),
        (I, Intr,     Own,     [s1(I, P1, true),  s1(I, P1, true),  s1(I, P1, true)]),
        (I, Pre,      Own,     [s1(I, P1, true),  s1(I, P1, true),  s1(I, P1, true)]),
        (I, Post,     Own,     [s1(I, P1, true),  s1(I, P1, true),  s1(I, P1, true)]),
        (I, PostFail, Own,     [s1(I, P1, true),  s1(I, P1, true),  s1(I, P1, true)]),
        (I, Perm,     Own,     [s1(I, P1, true),  s1(I, P1, true),  s1(I, P1, true)]),
        (I, Elic,     Own,     [s1(I, P1, true),  s1(I, P1, true),  s1(I, P1, true)]),
        (I, ElicRes,  Own,     [s1(I, P1, true),  s1(I, P1, true),  s1(I, P1, true)]),
        (I, Start,    Foreign, [s1(I, P1, true),  s1(I, P1, true),  s1(I, P1, true)]),
        (I, Ups,      Foreign, [s1(I, P1, true),  s1(I, P1, true),  s1(I, P1, true)]),
        (I, End,      Foreign, [s1(I, P1, true),  s1(I, P1, true),  s1(I, P1, true)]),
        (I, Stop,     Foreign, [s1(I, P1, true),  s1(I, P1, true),  s1(I, P1, true)]),
        (I, StopFail, Foreign, [s1(I, P1, true),  s1(I, P1, true),  s1(I, P1, true)]),
        (I, Intr,     Foreign, [s1(I, P1, true),  s1(I, P1, true),  s1(I, P1, true)]),
        (I, Pre,      Foreign, [s1(I, P1, true),  s1(I, P1, true),  s1(I, P1, true)]),
        (I, Post,     Foreign, [s1(I, P1, true),  s1(I, P1, true),  s1(I, P1, true)]),
        (I, PostFail, Foreign, [s1(I, P1, true),  s1(I, P1, true),  s1(I, P1, true)]),
        (I, Perm,     Foreign, [s1(I, P1, true),  s1(I, P1, true),  s1(I, P1, true)]),
        (I, Elic,     Foreign, [s1(I, P1, true),  s1(I, P1, true),  s1(I, P1, true)]),
        (I, ElicRes,  Foreign, [s1(I, P1, true),  s1(I, P1, true),  s1(I, P1, true)]),
        // Failed (s1, Some("p1"), true)
        (X, Start,    Own,     [s1(U, PN, false), s1(U, PN, false), s1(U, PN, false)]),
        (X, Ups,      Own,     [s1(W, P1, false), s1(W, P2, false), s1(U, PN, false)]),
        (X, End,      Own,     [s1(X, P1, true),  s1(X, P1, true),  s1(X, P1, true)]),
        (X, Stop,     Own,     [s1(F, P1, true),  s1(X, P1, true),  s1(X, P1, true)]),
        (X, StopFail, Own,     [s1(X, P1, true),  s1(X, P1, true),  s1(X, P1, true)]),
        (X, Intr,     Own,     [s1(X, P1, true),  s1(X, P1, true),  s1(X, P1, true)]),
        (X, Pre,      Own,     [s1(X, P1, true),  s1(X, P1, true),  s1(X, P1, true)]),
        (X, Post,     Own,     [s1(X, P1, true),  s1(X, P1, true),  s1(X, P1, true)]),
        (X, PostFail, Own,     [s1(X, P1, true),  s1(X, P1, true),  s1(X, P1, true)]),
        (X, Perm,     Own,     [s1(X, P1, true),  s1(X, P1, true),  s1(X, P1, true)]),
        (X, Elic,     Own,     [s1(X, P1, true),  s1(X, P1, true),  s1(X, P1, true)]),
        (X, ElicRes,  Own,     [s1(X, P1, true),  s1(X, P1, true),  s1(X, P1, true)]),
        (X, Start,    Foreign, [s1(X, P1, true),  s1(X, P1, true),  s1(X, P1, true)]),
        (X, Ups,      Foreign, [s1(X, P1, true),  s1(X, P1, true),  s1(X, P1, true)]),
        (X, End,      Foreign, [s1(X, P1, true),  s1(X, P1, true),  s1(X, P1, true)]),
        (X, Stop,     Foreign, [s1(X, P1, true),  s1(X, P1, true),  s1(X, P1, true)]),
        (X, StopFail, Foreign, [s1(X, P1, true),  s1(X, P1, true),  s1(X, P1, true)]),
        (X, Intr,     Foreign, [s1(X, P1, true),  s1(X, P1, true),  s1(X, P1, true)]),
        (X, Pre,      Foreign, [s1(X, P1, true),  s1(X, P1, true),  s1(X, P1, true)]),
        (X, Post,     Foreign, [s1(X, P1, true),  s1(X, P1, true),  s1(X, P1, true)]),
        (X, PostFail, Foreign, [s1(X, P1, true),  s1(X, P1, true),  s1(X, P1, true)]),
        (X, Perm,     Foreign, [s1(X, P1, true),  s1(X, P1, true),  s1(X, P1, true)]),
        (X, Elic,     Foreign, [s1(X, P1, true),  s1(X, P1, true),  s1(X, P1, true)]),
        (X, ElicRes,  Foreign, [s1(X, P1, true),  s1(X, P1, true),  s1(X, P1, true)]),
    ]
};

#[rustfmt::skip]
const INTERACTIVE_FOREIGN_IDLE_ROWS: &[TableRow] = {
    use SessRel::Other as Foreign;
    use TableEvent::{SessionStart as Start, UserPromptSubmit as Ups};
    use TurnState::{Failed as X, Finished as F, Interrupted as I, Unknown as U, Working as W};
    &[
        (U, Start, Foreign, [s2(U, PN, false), s2(U, PN, false), s2(U, PN, false)]),
        (U, Ups,   Foreign, [s2(W, P1, false), s2(W, P2, false), s2(U, PN, false)]),
        (F, Start, Foreign, [s2(U, PN, false), s2(U, PN, false), s2(U, PN, false)]),
        (F, Ups,   Foreign, [s2(W, P1, false), s2(W, P2, false), s2(U, PN, false)]),
        (I, Start, Foreign, [s2(U, PN, false), s2(U, PN, false), s2(U, PN, false)]),
        (I, Ups,   Foreign, [s2(W, P1, false), s2(W, P2, false), s2(U, PN, false)]),
        (X, Start, Foreign, [s2(U, PN, false), s2(U, PN, false), s2(U, PN, false)]),
        (X, Ups,   Foreign, [s2(W, P1, false), s2(W, P2, false), s2(U, PN, false)]),
    ]
};

fn ledger_in_state(state: TurnState) -> TurnLedger {
    let mut ledger = TurnLedger::default();
    ledger.apply(&table_event(TableEvent::SessionStart, IdRel::Missing, SessRel::Same), 1);
    if state == TurnState::Unknown {
        return ledger;
    }
    ledger.apply(
        &table_event(TableEvent::UserPromptSubmit, IdRel::Same, SessRel::Same),
        2,
    );
    match state {
        TurnState::Unknown | TurnState::Working => {}
        TurnState::Blocked => {
            let mut perm = table_event(TableEvent::PermissionRequest, IdRel::Same, SessRel::Same);
            perm.tool_use_id = Some("t-block".into());
            ledger.apply(&perm, 3);
        }
        TurnState::Finished => ledger.apply(&table_event(TableEvent::Stop, IdRel::Same, SessRel::Same), 3),
        TurnState::Interrupted => ledger.apply(&table_event(TableEvent::Interrupt, IdRel::Same, SessRel::Same), 3),
        TurnState::Failed => ledger.apply(&table_event(TableEvent::StopFailure, IdRel::Same, SessRel::Same), 3),
    }
    assert_eq!(ledger.state, state);
    ledger
}

fn table_event(event: TableEvent, id_rel: IdRel, sess_rel: SessRel) -> HookEvent {
    let mut ev = HookEvent {
        session_id: match sess_rel {
            SessRel::Same => "s1",
            SessRel::Other => "s2",
        }
        .into(),
        prompt_id: match id_rel {
            IdRel::Same => Some("p1".to_owned()),
            IdRel::Other => Some("p2".to_owned()),
            IdRel::Missing => None,
        },
        hook_event_name: event.name().into(),
        ..HookEvent::default()
    };
    match event {
        TableEvent::SessionStart => ev.source = Some("startup".into()),
        TableEvent::SessionEnd => ev.reason = Some("other".into()),
        TableEvent::PreToolUse | TableEvent::PermissionRequest => {
            ev.tool_name = Some("Bash".into());
            ev.tool_use_id = Some("t-new".into());
        }
        TableEvent::PostToolUse => {
            ev.tool_name = Some("Bash".into());
            ev.tool_use_id = Some("t-block".into());
        }
        TableEvent::PostToolUseFailure => {
            ev.tool_name = Some("Bash".into());
            ev.tool_use_id = Some("t-block".into());
            ev.is_interrupt = Some(false);
        }
        TableEvent::Elicitation => ev.tool_use_id = Some("t-new".into()),
        TableEvent::ElicitationResult => ev.tool_use_id = Some("t-block".into()),
        TableEvent::UserPromptSubmit | TableEvent::Stop | TableEvent::StopFailure | TableEvent::Interrupt => {}
    }
    ev
}

#[test]
fn transition_table_is_total() {
    let expected_rows = 6 * TableEvent::ALL.len() * 2;
    assert_eq!(TRANSITION_TABLE.len(), expected_rows, "every row must be listed");
    let mut seen = Vec::with_capacity(expected_rows);
    for &(state, event, sess_rel, base_outcomes) in TRANSITION_TABLE {
        assert!(
            !seen.contains(&(state, event, sess_rel)),
            "duplicate ({state:?}, {event:?}, {sess_rel:?})"
        );
        seen.push((state, event, sess_rel));
        let interactive_outcomes = INTERACTIVE_FOREIGN_IDLE_ROWS
            .iter()
            .find(|&&(s, e, r, _)| s == state && e == event && r == sess_rel)
            .map_or(base_outcomes, |&(_, _, _, outcomes)| outcomes);
        for (interactive, outcomes) in [(false, base_outcomes), (true, interactive_outcomes)] {
            for (id_rel, expected) in [
                (IdRel::Same, outcomes[0]),
                (IdRel::Other, outcomes[1]),
                (IdRel::Missing, outcomes[2]),
            ] {
                let mut ledger = ledger_in_state(state);
                let mut ev = table_event(event, id_rel, sess_rel);
                ev.from_interactive_session = interactive;
                let expected_accepted = sess_rel == SessRel::Same || expected.session_id == "s2";
                assert_eq!(
                    ledger.accepts_session(&ev),
                    expected_accepted,
                    "accepts_session mismatch for ({state:?}, {event:?}, {id_rel:?}, {sess_rel:?}, interactive={interactive})"
                );
                ledger.apply(&ev, 100);
                let expect_queued = matches!(state, TurnState::Working | TurnState::Blocked)
                    && event == TableEvent::UserPromptSubmit
                    && sess_rel == SessRel::Same
                    && id_rel == IdRel::Same;
                assert_eq!(
                    (
                        ledger.state,
                        ledger.session_id.as_str(),
                        ledger.prompt_id.as_deref(),
                        ledger.turn_closed,
                        ledger.queued_prompt,
                    ),
                    (
                        expected.state,
                        expected.session_id,
                        expected.prompt_id,
                        expected.turn_closed,
                        expect_queued,
                    ),
                    "mismatch for ({state:?}, {event:?}, {id_rel:?}, {sess_rel:?}, interactive={interactive})"
                );
            }
        }
    }
    assert_eq!(seen.len(), expected_rows);
    for &(state, event, sess_rel, _) in INTERACTIVE_FOREIGN_IDLE_ROWS {
        assert!(seen.contains(&(state, event, sess_rel)));
    }
}

#[derive(Clone, Debug)]
enum TurnStep {
    ToolStart { slot: u8, from_subagent: bool },
    ToolEnd { slot: u8, from_subagent: bool },
    IdlessPermission { slot: u8, from_subagent: bool },
    UncorrelatedPermission { from_subagent: bool },
    Question { slot: u8, codex_tool: bool },
    Elicitation { slot: u8 },
    ElicitationResult { slot: u8 },
    NonInterruptFailure { slot: u8 },
    QueuedPromptSameId,
}

#[derive(Clone, Copy, Debug)]
enum TurnEnd {
    Stop,
    StopFailure,
    Interrupt,
}

#[derive(Clone, Copy, Debug)]
enum Rollover {
    None,
    Clear,
    CodexNew,
    PromptOnly,
}

#[derive(Clone, Debug)]
struct ModeledTurn {
    steps: Vec<TurnStep>,
    queued_esc: Option<Vec<TurnStep>>,
    end: TurnEnd,
    post_stop_subagent_events: Vec<u8>,
    idle_nested_events: Vec<HookEvent>,
    rollover_after: Rollover,
}

fn turn_step_strategy() -> impl Strategy<Value = TurnStep> {
    prop_oneof![
        (0u8..4, any::<bool>()).prop_map(|(slot, from_subagent)| TurnStep::ToolStart { slot, from_subagent }),
        (0u8..4, any::<bool>()).prop_map(|(slot, from_subagent)| TurnStep::ToolEnd { slot, from_subagent }),
        (0u8..4, any::<bool>()).prop_map(|(slot, from_subagent)| TurnStep::IdlessPermission { slot, from_subagent }),
        any::<bool>().prop_map(|from_subagent| TurnStep::UncorrelatedPermission { from_subagent }),
        (0u8..4, any::<bool>()).prop_map(|(slot, codex_tool)| TurnStep::Question { slot, codex_tool }),
        (0u8..4).prop_map(|slot| TurnStep::Elicitation { slot }),
        (0u8..4).prop_map(|slot| TurnStep::ElicitationResult { slot }),
        (0u8..4).prop_map(|slot| TurnStep::NonInterruptFailure { slot }),
        Just(TurnStep::QueuedPromptSameId),
    ]
}

fn modeled_turn_strategy() -> impl Strategy<Value = ModeledTurn> {
    let end = prop_oneof![
        Just(TurnEnd::Stop),
        Just(TurnEnd::StopFailure),
        Just(TurnEnd::Interrupt)
    ];
    let rollover = prop_oneof![
        Just(Rollover::None),
        Just(Rollover::Clear),
        Just(Rollover::CodexNew),
        Just(Rollover::PromptOnly),
    ];
    (
        prop::collection::vec(turn_step_strategy(), 0..=10),
        prop::option::of(prop::collection::vec(turn_step_strategy(), 0..=4)),
        end,
        prop::collection::vec(0u8..6, 0..=4),
        prop::collection::vec(foreign_event_strategy(false), 0..=4),
        rollover,
    )
        .prop_map(
            |(steps, queued_esc, end, post_stop_subagent_events, idle_nested_events, rollover_after)| ModeledTurn {
                steps,
                queued_esc,
                end,
                post_stop_subagent_events,
                idle_nested_events,
                rollover_after,
            },
        )
}

fn apply_turn_step(ledger: &mut TurnLedger, sid: &str, pid: &str, step: &TurnStep, now: i64) {
    let payload = match *step {
        TurnStep::ToolStart { slot, from_subagent } => {
            json!({"session_id": sid, "prompt_id": pid, "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_use_id": format!("call-{slot}"), "tool_input": {"command": format!("echo step-{slot}")}, "agent_id": from_subagent.then_some("sub-1")})
        }
        TurnStep::ToolEnd { slot, from_subagent } => {
            json!({"session_id": sid, "prompt_id": pid, "hook_event_name": "PostToolUse", "tool_name": "Bash", "tool_use_id": format!("call-{slot}"), "agent_id": from_subagent.then_some("sub-1")})
        }
        TurnStep::IdlessPermission { slot, from_subagent } => {
            json!({"session_id": sid, "prompt_id": pid, "hook_event_name": "PermissionRequest", "tool_name": "Bash", "tool_input": {"command": format!("echo step-{slot}"), "description": "Escalation"}, "agent_id": from_subagent.then_some("sub-1")})
        }
        TurnStep::UncorrelatedPermission { from_subagent } => {
            json!({"session_id": sid, "prompt_id": pid, "hook_event_name": "PermissionRequest", "tool_name": "Edit", "agent_id": from_subagent.then_some("sub-1")})
        }
        TurnStep::Question { slot, codex_tool } => {
            json!({"session_id": sid, "prompt_id": pid, "hook_event_name": "PreToolUse", "tool_name": if codex_tool { "request_user_input" } else { "AskUserQuestion" }, "tool_use_id": format!("q-{slot}")})
        }
        TurnStep::Elicitation { slot } => {
            json!({"session_id": sid, "prompt_id": pid, "hook_event_name": "Elicitation", "tool_use_id": format!("e-{slot}")})
        }
        TurnStep::ElicitationResult { slot } => {
            json!({"session_id": sid, "prompt_id": pid, "hook_event_name": "ElicitationResult", "tool_use_id": format!("e-{slot}")})
        }
        TurnStep::NonInterruptFailure { slot } => {
            json!({"session_id": sid, "prompt_id": pid, "hook_event_name": "PostToolUseFailure", "tool_name": "Bash", "tool_use_id": format!("call-{slot}"), "is_interrupt": false})
        }
        TurnStep::QueuedPromptSameId => {
            json!({"session_id": sid, "prompt_id": pid, "hook_event_name": "UserPromptSubmit"})
        }
    };
    ledger.apply(&serde_json::from_value(payload).expect("step event"), now);
}

fn check_modeled_turn(
    ledger: &mut TurnLedger,
    sid: &mut String,
    session_idx: &mut u32,
    turn_idx: usize,
    turn: &ModeledTurn,
    clock: &mut i64,
) -> Result<(), TestCaseError> {
    let pid = format!("prompt-{turn_idx}");
    *clock += 10;
    let mut prompt: HookEvent = serde_json::from_value(
        json!({"session_id": sid.as_str(), "prompt_id": pid, "hook_event_name": "UserPromptSubmit"}),
    )
    .expect("prompt");
    prompt.from_interactive_session = true;
    ledger.apply(&prompt, *clock);
    for step in &turn.steps {
        *clock += 10;
        apply_turn_step(ledger, sid, &pid, step, *clock);
    }
    let active_pid = queued_prompt::maybe_run_queued_esc(ledger, sid, pid, turn_idx, turn, clock);
    let was_blocked = !ledger.pending_questions.is_empty();
    let end_name = match turn.end {
        TurnEnd::Stop => "Stop",
        TurnEnd::StopFailure => "StopFailure",
        TurnEnd::Interrupt => "Interrupt",
    };
    *clock += 10;
    apply_ev(
        ledger,
        *clock,
        json!({"session_id": sid.as_str(), "prompt_id": active_pid, "hook_event_name": end_name}),
    );

    prop_assert!(!matches!(ledger.state, TurnState::Working | TurnState::Blocked));
    prop_assert!(ledger.turn_closed);
    prop_assert!(!ledger.queued_prompt);
    prop_assert_eq!(ledger.prompt_id.as_deref(), Some(active_pid.as_str()));
    prop_assert!(ledger.pending_questions.is_empty());
    prop_assert!(ledger.pending_causes.is_empty());
    prop_assert!(ledger.pending_kinds.is_empty());
    prop_assert!(ledger.open_tool_uses.is_empty());
    prop_assert!(ledger.open_tool_input_fingerprints.is_empty());
    prop_assert_eq!(ledger.blocked_cause(), None);
    prop_assert_eq!(ledger.blocked_kind(), None);
    if matches!(turn.end, TurnEnd::Interrupt) {
        prop_assert_eq!(ledger.interrupted_while_blocked, was_blocked);
    }

    let post_end = ledger.clone();
    let sub_names = [
        "PreToolUse",
        "PostToolUse",
        "PostToolUseFailure",
        "PermissionRequest",
        "Elicitation",
        "ElicitationResult",
    ];
    for &idx in &turn.post_stop_subagent_events {
        *clock += 10;
        let sub_name = sub_names[usize::from(idx)];
        apply_ev(
            ledger,
            *clock,
            json!({"session_id": sid.as_str(), "prompt_id": active_pid, "agent_id": "sub-bg", "hook_event_name": sub_name, "tool_name": "Bash", "tool_use_id": "sub-call"}),
        );
        prop_assert_eq!(&*ledger, &post_end);
        prop_assert!(!ledger.needs_stop_review());
    }
    for nested in &turn.idle_nested_events {
        let mut foreign = nested.clone();
        foreign.session_id = format!("nested-{turn_idx}");
        foreign.from_interactive_session = false;
        prop_assert!(!ledger.accepts_session(&foreign));
        *clock += 10;
        ledger.apply(&foreign, *clock);
        prop_assert_eq!(&*ledger, &post_end);
    }
    match turn.rollover_after {
        Rollover::None => {}
        Rollover::Clear | Rollover::CodexNew => {
            *session_idx += 1;
            *sid = format!("session-{session_idx}");
            *clock += 10;
            let source = if matches!(turn.rollover_after, Rollover::Clear) {
                "clear"
            } else {
                "startup"
            };
            let mut start: HookEvent = serde_json::from_value(
                json!({"session_id": sid.as_str(), "hook_event_name": "SessionStart", "source": source}),
            )
            .expect("rollover start");
            start.from_interactive_session = matches!(turn.rollover_after, Rollover::CodexNew);
            ledger.apply(&start, *clock);
            prop_assert_eq!(ledger.session_id.as_str(), sid.as_str());
        }
        Rollover::PromptOnly => {
            *session_idx += 1;
            *sid = format!("session-{session_idx}");
        }
    }
    Ok(())
}

fn foreign_event_strategy(allow_interactive: bool) -> impl Strategy<Value = HookEvent> {
    let id_rel = prop_oneof![Just(IdRel::Same), Just(IdRel::Other), Just(IdRel::Missing)];
    let source = prop_oneof![
        Just(None),
        Just(Some("startup".to_owned())),
        Just(Some("other".to_owned()))
    ];
    let interactive = if allow_interactive {
        any::<bool>().boxed()
    } else {
        Just(false).boxed()
    };
    (
        0usize..TableEvent::ALL.len(),
        id_rel,
        source,
        any::<bool>(),
        any::<bool>(),
        interactive,
    )
        .prop_map(|(idx, id_rel, source, from_subagent, is_interrupt, from_interactive)| {
            let kind = TableEvent::ALL[idx];
            let mut ev = table_event(kind, id_rel, SessRel::Other);
            if kind == TableEvent::SessionStart {
                ev.source = source;
            }
            if kind == TableEvent::PostToolUseFailure {
                ev.is_interrupt = Some(is_interrupt);
            }
            ev.from_subagent = from_subagent;
            ev.from_interactive_session = from_interactive;
            ev
        })
}

fn assert_foreign_preserves_open_turn(
    ledger: &mut TurnLedger,
    foreign: &HookEvent,
    clock: &mut i64,
) -> Result<(), TestCaseError> {
    prop_assert!(matches!(ledger.state, TurnState::Working | TurnState::Blocked) && !ledger.turn_closed);
    prop_assert!(!ledger.accepts_session(foreign));
    let before = (ledger.session_id.clone(), ledger.prompt_id.clone(), ledger.state);
    *clock += 10;
    ledger.apply(foreign, *clock);
    prop_assert_eq!(
        (ledger.session_id.as_str(), ledger.prompt_id.as_deref(), ledger.state),
        (before.0.as_str(), before.1.as_deref(), before.2),
    );
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn a_turn_ending_event_of_the_own_program_leaves_no_open_turn(
        turns in prop::collection::vec(modeled_turn_strategy(), 1..=6),
    ) {
        let mut ledger = TurnLedger::default();
        let mut clock = 10i64;
        let mut session_idx = 1u32;
        let mut sid = format!("session-{session_idx}");
        apply_recorded(&mut ledger, &[(clock, json!({"session_id": sid, "hook_event_name": "SessionStart", "source": "startup"}))]);
        for (turn_idx, turn) in turns.iter().enumerate() {
            check_modeled_turn(&mut ledger, &mut sid, &mut session_idx, turn_idx, turn, &mut clock)?;
        }
    }

    #[test]
    fn events_of_another_session_never_move_an_open_turn(
        own_steps in prop::collection::vec(turn_step_strategy(), 0..=8),
        foreign_events in prop::collection::vec(foreign_event_strategy(true), 1..=12),
    ) {
        let mut ledger = TurnLedger::default();
        let mut clock = 10i64;
        apply_ev(&mut ledger, clock, json!({"session_id": "s1", "hook_event_name": "SessionStart", "source": "startup"}));
        apply_ev(&mut ledger, clock + 10, json!({"session_id": "s1", "prompt_id": "p1", "hook_event_name": "UserPromptSubmit"}));
        clock += 20;
        let mut foreign_iter = foreign_events.iter();
        for step in &own_steps {
            if let Some(foreign) = foreign_iter.next() {
                assert_foreign_preserves_open_turn(&mut ledger, foreign, &mut clock)?;
            }
            clock += 10;
            apply_turn_step(&mut ledger, "s1", "p1", step, clock);
        }
        for foreign in foreign_iter {
            assert_foreign_preserves_open_turn(&mut ledger, foreign, &mut clock)?;
        }
    }
}
