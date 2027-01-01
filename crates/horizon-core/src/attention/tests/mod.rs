use super::title_source::Proof as TitleProof;
use super::{Attention, AttentionBoard, AttentionTarget, Waiting, next_attention_target};
use crate::PanelId;
use crate::agent_work::{BlockedCause, HookEvent, TITLE_SETTLE_MILLIS, TitleState, TurnLedger, TurnState};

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
    finished.background_tasks = 3;
    assert!(board.observe_ledger("panel", &finished, 10));
    assert_eq!(board.state("panel"), Attention::Background);
    assert_eq!(board.background_tasks("panel"), 3);
    assert_eq!(board.state("panel").word(), Some("Background"));
    assert_eq!(board.state("panel").workspace_word(), Some("background"));
    assert_eq!(board.state("panel").spoken(), Some("Works in the background"));
    assert_eq!(board.state("panel").rank(), Attention::Working.rank());
    board.note_look("panel", 30);
    assert_eq!(board.state("panel"), Attention::Background);

    // Changing background job count from 3 to 2 is reported as a change; polling unchanged 2 is not.
    let mut two_left = ledger(TurnState::Finished, 40);
    two_left.background_tasks = 2;
    assert!(board.observe_ledger("panel", &two_left, 40));
    assert_eq!(board.state("panel"), Attention::Background);
    assert_eq!(board.background_tasks("panel"), 2);
    assert!(!board.observe_ledger("panel", &two_left, 50));

    let mut done = ledger(TurnState::Finished, 60);
    done.background_tasks = 0;
    assert!(board.observe_ledger("panel", &done, 60));
    assert_eq!(board.state("panel"), Attention::Done);
    assert_eq!(board.background_tasks("panel"), 0);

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

    // Codex title claims record timestamps with no cause.
    board.observe_title("codex", LAUNCH, TitleState::Plain, LAUNCH);
    board.observe_title("codex", LAUNCH, TitleState::Working, LAUNCH + 10);
    assert_eq!(board.since_millis("codex"), LAUNCH + 10);
    board.observe_title("codex", LAUNCH, TitleState::NeedsYou, LAUNCH + 25);
    board.observe_ledger("codex", &TurnLedger::default(), LAUNCH + 30);
    assert_eq!(snap(&board, "codex"), (Attention::NeedsYou, None, LAUNCH + 25));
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

mod approved_permission;
mod cleared_screen;
pub(crate) mod covered_prompt;
mod covered_question;
mod early_stop;
mod grok_title;
mod parallel_calls;
mod real_recordings;
mod reconcile;
mod restart;
mod turn_report;

#[test]
fn a_waiting_title_alone_names_no_cause() {
    let mut board = AttentionBoard::default();
    board.observe_title("panel", LAUNCH, TitleState::Plain, LAUNCH);
    board.observe_title("panel", LAUNCH, TitleState::Working, LAUNCH + 10);
    board.observe_title("panel", LAUNCH, TitleState::NeedsYou, LAUNCH + 20);

    assert_eq!(board.state("panel"), Attention::NeedsYou);
    assert_eq!(board.needs_you_cause("panel"), None);
}

#[test]
fn a_permission_prompt_on_the_screen_gives_a_waiting_title_its_cause() {
    let mut board = AttentionBoard::default();
    let panel = "panel";
    board.observe_title(panel, LAUNCH, TitleState::Plain, LAUNCH);
    assert!(!board.waits_on_title(panel));
    board.observe_title(panel, LAUNCH, TitleState::NeedsYou, LAUNCH + 20);
    assert!(board.waits_on_title(panel));
    let proof = Some(TitleProof::for_test([1; 32]));
    board.panels.get_mut(panel).expect("panel").title.observe((1, 7), proof);
    let first = board.title_permission(panel).expect("fresh decision").clone();
    assert_eq!(board.needs_you_cause(panel), Some(BlockedCause::Permission));
    assert!(!first.take("a different prompt"));
    assert!(!first.is_open((1, 1)), "an input came after the look");
    assert!(!first.is_open((2, 0)), "new terminal, same count of inputs");
    assert!(first.take(first.id()));
    assert!(!first.take(first.id()));
    assert_eq!(board.needs_you_cause(panel), None);

    let title = &mut board.panels.get_mut(panel).expect("panel").title;
    title.withdraw();
    assert!(!title.observe((1, 8), proof), "a redraw cannot grant another decision");
    assert!(
        title.observe((1, 9), Some(TitleProof::for_test([2; 32]))),
        "a different command"
    );
    let second = board.title_permission(panel).expect("next decision").clone();
    board.observe_title(panel, LAUNCH, TitleState::Plain, LAUNCH + 21);
    assert_eq!(board.state(panel), Attention::NeedsYou);
    assert!(!second.take(second.id()), "an earlier catalog has expired");
    assert_eq!(board.needs_you_cause(panel), None);
    board.observe_title(panel, LAUNCH, TitleState::Working, LAUNCH + 22);
    board.observe_title(panel, LAUNCH, TitleState::NeedsYou, LAUNCH + 23);
    let title = &mut board.panels.get_mut(panel).expect("panel").title;
    assert!(!title.observe((1, 10), proof), "a spinner alone cannot rearm");
    assert!(
        title.observe((1, 11), Some(TitleProof::for_test([2; 32]))),
        "still unanswered"
    );
    board.observe_title(panel, LAUNCH + 25, TitleState::NeedsYou, LAUNCH + 25);
    assert!(board.title_permission(panel).is_none());
    board
        .panels
        .get_mut(panel)
        .expect("panel")
        .title
        .observe((1, 12), proof);
    board.note_title_exit(panel, false, LAUNCH + 26);
    assert!(board.title_permission(panel).is_none());
}

#[test]
fn pruning_a_panel_withdraws_its_old_catalog_decision() {
    let mut board = AttentionBoard::default();
    for forget in [true, false] {
        board.observe_title("panel", LAUNCH, TitleState::NeedsYou, LAUNCH);
        let source = &mut board.panels.get_mut("panel").expect("panel").title;
        source.observe((1, 7), Some(TitleProof::for_test([1; 32])));
        let copy = board.title_permission("panel").expect("registered prompt").clone();
        if forget {
            board.forget("panel");
        } else {
            board.retain(|_| false);
        }
        assert!(!copy.take(copy.id()));
    }
}

#[test]
fn a_permission_hook_keeps_its_cause_without_a_screen_proof() {
    let mut board = AttentionBoard::default();
    let mut blocked = ledger(TurnState::Blocked, LAUNCH + 10);
    blocked.blocked_cause = Some(BlockedCause::Permission);
    board.observe_ledger("panel", &blocked, LAUNCH + 10);
    assert_eq!(board.needs_you_cause("panel"), Some(BlockedCause::Permission));
    assert!(!board.waits_on_title("panel"));
    assert!(board.title_permission("panel").is_none());
}

#[test]
fn a_main_agent_tool_call_after_stop_shows_working_until_the_next_stop() {
    // Recorded shape: a message from another session starts a turn without
    // `UserPromptSubmit`, on the prompt ID of the turn before it.
    let event = |name: &str, tool_use_id: Option<&str>, from_subagent: bool| HookEvent {
        session_id: "s1".into(),
        prompt_id: Some("p1".into()),
        hook_event_name: name.into(),
        tool_use_id: tool_use_id.map(str::to_owned),
        tool_name: tool_use_id.map(|_| "Bash".to_owned()),
        from_subagent,
        ..HookEvent::default()
    };
    let snap = |b: &AttentionBoard| (b.state("claude"), b.turn_state("claude"), b.since_millis("claude"));
    let mut hooked = TurnLedger::default();
    let mut board = AttentionBoard::default();
    let step =
        |hooked: &mut TurnLedger, board: &mut AttentionBoard, name: &str, tool: Option<&str>, sub: bool, at: i64| {
            hooked.apply(&event(name, tool, sub), at);
            board.observe_ledger("claude", hooked, at);
        };

    step(&mut hooked, &mut board, "UserPromptSubmit", None, false, 10);
    step(&mut hooked, &mut board, "Stop", None, false, 20);
    assert_eq!(snap(&board), (Attention::Done, TurnState::Finished, 20));

    step(&mut hooked, &mut board, "PreToolUse", Some("sub-1"), true, 30);
    assert_eq!(
        snap(&board),
        (Attention::Done, TurnState::Finished, 20),
        "a sub-agent tool call"
    );

    step(&mut hooked, &mut board, "PreToolUse", Some("tool-1"), false, 40);
    assert_eq!(snap(&board), (Attention::Working, TurnState::Working, 40));
    assert_eq!(hooked.state, TurnState::Finished, "the ledger keeps the closed turn");

    step(&mut hooked, &mut board, "PostToolUse", Some("tool-1"), false, 50);
    assert_eq!(snap(&board), (Attention::Working, TurnState::Working, 40));

    step(&mut hooked, &mut board, "Stop", None, false, 60);
    assert_eq!(snap(&board), (Attention::Done, TurnState::Finished, 60));

    step(&mut hooked, &mut board, "PreToolUse", Some("tool-2"), false, 70);
    step(&mut hooked, &mut board, "Interrupt", None, false, 80);
    assert_eq!(snap(&board).0, Attention::Done, "an interrupt ends the continued turn");
}

#[test]
fn needs_you_prompt_id_only_reports_active_blocked_prompts() {
    let mut board = AttentionBoard::default();
    assert_eq!(board.needs_you_prompt_id("missing"), None);

    // Failed turn reports Attention::NeedsYou while unseen, but must not produce a prompt_id.
    let working_before_fail = ledger(TurnState::Working, LAUNCH + 5);
    board.observe_ledger("failed", &working_before_fail, LAUNCH + 5);
    let mut failed = ledger(TurnState::Failed, LAUNCH + 10);
    failed.prompt_id = Some("err-prompt".into());
    board.observe_ledger("failed", &failed, LAUNCH + 10);
    assert_eq!(board.state("failed"), Attention::NeedsYou);
    assert_eq!(board.needs_you_prompt_id("failed"), None);

    // Blocked turn with empty prompt_id returns None.
    let mut empty = ledger(TurnState::Blocked, LAUNCH + 10);
    empty.prompt_id = Some(String::new());
    board.observe_ledger("empty", &empty, LAUNCH + 10);
    assert_eq!(board.state("empty"), Attention::NeedsYou);
    assert_eq!(board.needs_you_prompt_id("empty"), None);

    // Active blocked turn with non-empty prompt_id returns Some(id).
    let mut blocked = ledger(TurnState::Blocked, LAUNCH + 10);
    blocked.prompt_id = Some("prompt-42".into());
    blocked.blocked_cause = Some(BlockedCause::Permission);
    board.observe_ledger("blocked", &blocked, LAUNCH + 10);
    assert_eq!(board.state("blocked"), Attention::NeedsYou);
    assert_eq!(board.needs_you_prompt_id("blocked"), Some("prompt-42"));

    // Transitioning out of Blocked clears the prompt_id immediately.
    let working = ledger(TurnState::Working, LAUNCH + 20);
    board.observe_ledger("blocked", &working, LAUNCH + 20);
    assert_eq!(board.needs_you_prompt_id("blocked"), None);
}
