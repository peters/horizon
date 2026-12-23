use super::super::{Attention, AttentionBoard, TerminalStateObservation, next_attention_target};
use super::{ledger, target};
use crate::agent_work::{BlockedCause, BlockedKind, HookEvent, TurnLedger, TurnState, WaitNotification};
use crate::{PanelAgentState, PanelId};
use horizon_conversation::{InterruptMarker, InterruptMarkerKind, PermissionPromptForm, QuestionCardForm};

fn idle_observation() -> TerminalStateObservation {
    TerminalStateObservation {
        panel_state: PanelAgentState::WaitingForInput,
        settled: true,
        terminal_working: false,
        title_working: false,
        interrupt_marker: None,
    }
}

fn question_observation() -> TerminalStateObservation {
    TerminalStateObservation {
        panel_state: PanelAgentState::QuestionOpen(QuestionCardForm::Fallback),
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

/// Drives one full fresh-ledger-read confirmation cycle after the screen has
/// settled at idle: first call queues the fresh read, an unchanged ledger poll
/// completes it, and the next call clears the stale state.
fn reconcile_obs_after_fresh_read(
    board: &mut AttentionBoard,
    panel: &str,
    unchanged_ledger: &TurnLedger,
    observation: TerminalStateObservation,
    idle_at: i64,
    read_at: i64,
) -> bool {
    assert!(
        !board.reconcile_terminal_state(panel, observation, idle_at),
        "must not clear before a fresh ledger read taken after the screen settled at idle"
    );
    let seq = board
        .begin_fresh_ledger_read()
        .expect("idle screen should request a fresh ledger read");
    assert_eq!(board.begin_fresh_ledger_read(), None, "duplicate read not requested");
    assert!(!board.observe_ledger(panel, unchanged_ledger, read_at));
    board.finish_fresh_ledger_read(seq);
    board.reconcile_terminal_state(panel, observation, read_at)
}

fn reconcile_after_fresh_read(
    board: &mut AttentionBoard,
    panel: &str,
    unchanged_ledger: &TurnLedger,
    idle_at: i64,
    read_at: i64,
) -> bool {
    reconcile_obs_after_fresh_read(board, panel, unchanged_ledger, idle_observation(), idle_at, read_at)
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
            title_working: false,
            interrupt_marker: None,
        },
        250,
    ));
    assert_eq!(board.state("claude"), Attention::NeedsYou);

    // Esc closes question and returns to idle prompt -> clears to Idle after one fresh ledger read.
    assert!(reconcile_after_fresh_read(&mut board, "claude", &claude, 300, 310));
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

    // Case 2 without hook: Working -> Esc prints ToolInterrupted marker and title stops -> clears to Idle.
    claude.apply(&hook("p3", "UserPromptSubmit", None, None), 1_000);
    board.observe_ledger("claude", &claude, 1_000);
    assert_eq!(board.state("claude"), Attention::Working);
    assert!(!board.reconcile_terminal_state(
        "claude",
        TerminalStateObservation {
            panel_state: PanelAgentState::Working,
            settled: true,
            terminal_working: true,
            title_working: true,
            interrupt_marker: None,
        },
        1_100,
    ));
    assert_eq!(board.state("claude"), Attention::Working);
    // Idle-looking prompt without a positive interrupt marker keeps Working.
    assert!(!board.reconcile_terminal_state("claude", idle_observation(), 1_150));
    assert_eq!(board.state("claude"), Attention::Working);
    // Positive ToolInterrupted marker + non-spinning title + fresh ledger read clears Working.
    assert!(reconcile_obs_after_fresh_read(
        &mut board,
        "claude",
        &claude,
        interrupted_observation(InterruptMarkerKind::ToolInterrupted, 50),
        1_200,
        1_210,
    ));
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
            title_working: false,
            interrupt_marker: Some(InterruptMarker {
                kind: InterruptMarkerKind::ToolInterrupted,
                line_id: 10,
            }),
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
            title_working: false,
            interrupt_marker: Some(InterruptMarker {
                kind: InterruptMarkerKind::ToolInterrupted,
                line_id: 10,
            }),
        },
        1_100,
    ));
    assert_eq!(board.state("claude"), Attention::Working);

    // Title spinner still active does not clear Working even with an interrupt marker.
    assert!(!board.reconcile_terminal_state(
        "claude",
        TerminalStateObservation {
            panel_state: PanelAgentState::WaitingForInput,
            settled: true,
            terminal_working: false,
            title_working: true,
            interrupt_marker: Some(InterruptMarker {
                kind: InterruptMarkerKind::ToolInterrupted,
                line_id: 10,
            }),
        },
        1_150,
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
            title_working: false,
            interrupt_marker: None,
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
            title_working: false,
            interrupt_marker: None,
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
            title_working: false,
            interrupt_marker: None,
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
            title_working: false,
            interrupt_marker: None,
        },
        250,
    ));
    assert!(!perm_board.reconcile_terminal_state("claude", idle_observation(), 3_600_000));
    assert_eq!(perm_board.state("claude"), Attention::NeedsYou);
}

/// A panel whose tool call waits, as reported by a `Notification` event at 6 200 ms.
fn notified(notification: WaitNotification) -> (AttentionBoard, TurnLedger) {
    let hook = |name: &str, tool: Option<&str>, notification: Option<WaitNotification>| HookEvent {
        session_id: "s1".into(),
        prompt_id: Some("p1".into()),
        hook_event_name: name.into(),
        tool_name: tool.map(Into::into),
        tool_use_id: tool.map(|_| "bash-1".into()),
        notification_type: notification,
        ..HookEvent::default()
    };
    let mut board = AttentionBoard::default();
    let mut claude = TurnLedger::default();
    claude.apply(&hook("UserPromptSubmit", None, None), 100);
    claude.apply(&hook("PreToolUse", Some("Bash"), None), 200);
    board.observe_ledger("claude", &claude, 200);
    assert_eq!(board.state("claude"), Attention::Working);

    // The marker of an earlier turn is still on the screen.
    let mut earlier = interrupted_observation(InterruptMarkerKind::ToolInterrupted, 10);
    earlier.settled = false;
    assert!(!board.reconcile_terminal_state("claude", earlier, 300));

    claude.apply(&hook("Notification", None, Some(notification)), 6_200);
    assert!(board.observe_ledger("claude", &claude, 6_200));
    assert_eq!(board.state("claude"), Attention::NeedsYou);
    (board, claude)
}

#[test]
fn a_prompt_from_a_notification_clears_after_its_screen_closes_without_a_hook() {
    for notification in [WaitNotification::PermissionPrompt, WaitNotification::AgentNeedsInput] {
        for form in [
            PermissionPromptForm::Unknown,
            PermissionPromptForm::Parsed {
                option_count: 3,
                has_default: true,
            },
        ] {
            let (mut board, claude) = notified(notification);
            // A quiet screen alone does not end the wait.
            assert!(!board.reconcile_terminal_state("claude", idle_observation(), 7_000));
            assert_eq!(board.begin_fresh_ledger_read(), None);
            assert_eq!(board.state("claude"), Attention::NeedsYou);

            let mut open = idle_observation();
            open.panel_state = PanelAgentState::PermissionOpen(form);
            assert!(!board.reconcile_terminal_state("claude", open, 7_100));
            assert_eq!(board.state("claude"), Attention::NeedsYou);
            assert!(reconcile_after_fresh_read(&mut board, "claude", &claude, 7_200, 7_210));
            assert_eq!(board.state("claude"), Attention::Idle);
        }
    }
}

#[test]
fn a_notice_that_the_reader_does_not_know_clears_on_the_interrupt_marker_of_its_answer() {
    let (mut board, claude) = notified(WaitNotification::AgentNeedsInput);
    let earlier = interrupted_observation(InterruptMarkerKind::ToolInterrupted, 10);
    assert!(!board.reconcile_terminal_state("claude", earlier, 7_000));
    assert_eq!(board.begin_fresh_ledger_read(), None);
    assert_eq!(board.state("claude"), Attention::NeedsYou);

    let answered = interrupted_observation(InterruptMarkerKind::ToolInterrupted, 20);
    assert!(reconcile_obs_after_fresh_read(
        &mut board, "claude", &claude, answered, 7_200, 7_210
    ));
    assert_eq!(board.state("claude"), Attention::Idle);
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
            title_working: true,
            interrupt_marker: None,
        },
        250,
    ));
    assert!(!board.reconcile_terminal_state("claude", permission_observation(2), 300));
    assert!(!board.reconcile_terminal_state("claude", idle_observation(), 3_600_000));
    assert_eq!(board.state("claude"), Attention::NeedsYou);

    // Once QuestionOpen is observed and then gone, it clears to Idle after a fresh ledger read (only when title is not spinning).
    assert!(!board.reconcile_terminal_state("claude", question_observation(), 3_600_100));
    let mut spinning_idle = idle_observation();
    spinning_idle.title_working = true;
    assert!(!board.reconcile_terminal_state("claude", spinning_idle, 3_600_150));
    assert_eq!(board.state("claude"), Attention::NeedsYou);
    assert!(reconcile_after_fresh_read(
        &mut board, "claude", &claude, 3_600_200, 3_600_210
    ));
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
    assert!(!perm_board.reconcile_terminal_state("claude", permission_observation(3), 60_100));
    assert!(reconcile_after_fresh_read(
        &mut perm_board,
        "claude",
        &perm_ledger,
        60_200,
        60_210
    ));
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
                    title_working: false,
                    interrupt_marker: None,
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

    // Positive interrupt marker clears Working to Background while preserving background_tasks.
    assert!(reconcile_obs_after_fresh_read(
        &mut board,
        "claude",
        &active,
        interrupted_observation(InterruptMarkerKind::ToolInterrupted, 10),
        1_200,
        1_210,
    ));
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

#[test]
fn reconcile_never_marks_normal_stop_or_stop_failure_seen_on_unfocused_panel() {
    let hook = |prompt: &str, name: &str| HookEvent {
        session_id: "s1".into(),
        prompt_id: Some(prompt.into()),
        hook_event_name: name.into(),
        ..HookEvent::default()
    };
    // Case A: normal Stop written at t=200 while reconcile ran at t=250 (later clock!).
    // Reconcile must never touch seen_at_millis; Stop arrives at t=500 with ended_at=200 < 250
    // and must show Done and stay unseen until the person looks at the panel.
    let mut board = AttentionBoard::default();
    let mut claude = TurnLedger::default();
    claude.apply(&hook("p1", "UserPromptSubmit"), 100);
    board.observe_ledger("claude", &claude, 100);
    assert_eq!(board.state("claude"), Attention::Working);

    // Reconcile runs first at t=250 (e.g., an async hook had not landed yet).
    assert!(reconcile_obs_after_fresh_read(
        &mut board,
        "claude",
        &claude,
        interrupted_observation(InterruptMarkerKind::ToolInterrupted, 10),
        220,
        250,
    ));
    assert_eq!(board.state("claude"), Attention::Idle);

    // Now the normal Stop hook (timestamped t=200, earlier than reconcile's t=250) arrives at t=500.
    claude.apply(&hook("p1", "Stop"), 200);
    assert!(board.observe_ledger("claude", &claude, 500));
    assert_eq!(board.state("claude"), Attention::Done);
    assert_eq!(board.since_millis("claude"), 200);

    // Stays Done across further polls until the panel is explicitly looked at or focused.
    assert!(!board.observe_ledger("claude", &claude, 1_000));
    assert_eq!(board.state("claude"), Attention::Done);
    assert!(board.note_look("claude", 1_100));
    assert_eq!(board.state("claude"), Attention::Idle);

    // Case B: StopFailure written at t=1_200 while reconcile ran at t=1_250.
    // Must show NeedsYou (Failed) and stay unseen until looked at.
    claude.apply(&hook("p2", "UserPromptSubmit"), 1_150);
    board.observe_ledger("claude", &claude, 1_150);
    assert_eq!(board.state("claude"), Attention::Working);
    assert!(reconcile_obs_after_fresh_read(
        &mut board,
        "claude",
        &claude,
        interrupted_observation(InterruptMarkerKind::ToolInterrupted, 20),
        1_220,
        1_250,
    ));
    assert_eq!(board.state("claude"), Attention::Idle);

    claude.apply(&hook("p2", "StopFailure"), 1_200);
    assert!(board.observe_ledger("claude", &claude, 1_500));
    assert_eq!(board.state("claude"), Attention::NeedsYou);
    assert_eq!(board.needs_you_cause("claude"), None);
    assert_eq!(board.since_millis("claude"), 1_200);
    assert!(board.note_look("claude", 1_600));
    assert_eq!(board.state("claude"), Attention::Idle);
}

#[test]
fn fresh_ledger_read_prevents_flicker_when_stop_is_already_written_and_isolates_panels() {
    let hook = |prompt: &str, name: &str| HookEvent {
        session_id: "s1".into(),
        prompt_id: Some(prompt.into()),
        hook_event_name: name.into(),
        ..HookEvent::default()
    };
    let interrupt_a = interrupted_observation(InterruptMarkerKind::ToolInterrupted, 10);
    let interrupt_b = interrupted_observation(InterruptMarkerKind::ToolInterrupted, 10);

    let mut board = AttentionBoard::default();
    let mut ledger_a = TurnLedger::default();
    let mut ledger_b = TurnLedger::default();
    ledger_a.apply(&hook("p1", "UserPromptSubmit"), 100);
    ledger_b.apply(&hook("p1", "UserPromptSubmit"), 100);
    board.observe_ledger("a", &ledger_a, 100);
    board.observe_ledger("b", &ledger_b, 100);

    // Panel A's screen shows an interrupt marker at t=200 when Stop was already written at t=200.
    // Reconcile must NOT clear on this frame; it requests a fresh read (seq 1).
    assert!(!board.reconcile_terminal_state("a", interrupt_a, 200));
    assert_eq!(board.state("a"), Attention::Working);
    let seq1 = board.begin_fresh_ledger_read().expect("seq 1");

    // While seq 1 is in flight, panel B's screen shows an interrupt marker at t=205 -> needs its own read (seq 2).
    assert!(!board.reconcile_terminal_state("b", interrupt_b, 205));
    let seq2 = board.begin_fresh_ledger_read().expect("seq 2");
    assert!(seq2 > seq1);

    // Read seq 1 returns Stop for panel A and unchanged Working for panel B.
    ledger_a.apply(&hook("p1", "Stop"), 200);
    assert!(board.observe_ledger("a", &ledger_a, 210));
    assert!(!board.observe_ledger("b", &ledger_b, 210));
    board.finish_fresh_ledger_read(seq1);

    // Panel A moved straight from Working -> Done with zero Idle flicker.
    assert_eq!(board.state("a"), Attention::Done);
    assert_eq!(board.since_millis("a"), 200);

    // Panel B must NOT clear from seq 1 (which started before B became idle).
    assert!(!board.reconcile_terminal_state("b", interrupt_b, 210));
    assert_eq!(board.state("b"), Attention::Working);

    // Once seq 2 (started after B became idle) completes with unchanged ledger, B clears.
    assert!(!board.observe_ledger("b", &ledger_b, 220));
    board.finish_fresh_ledger_read(seq2);
    assert!(board.reconcile_terminal_state("b", interrupt_b, 220));
    assert_eq!(board.state("b"), Attention::Idle);
}

#[test]
fn reconcile_then_permission_question_background_or_late_post_tool_use_wins_with_original_since() {
    let hook = |prompt: &str, name: &str, tool: Option<&str>, id: Option<&str>| HookEvent {
        session_id: "s1".into(),
        prompt_id: Some(prompt.into()),
        hook_event_name: name.into(),
        tool_name: tool.map(Into::into),
        tool_use_id: id.map(Into::into),
        ..HookEvent::default()
    };
    let tool_int = |line| interrupted_observation(InterruptMarkerKind::ToolInterrupted, line);

    // 1. Reconcile then new PermissionRequest raises NeedsYou at once with hook's since_millis.
    let mut board = AttentionBoard::default();
    let mut claude = TurnLedger::default();
    claude.apply(&hook("p1", "UserPromptSubmit", None, None), 100);
    board.observe_ledger("claude", &claude, 100);
    assert!(reconcile_obs_after_fresh_read(
        &mut board,
        "claude",
        &claude,
        tool_int(10),
        200,
        250
    ));
    assert_eq!(board.state("claude"), Attention::Idle);
    claude.apply(&hook("p1", "PermissionRequest", Some("Bash"), Some("perm-1")), 210);
    assert!(board.observe_ledger("claude", &claude, 300));
    assert_eq!(
        (
            board.state("claude"),
            board.needs_you_cause("claude"),
            board.since_millis("claude")
        ),
        (Attention::NeedsYou, Some(BlockedCause::Permission), 210)
    );

    // 1b. Reconcile then mark_unread + new AskUserQuestion raises NeedsYou with Question cause.
    let mut q_board = AttentionBoard::default();
    let mut q_ledger = TurnLedger::default();
    q_ledger.apply(&hook("p1", "UserPromptSubmit", None, None), 100);
    q_board.observe_ledger("claude", &q_ledger, 100);
    assert!(reconcile_obs_after_fresh_read(
        &mut q_board,
        "claude",
        &q_ledger,
        tool_int(10),
        200,
        250
    ));
    assert!(q_board.mark_unread("claude"));
    assert!(!q_board.observe_ledger("claude", &q_ledger, 260));
    assert_eq!(q_board.state("claude"), Attention::Done);
    q_ledger.apply(&hook("p1", "PreToolUse", Some("AskUserQuestion"), Some("q1")), 220);
    assert!(q_board.observe_ledger("claude", &q_ledger, 300));
    assert_eq!(
        (
            q_board.state("claude"),
            q_board.needs_you_cause("claude"),
            q_board.since_millis("claude")
        ),
        (Attention::NeedsYou, Some(BlockedCause::Question), 220)
    );

    // 2. Reconcile then late PostToolUse restores Working; Stop with background_tasks shows Background.
    let mut board2 = AttentionBoard::default();
    let mut turn = TurnLedger::default();
    turn.apply(&hook("p1", "UserPromptSubmit", None, None), 100);
    turn.apply(&hook("p1", "PreToolUse", Some("Bash"), Some("b1")), 150);
    board2.observe_ledger("claude", &turn, 150);
    assert!(reconcile_obs_after_fresh_read(
        &mut board2,
        "claude",
        &turn,
        tool_int(10),
        200,
        250
    ));
    turn.apply(&hook("p1", "PostToolUse", Some("Bash"), Some("b1")), 300);
    assert!(board2.observe_ledger("claude", &turn, 300));
    assert_eq!(
        (board2.state("claude"), board2.since_millis("claude")),
        (Attention::Working, 100)
    );

    let mut bg_stop = ledger(TurnState::Finished, 350);
    bg_stop.session_id = "s1".into();
    bg_stop.prompt_id = Some("p1".into());
    bg_stop.state_changed_at_millis = 350;
    bg_stop.background_tasks = 2;
    assert!(reconcile_obs_after_fresh_read(
        &mut board2,
        "claude",
        &turn,
        tool_int(20),
        360,
        400
    ));
    assert!(board2.observe_ledger("claude", &bg_stop, 500));
    assert_eq!(
        (board2.state("claude"), board2.since_millis("claude")),
        (Attention::Background, 350)
    );
}

#[test]
fn reconcile_preserves_jump_ordering_when_stop_arrives_later() {
    let hook = |prompt: &str, name: &str| HookEvent {
        session_id: "s1".into(),
        prompt_id: Some(prompt.into()),
        hook_event_name: name.into(),
        ..HookEvent::default()
    };
    let mut order_board = AttentionBoard::default();
    let mut older = TurnLedger::default();
    let mut newer = TurnLedger::default();
    older.apply(&hook("p1", "UserPromptSubmit"), 100);
    newer.apply(&hook("p1", "UserPromptSubmit"), 100);
    order_board.observe_ledger("older", &older, 100);
    order_board.observe_ledger("newer", &newer, 100);
    assert!(reconcile_obs_after_fresh_read(
        &mut order_board,
        "older",
        &older,
        interrupted_observation(InterruptMarkerKind::ToolInterrupted, 10),
        850,
        900
    ));
    older.apply(&hook("p1", "Stop"), 200);
    newer.apply(&hook("p1", "Stop"), 300);
    assert!(order_board.observe_ledger("older", &older, 950));
    assert!(order_board.observe_ledger("newer", &newer, 300));
    let targets = [
        target(1, order_board.state("older"), order_board.since_millis("older")),
        target(2, order_board.state("newer"), order_board.since_millis("newer")),
    ];
    assert_eq!(next_attention_target(&targets, None), Some(PanelId(1)));
}

#[test]
fn prompt_interrupt_needs_fresh_idle_evidence() {
    let mut board = AttentionBoard::default();
    let working = ledger(TurnState::Working, 10);
    board.observe_ledger("harbor", &working, 10);
    let mut screen = interrupted_observation(InterruptMarkerKind::PromptInterrupted, 8);
    screen.title_working = true;
    assert!(!board.reconcile_terminal_state("harbor", screen, 20));
    assert_eq!(board.begin_fresh_ledger_read(), None);
    screen.title_working = false;
    screen.settled = false;
    assert!(!board.reconcile_terminal_state("harbor", screen, 30));
    assert_eq!(board.begin_fresh_ledger_read(), None);
    screen.settled = true;
    assert!(reconcile_obs_after_fresh_read(
        &mut board, "harbor", &working, screen, 40, 50
    ));
    assert_eq!(board.state("harbor"), Attention::Idle);

    let mut later = ledger(TurnState::Working, 60);
    later.prompt_id = Some("new-request".to_owned());
    board.observe_ledger("harbor", &later, 60);
    assert!(!board.reconcile_terminal_state("harbor", screen, 70));
    assert_eq!(board.begin_fresh_ledger_read(), None);
    assert_eq!(board.state("harbor"), Attention::Working);
}
