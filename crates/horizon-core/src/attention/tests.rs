use super::{Attention, AttentionBoard, AttentionTarget, TerminalStateObservation, Waiting, next_attention_target};
use crate::agent_work::{BlockedCause, BlockedKind, HookEvent, TITLE_SETTLE_MILLIS, TitleState, TurnLedger, TurnState};
use crate::{PanelAgentState, PanelId};
use horizon_conversation::{PermissionPromptForm, QuestionCardForm};

fn ledger(state: TurnState, updated_at_millis: i64) -> TurnLedger {
    let mut ledger = TurnLedger::default();
    ledger.session_id = "session".into();
    ledger.prompt_id = Some("prompt".into());
    ledger.state = state;
    ledger.updated_at_millis = updated_at_millis;
    ledger
}

fn quiet_ledger(session: &str, generation: u64) -> TurnLedger {
    let mut ledger = TurnLedger::default();
    ledger.session_id = session.into();
    ledger.generation = generation;
    ledger
}

fn target(panel: u64, attention: Attention, since_millis: i64) -> AttentionTarget {
    AttentionTarget {
        panel: PanelId(panel),
        attention,
        since_millis,
    }
}

const LAUNCH: i64 = 1_000;

#[test]
fn every_turn_state_of_a_ledger_maps_to_its_attention_state() {
    let cases = [
        (TurnState::Working, Attention::Working),
        (TurnState::Blocked, Attention::NeedsYou),
        (TurnState::Failed, Attention::NeedsYou),
        (TurnState::Finished, Attention::Done),
        (TurnState::Interrupted, Attention::Done),
        (TurnState::Unknown, Attention::Idle),
    ];
    for (state, expected) in cases {
        let mut board = AttentionBoard::default();
        board.observe_ledger("panel", &ledger(TurnState::Working, 10), 10);
        board.observe_ledger("panel", &ledger(state, 20), 20);
        assert_eq!(board.state("panel"), expected, "{state:?}");
        assert_eq!(board.turn_state("panel"), state);
        assert!(board.from_ledger("panel"));
    }
}

#[test]
fn finished_and_failed_turns_clear_on_look_while_open_questions_persist() {
    let mut board = AttentionBoard::default();
    board.observe_ledger("panel", &ledger(TurnState::Working, 10), 10);
    assert!(board.observe_ledger("panel", &ledger(TurnState::Finished, 20), 20));
    assert_eq!(board.state("panel"), Attention::Done);
    assert!(board.note_look("panel", 30));
    assert_eq!(board.state("panel"), Attention::Idle);

    // Blocked questions survive a look until the ledger reports progress.
    board.observe_ledger("panel", &ledger(TurnState::Blocked, 40), 40);
    assert_eq!(board.state("panel"), Attention::NeedsYou);
    assert!(!board.note_look("panel", 50));
    assert_eq!(board.state("panel"), Attention::NeedsYou);
    assert!(board.observe_ledger("panel", &ledger(TurnState::Working, 60), 60));
    assert_eq!(board.state("panel"), Attention::Working);

    // Failed turns clear when the person looks at the panel.
    board.observe_ledger("panel", &ledger(TurnState::Failed, 70), 70);
    assert_eq!(board.state("panel"), Attention::NeedsYou);
    assert!(board.note_look("panel", 80));
    assert_eq!(board.state("panel"), Attention::Idle);
}

#[test]
fn background_tasks_keep_panel_in_background_attention() {
    let mut board = AttentionBoard::default();
    let mut finished = ledger(TurnState::Finished, 20);
    finished.background_tasks = 2;
    board.observe_ledger("panel", &finished, 10);
    assert_eq!(board.state("panel"), Attention::Background);
    assert_eq!(board.state("panel").word(), Some("Background"));
    assert_eq!(board.state("panel").workspace_word(), Some("background"));
    assert_eq!(board.state("panel").spoken(), Some("Works in the background"));
    assert_eq!(board.state("panel").rank(), Attention::Working.rank());
    board.note_look("panel", 30);
    assert_eq!(board.state("panel"), Attention::Background);

    let mut teammate_ledger = TurnLedger::default();
    let start: HookEvent = serde_json::from_value(serde_json::json!({
        "session_id": "session",
        "prompt_id": "p",
        "hook_event_name": "UserPromptSubmit"
    }))
    .expect("start event");
    let stop: HookEvent = serde_json::from_value(serde_json::json!({
        "session_id": "session",
        "prompt_id": "p",
        "hook_event_name": "Stop",
        "background_tasks": [{
            "id": "tjak17tad",
            "type": "teammate",
            "status": "running",
            "description": "Wait for orders"
        }]
    }))
    .expect("stop event");
    teammate_ledger.apply(&start, 10);
    board.observe_ledger("teammate-panel", &teammate_ledger, 10);
    teammate_ledger.apply(&stop, 20);
    board.observe_ledger("teammate-panel", &teammate_ledger, 20);
    assert_eq!(board.state("teammate-panel"), Attention::Done);
    board.note_look("teammate-panel", 30);
    assert_eq!(board.state("teammate-panel"), Attention::Idle);
}

#[test]
fn stale_reads_first_reads_and_relaunches_behave_conservatively() {
    let mut board = AttentionBoard::default();
    // First read of an already-finished ledger is not marked unread.
    board.observe_ledger("panel", &ledger(TurnState::Finished, 20), 30);
    assert_eq!(board.state("panel"), Attention::Idle);

    board.observe_ledger("panel", &ledger(TurnState::Working, 40), 40);
    assert!(!board.observe_ledger("panel", &ledger(TurnState::Finished, 25), 50));
    assert_eq!(board.state("panel"), Attention::Working);

    board.observe_ledger("panel", &ledger(TurnState::Finished, 50), 50);
    assert_eq!(board.state("panel"), Attention::Done);

    // Relaunch resets to the screen rule until its own first event arrives.
    let mut relaunched = quiet_ledger("fresh-session", 1);
    assert!(board.observe_ledger("panel", &relaunched, 60));
    assert!(!board.from_ledger("panel"));
    assert_eq!(board.state("panel"), Attention::Idle);
    relaunched.generation = 0;
    assert!(!board.observe_ledger("panel", &relaunched, 70), "older generation");
}

#[test]
fn screen_working_indicator_falls_back_when_no_ledger_or_title_answers() {
    let mut board = AttentionBoard::default();
    board.observe_ledger("panel", &quiet_ledger("session", 1), 10);
    assert!(!board.from_ledger("panel"));
    assert!(board.observe_working("panel", true, false, 20));
    assert_eq!(board.state("panel"), Attention::Working);
    assert!(board.observe_working("panel", false, false, 30));
    assert_eq!(board.state("panel"), Attention::Done);
    assert!(board.note_look("panel", 40));
    assert_eq!(board.state("panel"), Attention::Idle);

    // Focused completion stays Idle immediately.
    board.observe_working("panel", true, true, 50);
    board.observe_working("panel", false, true, 60);
    assert_eq!(board.state("panel"), Attention::Idle);
}

#[test]
fn mark_unread_survives_passive_focus_polls_and_clears_on_explicit_look() {
    let mut board = AttentionBoard::default();
    board.observe_ledger("panel", &ledger(TurnState::Working, 10), 10);
    board.observe_ledger("panel", &ledger(TurnState::Finished, 20), 20);
    board.note_look("panel", 30);
    assert_eq!(board.state("panel"), Attention::Idle);

    assert!(board.mark_unread("panel"));
    assert_eq!(board.state("panel"), Attention::Done);
    assert!(!board.note_focused("panel", 40), "passive focus poll preserves unread");
    assert_eq!(board.state("panel"), Attention::Done);

    assert!(board.note_look("panel", 50));
    assert_eq!(board.state("panel"), Attention::Idle);
}

#[test]
fn title_claims_drive_attention_and_yield_to_hook_ledgers() {
    let mut board = AttentionBoard::default();
    board.observe_title("panel", LAUNCH, TitleState::Plain, LAUNCH);
    assert!(!board.from_title("panel"));

    assert!(board.observe_title("panel", LAUNCH, TitleState::Working, LAUNCH + 10));
    assert!(board.from_title("panel"));
    assert_eq!(board.state("panel"), Attention::Working);

    board.observe_title("panel", LAUNCH, TitleState::NeedsYou, LAUNCH + 20);
    assert_eq!(board.state("panel"), Attention::NeedsYou);

    board.observe_title("panel", LAUNCH, TitleState::Plain, LAUNCH + 30);
    assert!(board.has_pending_settle());
    board.observe_title("panel", LAUNCH, TitleState::Plain, LAUNCH + 30 + TITLE_SETTLE_MILLIS);
    assert!(!board.has_pending_settle());
    assert_eq!(board.state("panel"), Attention::Done);

    // Hook ledger overrides title claims.
    board.observe_ledger("panel", &ledger(TurnState::Working, LAUNCH + 500), LAUNCH + 500);
    assert!(board.from_ledger("panel"));
    assert!(!board.from_title("panel"));
    assert!(!board.observe_title("panel", LAUNCH, TitleState::NeedsYou, LAUNCH + 600));
    assert_eq!(board.state("panel"), Attention::Working);
}

#[test]
fn title_exit_and_empty_title_clear_pending_settle() {
    const LAUNCH: i64 = 1_000;
    let mut board = AttentionBoard::default();
    board.observe_title("exiting", LAUNCH, TitleState::Plain, LAUNCH + 1);
    board.observe_title("exiting", LAUNCH, TitleState::Working, LAUNCH + 10);
    board.observe_title("exiting", LAUNCH, TitleState::Plain, LAUNCH + 20);
    assert!(board.has_pending_settle());

    // Child exits 50ms into the 400ms settle window while focused: pending
    // settle clears immediately and focused exit settles to Idle.
    assert!(board.note_title_exit("exiting", true, LAUNCH + 70));
    assert!(!board.has_pending_settle());
    assert_eq!(board.state("exiting"), Attention::Idle);

    // Unfocused exit closes an open turn into Done and clears pending settle.
    board.observe_title("unfocused", LAUNCH, TitleState::Plain, LAUNCH + 1);
    board.observe_title("unfocused", LAUNCH, TitleState::Working, LAUNCH + 10);
    board.observe_title("unfocused", LAUNCH, TitleState::Plain, LAUNCH + 20);
    assert!(board.has_pending_settle());
    assert!(board.note_title_exit("unfocused", false, LAUNCH + 50));
    assert!(!board.has_pending_settle());
    assert_eq!(board.state("unfocused"), Attention::Done);

    // Empty title while child stays alive still finishes settling at 400ms.
    board.observe_title("cleared", LAUNCH, TitleState::Plain, LAUNCH + 1);
    board.observe_title("cleared", LAUNCH, TitleState::Working, LAUNCH + 10);
    board.observe_title("cleared", LAUNCH, TitleState::Plain, LAUNCH + 20);
    assert!(board.has_pending_settle());
    assert!(!board.settle_title("cleared", false, LAUNCH + 100));
    assert!(board.has_pending_settle());
    assert!(board.settle_title("cleared", false, LAUNCH + 20 + TITLE_SETTLE_MILLIS));
    assert!(!board.has_pending_settle());
    assert_eq!(board.state("cleared"), Attention::Done);
}

#[test]
fn heaviest_waiting_summary_and_jump_ordering_prioritize_needs_you_then_oldest_done() {
    assert_eq!(
        Attention::heaviest([Attention::Idle, Attention::Working, Attention::Background]),
        Attention::Working
    );
    assert_eq!(
        Attention::heaviest([Attention::Done, Attention::NeedsYou, Attention::Background]),
        Attention::NeedsYou
    );
    let waiting = Waiting::from_states([
        Attention::NeedsYou,
        Attention::Done,
        Attention::Done,
        Attention::Working,
    ]);
    assert_eq!(waiting.line().as_deref(), Some("1 needs you \u{00B7} 2 done"));

    let targets = [
        target(1, Attention::Done, 5),
        target(2, Attention::NeedsYou, 40),
        target(3, Attention::Working, 1),
        target(4, Attention::NeedsYou, 20),
        target(5, Attention::Done, 2),
    ];
    assert_eq!(next_attention_target(&targets, None), Some(PanelId(4)));
    assert_eq!(next_attention_target(&targets, Some(PanelId(4))), Some(PanelId(2)));
    assert_eq!(next_attention_target(&targets, Some(PanelId(2))), Some(PanelId(5)));
    assert_eq!(next_attention_target(&targets, Some(PanelId(5))), Some(PanelId(1)));
    assert_eq!(next_attention_target(&targets, Some(PanelId(1))), Some(PanelId(4)));
    assert_eq!(next_attention_target(&[target(3, Attention::Working, 1)], None), None);
}

#[test]
fn needs_you_cause_and_since_millis_track_hooks_title_claims_and_screen_fallback() {
    let event = |prompt: &str, name: &str, tool_use_id: Option<&str>| HookEvent {
        session_id: "s1".into(),
        prompt_id: Some(prompt.into()),
        hook_event_name: name.into(),
        tool_use_id: tool_use_id.map(str::to_owned),
        ..HookEvent::default()
    };
    let snap = |b: &AttentionBoard, id| (b.state(id), b.needs_you_cause(id), b.since_millis(id));
    let mut hooked = TurnLedger::default();
    let mut board = AttentionBoard::default();

    hooked.apply(&event("p1", "UserPromptSubmit", None), 50);
    board.observe_ledger("claude", &hooked, 50);
    assert_eq!(snap(&board, "claude"), (Attention::Working, None, 50));

    // Multiple overlapping blockers keep the original Blocked entry timestamp (t=100).
    hooked.apply(&event("p1", "PermissionRequest", Some("perm-1")), 100);
    board.observe_ledger("claude", &hooked, 100);
    assert_eq!(
        snap(&board, "claude"),
        (Attention::NeedsYou, Some(BlockedCause::Permission), 100)
    );

    hooked.apply(&event("p1", "Elicitation", Some("ask-1")), 500);
    board.observe_ledger("claude", &hooked, 500);
    assert_eq!(
        snap(&board, "claude"),
        (Attention::NeedsYou, Some(BlockedCause::Permission), 100)
    );

    hooked.apply(&event("p1", "PostToolUse", Some("perm-1")), 600);
    board.observe_ledger("claude", &hooked, 600);
    assert_eq!(
        snap(&board, "claude"),
        (Attention::NeedsYou, Some(BlockedCause::Question), 100)
    );

    let mut late_board = AttentionBoard::default();
    late_board.observe_ledger("claude", &hooked, 600);
    assert_eq!(late_board.since_millis("claude"), 100);

    hooked.apply(&event("p1", "ElicitationResult", Some("ask-1")), 700);
    board.observe_ledger("claude", &hooked, 700);
    assert_eq!(snap(&board, "claude"), (Attention::Working, None, 700));

    // Starting a new prompt while already Working advances since_millis to the new turn.
    hooked.apply(&event("p2", "UserPromptSubmit", None), 800);
    board.observe_ledger("claude", &hooked, 800);
    assert_eq!(snap(&board, "claude"), (Attention::Working, None, 800));

    // Unseen failed turns in the same session are NeedsYou without claiming Permission or Question.
    let mut failed = ledger(TurnState::Failed, 900);
    failed.session_id = "s1".into();
    board.observe_ledger("claude", &failed, 900);
    assert_eq!(snap(&board, "claude"), (Attention::NeedsYou, None, 900));

    // Codex title claims record timestamps and Permission cause.
    board.observe_title("codex", LAUNCH, TitleState::Plain, LAUNCH);
    board.observe_title("codex", LAUNCH, TitleState::Working, LAUNCH + 10);
    assert_eq!(board.since_millis("codex"), LAUNCH + 10);
    board.observe_title("codex", LAUNCH, TitleState::NeedsYou, LAUNCH + 25);
    board.observe_ledger("codex", &TurnLedger::default(), LAUNCH + 30);
    assert_eq!(
        snap(&board, "codex"),
        (Attention::NeedsYou, Some(BlockedCause::Permission), LAUNCH + 25)
    );
    board.observe_title("codex", LAUNCH, TitleState::Plain, LAUNCH + 40);
    board.observe_title("codex", LAUNCH, TitleState::Plain, LAUNCH + 40 + TITLE_SETTLE_MILLIS);
    assert_eq!(
        snap(&board, "codex"),
        (Attention::Done, None, LAUNCH + 40 + TITLE_SETTLE_MILLIS)
    );

    // Screen indicator fallback records start and completion timestamps.
    board.observe_working("pi", true, false, 500);
    assert_eq!(board.since_millis("pi"), 500);
    board.observe_working("pi", false, false, 750);
    assert_eq!((board.state("pi"), board.since_millis("pi")), (Attention::Done, 750));
}

fn idle_observation() -> TerminalStateObservation {
    TerminalStateObservation {
        panel_state: PanelAgentState::WaitingForInput,
        settled: true,
        terminal_working: false,
    }
}

#[test]
fn post_tool_use_failure_interrupt_clears_focused_panel_attention_for_question_and_bash() {
    let mut board = AttentionBoard::default();
    let mut claude = TurnLedger::default();
    let hook = |prompt: &str, name: &str, tool: Option<&str>, id: Option<&str>, interrupt: Option<bool>| HookEvent {
        session_id: "s1".into(),
        prompt_id: Some(prompt.into()),
        hook_event_name: name.into(),
        tool_name: tool.map(Into::into),
        tool_use_id: id.map(Into::into),
        is_interrupt: interrupt,
        ..HookEvent::default()
    };

    // Case 1: AskUserQuestion cancelled with Esc.
    claude.apply(&hook("p1", "UserPromptSubmit", None, None, None), 100);
    board.observe_ledger("claude", &claude, 100);
    board.note_focused("claude", 100);
    assert_eq!(board.state("claude"), Attention::Working);

    claude.apply(
        &hook("p1", "PreToolUse", Some("AskUserQuestion"), Some("q1"), None),
        200,
    );
    board.observe_ledger("claude", &claude, 200);
    board.note_focused("claude", 200);
    assert_eq!(board.state("claude"), Attention::NeedsYou);

    claude.apply(
        &hook(
            "p1",
            "PostToolUseFailure",
            Some("AskUserQuestion"),
            Some("q1"),
            Some(true),
        ),
        300,
    );
    board.observe_ledger("claude", &claude, 300);
    board.note_focused("claude", 300);
    assert_eq!(board.state("claude"), Attention::Idle);
    assert_eq!(board.needs_you_cause("claude"), None);

    // Case 2: Running Bash tool stopped with Esc.
    claude.apply(&hook("p2", "UserPromptSubmit", None, None, None), 400);
    claude.apply(&hook("p2", "PreToolUse", Some("Bash"), Some("b1"), None), 410);
    board.observe_ledger("claude", &claude, 410);
    board.note_focused("claude", 410);
    assert_eq!(board.state("claude"), Attention::Working);

    claude.apply(
        &hook("p2", "PostToolUseFailure", Some("Bash"), Some("b1"), Some(true)),
        500,
    );
    board.observe_ledger("claude", &claude, 500);
    board.note_focused("claude", 500);
    assert_eq!(board.state("claude"), Attention::Idle);
}

#[test]
fn terminal_reconciliation_clears_stale_blocked_and_working_without_hooks_and_accepts_new_question() {
    let mut board = AttentionBoard::default();
    let mut claude = TurnLedger::default();
    let hook = |prompt: &str, name: &str, tool: Option<&str>, id: Option<&str>| HookEvent {
        session_id: "s1".into(),
        prompt_id: Some(prompt.into()),
        hook_event_name: name.into(),
        tool_name: tool.map(Into::into),
        tool_use_id: id.map(Into::into),
        ..HookEvent::default()
    };

    // Case 1 without hook: PreToolUse(AskUserQuestion) -> QuestionOpen -> Esc -> WaitingForInput.
    claude.apply(&hook("p1", "UserPromptSubmit", None, None), 100);
    claude.apply(&hook("p1", "PreToolUse", Some("AskUserQuestion"), Some("q1")), 200);
    board.observe_ledger("claude", &claude, 200);
    assert_eq!(board.state("claude"), Attention::NeedsYou);

    // While question is on screen, reconciliation keeps NeedsYou.
    assert!(!board.reconcile_terminal_state(
        "claude",
        TerminalStateObservation {
            panel_state: PanelAgentState::QuestionOpen(QuestionCardForm::Fallback),
            settled: true,
            terminal_working: false,
        },
        250,
    ));
    assert_eq!(board.state("claude"), Attention::NeedsYou);

    // Esc closes question and returns to idle prompt -> clears to Idle immediately.
    assert!(board.reconcile_terminal_state("claude", idle_observation(), 300));
    assert_eq!(board.state("claude"), Attention::Idle);
    assert_eq!(board.needs_you_cause("claude"), None);

    // Polling the unchanged on-disk ledger does not re-raise stale NeedsYou.
    assert!(!board.observe_ledger("claude", &claude, 800));
    assert_eq!(board.state("claude"), Attention::Idle);

    // A new question after the cancelled one raises NeedsYou again.
    claude.apply(&hook("p2", "UserPromptSubmit", None, None), 900);
    board.observe_ledger("claude", &claude, 900);
    assert_eq!(board.state("claude"), Attention::Working);
    claude.apply(&hook("p2", "PreToolUse", Some("AskUserQuestion"), Some("q2")), 950);
    board.observe_ledger("claude", &claude, 950);
    assert_eq!(board.state("claude"), Attention::NeedsYou);
    assert_eq!(board.needs_you_cause("claude"), Some(BlockedCause::Question));

    // Case 2 without hook: Working -> terminal shows Working -> Esc -> WaitingForInput.
    claude.apply(&hook("p3", "UserPromptSubmit", None, None), 1_000);
    board.observe_ledger("claude", &claude, 1_000);
    assert_eq!(board.state("claude"), Attention::Working);
    assert!(!board.reconcile_terminal_state(
        "claude",
        TerminalStateObservation {
            panel_state: PanelAgentState::Working,
            settled: true,
            terminal_working: true,
        },
        1_100,
    ));
    assert_eq!(board.state("claude"), Attention::Working);
    assert!(board.reconcile_terminal_state("claude", idle_observation(), 1_200));
    assert_eq!(board.state("claude"), Attention::Idle);
    assert!(!board.observe_ledger("claude", &claude, 1_700));
    assert_eq!(board.state("claude"), Attention::Idle);
}

#[test]
fn terminal_reconciliation_never_false_idles_active_work_or_raises_or_approves_done() {
    let mut board = AttentionBoard::default();
    board.observe_ledger("claude", &ledger(TurnState::Working, 1_000), 1_000);
    assert_eq!(board.state("claude"), Attention::Working);

    // Unsettled conversation document does not clear Working.
    assert!(!board.reconcile_terminal_state(
        "claude",
        TerminalStateObservation {
            panel_state: PanelAgentState::WaitingForInput,
            settled: false,
            terminal_working: false,
        },
        1_050,
    ));
    assert_eq!(board.state("claude"), Attention::Working);

    // Terminal working indicator still active does not clear Working.
    assert!(!board.reconcile_terminal_state(
        "claude",
        TerminalStateObservation {
            panel_state: PanelAgentState::WaitingForInput,
            settled: true,
            terminal_working: true,
        },
        1_100,
    ));
    assert_eq!(board.state("claude"), Attention::Working);

    // Fresh hook with no prior active terminal frame NEVER clears Working by a timer.
    let mut fresh = AttentionBoard::default();
    fresh.observe_ledger("claude", &ledger(TurnState::Working, 2_000), 2_000);
    assert!(!fresh.reconcile_terminal_state("claude", idle_observation(), 2_200));
    assert_eq!(fresh.state("claude"), Attention::Working);
    assert!(!fresh.reconcile_terminal_state("claude", idle_observation(), 2_000 + 600_000));
    assert_eq!(fresh.state("claude"), Attention::Working);

    // Trust boundary: reconciliation never clears Done, Background, or Failed, and never raises Idle.
    let mut done_board = AttentionBoard::default();
    done_board.observe_ledger("claude", &ledger(TurnState::Working, 100), 100);
    done_board.observe_ledger("claude", &ledger(TurnState::Finished, 200), 200);
    assert_eq!(done_board.state("claude"), Attention::Done);
    assert!(!done_board.reconcile_terminal_state("claude", idle_observation(), 5_000));
    assert_eq!(done_board.state("claude"), Attention::Done);

    done_board.observe_ledger("claude", &ledger(TurnState::Failed, 6_000), 6_000);
    assert_eq!(done_board.state("claude"), Attention::NeedsYou);
    assert!(!done_board.reconcile_terminal_state("claude", idle_observation(), 10_000));
    assert_eq!(done_board.state("claude"), Attention::NeedsYou);

    done_board.note_look("claude", 10_100);
    assert_eq!(done_board.state("claude"), Attention::Idle);
    assert!(!done_board.reconcile_terminal_state(
        "claude",
        TerminalStateObservation {
            panel_state: PanelAgentState::QuestionOpen(QuestionCardForm::Fallback),
            settled: true,
            terminal_working: false,
        },
        10_200,
    ));
    assert_eq!(done_board.state("claude"), Attention::Idle);
}

#[test]
fn elicitation_and_unrecognised_prompts_stay_needs_you_forever_under_fallback() {
    let hook = |prompt: &str, name: &str, id: Option<&str>| HookEvent {
        session_id: "s1".into(),
        prompt_id: Some(prompt.into()),
        hook_event_name: name.into(),
        tool_use_id: id.map(Into::into),
        ..HookEvent::default()
    };

    // MCP Elicitation: reader has no parser and reports WaitingForInput.
    let mut board = AttentionBoard::default();
    let mut claude = TurnLedger::default();
    claude.apply(&hook("p1", "UserPromptSubmit", None), 100);
    claude.apply(&hook("p1", "Elicitation", Some("elic-1")), 200);
    assert_eq!(claude.blocked_kind(), Some(BlockedKind::Elicitation));
    board.observe_ledger("claude", &claude, 200);
    assert_eq!(board.state("claude"), Attention::NeedsYou);

    // Even after a long idle period or spurious screen states, Elicitation never clears.
    for t in [300, 2_000, 60_000, 3_600_000] {
        assert!(!board.reconcile_terminal_state("claude", idle_observation(), t));
        assert_eq!(board.state("claude"), Attention::NeedsYou);
    }
    assert!(!board.reconcile_terminal_state(
        "claude",
        TerminalStateObservation {
            panel_state: PanelAgentState::QuestionOpen(QuestionCardForm::Fallback),
            settled: true,
            terminal_working: false,
        },
        3_600_100,
    ));
    assert!(!board.reconcile_terminal_state("claude", idle_observation(), 3_600_200));
    assert_eq!(board.state("claude"), Attention::NeedsYou);

    // Unrecognised prompt (blocked_kind: None) stays NeedsYou forever.
    let mut unknown_board = AttentionBoard::default();
    let unknown_blocked = ledger(TurnState::Blocked, 100);
    assert_eq!(unknown_blocked.blocked_kind(), None);
    unknown_board.observe_ledger("claude", &unknown_blocked, 100);
    assert_eq!(unknown_board.state("claude"), Attention::NeedsYou);
    assert!(!unknown_board.reconcile_terminal_state(
        "claude",
        TerminalStateObservation {
            panel_state: PanelAgentState::QuestionOpen(QuestionCardForm::Fallback),
            settled: true,
            terminal_working: false,
        },
        200,
    ));
    assert!(!unknown_board.reconcile_terminal_state("claude", idle_observation(), 3_600_000));
    assert_eq!(unknown_board.state("claude"), Attention::NeedsYou);

    // PermissionRequest with an unrecognised permission prompt form (PermissionPromptForm::Unknown) stays NeedsYou.
    let mut perm_board = AttentionBoard::default();
    let mut perm_ledger = TurnLedger::default();
    perm_ledger.apply(&hook("p1", "UserPromptSubmit", None), 100);
    perm_ledger.apply(&hook("p1", "PermissionRequest", Some("perm-1")), 200);
    perm_board.observe_ledger("claude", &perm_ledger, 200);
    assert!(!perm_board.reconcile_terminal_state(
        "claude",
        TerminalStateObservation {
            panel_state: PanelAgentState::PermissionOpen(PermissionPromptForm::Unknown),
            settled: true,
            terminal_working: false,
        },
        250,
    ));
    assert!(!perm_board.reconcile_terminal_state("claude", idle_observation(), 3_600_000));
    assert_eq!(perm_board.state("claude"), Attention::NeedsYou);
}

#[test]
fn question_and_permission_require_matching_observed_screen_and_new_question_raises_at_once() {
    let hook = |prompt: &str, name: &str, tool: Option<&str>, id: Option<&str>| HookEvent {
        session_id: "s1".into(),
        prompt_id: Some(prompt.into()),
        hook_event_name: name.into(),
        tool_name: tool.map(Into::into),
        tool_use_id: id.map(Into::into),
        ..HookEvent::default()
    };

    // Question never seen does not clear, even after long idle or seeing Working / PermissionOpen.
    let mut board = AttentionBoard::default();
    let mut claude = TurnLedger::default();
    claude.apply(&hook("p1", "UserPromptSubmit", None, None), 100);
    claude.apply(&hook("p1", "PreToolUse", Some("AskUserQuestion"), Some("q1")), 200);
    board.observe_ledger("claude", &claude, 200);
    assert_eq!(board.state("claude"), Attention::NeedsYou);
    assert!(!board.reconcile_terminal_state(
        "claude",
        TerminalStateObservation {
            panel_state: PanelAgentState::Working,
            settled: true,
            terminal_working: true,
        },
        250,
    ));
    assert!(!board.reconcile_terminal_state(
        "claude",
        TerminalStateObservation {
            panel_state: PanelAgentState::PermissionOpen(PermissionPromptForm::Parsed {
                option_count: 2,
                has_default: false,
            }),
            settled: true,
            terminal_working: false,
        },
        300,
    ));
    assert!(!board.reconcile_terminal_state("claude", idle_observation(), 3_600_000));
    assert_eq!(board.state("claude"), Attention::NeedsYou);

    // Once QuestionOpen is observed and then gone, it clears to Idle.
    assert!(!board.reconcile_terminal_state(
        "claude",
        TerminalStateObservation {
            panel_state: PanelAgentState::QuestionOpen(QuestionCardForm::Fallback),
            settled: true,
            terminal_working: false,
        },
        3_600_100,
    ));
    assert!(board.reconcile_terminal_state("claude", idle_observation(), 3_600_200));
    assert_eq!(board.state("claude"), Attention::Idle);

    // A new question after a cleared one raises NeedsYou again at once, and requires seeing QuestionOpen again.
    claude.apply(
        &hook("p1", "PreToolUse", Some("AskUserQuestion"), Some("q2")),
        3_600_300,
    );
    assert!(board.observe_ledger("claude", &claude, 3_600_300));
    assert_eq!(board.state("claude"), Attention::NeedsYou);
    assert!(!board.reconcile_terminal_state("claude", idle_observation(), 3_600_500));
    assert_eq!(board.state("claude"), Attention::NeedsYou);

    // Parsed PermissionRequest clears only after PermissionOpen(Parsed) is seen then gone.
    let mut perm_board = AttentionBoard::default();
    let mut perm_ledger = TurnLedger::default();
    perm_ledger.apply(&hook("p2", "UserPromptSubmit", None, None), 100);
    perm_ledger.apply(&hook("p2", "PermissionRequest", Some("Bash"), Some("perm-1")), 200);
    perm_board.observe_ledger("claude", &perm_ledger, 200);
    assert!(!perm_board.reconcile_terminal_state("claude", idle_observation(), 60_000));
    assert_eq!(perm_board.state("claude"), Attention::NeedsYou);
    assert!(!perm_board.reconcile_terminal_state(
        "claude",
        TerminalStateObservation {
            panel_state: PanelAgentState::PermissionOpen(PermissionPromptForm::Parsed {
                option_count: 3,
                has_default: false,
            }),
            settled: true,
            terminal_working: false,
        },
        60_100,
    ));
    assert!(perm_board.reconcile_terminal_state("claude", idle_observation(), 60_200));
    assert_eq!(perm_board.state("claude"), Attention::Idle);
}

#[test]
fn working_with_quiet_screen_or_alternate_layout_never_false_idles() {
    let cases = [
        ("long tool with no working line", PanelAgentState::WaitingForInput, 0),
        ("background task with quiet screen", PanelAgentState::WaitingForInput, 2),
        ("sub-agent with no working line", PanelAgentState::WaitingForInput, 0),
        ("hidden spinner in a narrow panel", PanelAgentState::WaitingForInput, 0),
        ("alternate screen layout", PanelAgentState::AlternateScreen, 0),
        ("agent overlay layout", PanelAgentState::OverlayOpen, 0),
    ];
    for (label, panel_state, bg) in cases {
        let mut board = AttentionBoard::default();
        let mut active = ledger(TurnState::Working, 1_000);
        active.background_tasks = bg;
        board.observe_ledger("claude", &active, 1_000);
        assert_eq!(board.state("claude"), Attention::Working, "{label}");
        assert!(
            !board.reconcile_terminal_state(
                "claude",
                TerminalStateObservation {
                    panel_state,
                    settled: true,
                    terminal_working: false,
                },
                3_600_000,
            ),
            "{label}"
        );
        assert_eq!(board.state("claude"), Attention::Working, "{label}");
    }
}

#[test]
fn reconciliation_preserves_background_task_count_and_shows_background() {
    let mut board = AttentionBoard::default();
    let mut active = ledger(TurnState::Working, 1_000);
    active.background_tasks = 2;
    board.observe_ledger("claude", &active, 1_000);
    assert_eq!(board.state("claude"), Attention::Working);

    // Reader positively observes Working, then the turn settles back to WaitingForInput.
    assert!(!board.reconcile_terminal_state(
        "claude",
        TerminalStateObservation {
            panel_state: PanelAgentState::Working,
            settled: true,
            terminal_working: true,
        },
        1_100,
    ));
    assert!(board.reconcile_terminal_state("claude", idle_observation(), 1_200));
    assert_eq!(board.state("claude"), Attention::Background);
    assert_eq!(board.turn_state("claude"), TurnState::Interrupted);

    // Unchanged ledger poll does not re-raise Working and keeps Background.
    assert!(!board.observe_ledger("claude", &active, 1_700));
    assert_eq!(board.state("claude"), Attention::Background);

    // When a subsequent Stop reports background_tasks == 0, it transitions cleanly.
    let mut finished = ledger(TurnState::Finished, 2_000);
    finished.background_tasks = 0;
    assert!(board.observe_ledger("claude", &finished, 2_000));
    assert_eq!(board.state("claude"), Attention::Done);
}
