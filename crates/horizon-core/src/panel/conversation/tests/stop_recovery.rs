use std::fs;
use std::time::{Duration, Instant};

use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{
    AgentInputField, AgentKind, ComposerAction, ComposerDraft, ComposerError, ComposerLimits, QuestionFocus,
    extract_agent_input_field,
};

use super::conversation_fixtures_root;
use crate::panel::conversation::composer::{
    ComposerWriteOutcome, MAX_CLEAR_PRESSES_PER_ROUND, MAX_CLEAR_ROUNDS, PanelAgentState, RemoteTerminalInputKind,
    STOP_CLEAR_BYTE, STOP_CLEAR_OBSERVE_STEP, STOP_RESTORE_OBSERVE_WINDOW, StopPromptRecovery, StopRecoveryStep,
    check_input_field_for_composer_send, clear_bytes_for_lines, field_text_is_sent_prefix, field_text_matches_sent,
    plan_composer_action_with_context, strip_bracketed_paste, validate_remote_raw_bytes_with_input_field,
};

fn load_fixture_lines(file: &str) -> TerminalLines {
    let path = conversation_fixtures_root().join("terminal").join(file);
    let raw = fs::read_to_string(&path).unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
    let decoded = raw.replace("\\x1b", "\x1b");
    TerminalLines::from_raw_lines(0, decoded.lines())
}

#[test]
fn real_claude_case_a_restores_prompt_and_clears_until_screen_confirms_empty() {
    let lines = load_fixture_lines("claude-stop-a-before-reply.txt");
    let observed = extract_agent_input_field(AgentKind::Claude, &lines);
    assert_eq!(
        observed,
        AgentInputField::NonEmpty {
            text: "Write a 50-line essay about coastal kelp forests.".to_owned(),
            line_count: 1,
        }
    );

    let mut recovery = StopPromptRecovery::new();
    let mut draft = ComposerDraft::new();
    draft
        .set_text("Write a 50-line essay about coastal kelp forests.".to_owned())
        .expect("draft fits");
    recovery.note_composer_submit(draft.text.clone(), Some(draft.clone()));

    let t0 = Instant::now();
    recovery.note_interrupt(t0);
    assert!(recovery.is_active());
    assert!(!recovery.is_clearing());

    let step1 = recovery.observe(t0 + Duration::from_millis(50), &observed);
    assert_eq!(
        step1,
        StopRecoveryStep::RestoreAndClear {
            restored_text: draft.text.clone(),
            restored_draft: Some(draft),
            clear_bytes: vec![STOP_CLEAR_BYTE; 2],
        }
    );
    assert!(recovery.is_clearing());

    // While clearing is running, a composer send is refused on both desktop and away paths.
    let desktop_refused = plan_composer_action_with_context(
        &ComposerAction::Submit {
            text: "Reply with only: STOP_A_NEXT".to_owned(),
            attachments: Vec::new(),
        },
        AgentKind::Claude,
        PanelAgentState::WaitingForInput,
        None,
        true,
        &observed,
        recovery.is_clearing(),
    );
    assert_eq!(
        desktop_refused,
        ComposerWriteOutcome::Refused(ComposerError::StopClearInProgress)
    );
    assert_eq!(
        validate_remote_raw_bytes_with_input_field(
            PanelAgentState::WaitingForInput,
            RemoteTerminalInputKind::ComposerSubmit,
            &observed,
            recovery.is_clearing(),
        ),
        Err(ComposerError::StopClearInProgress)
    );

    // Once the screen confirms the field is empty, recovery finishes with zero extra writes.
    let step2 = recovery.observe(t0 + Duration::from_millis(90), &AgentInputField::Empty);
    assert_eq!(step2, StopRecoveryStep::Completed);
    assert!(!recovery.is_active());
    assert!(!recovery.is_clearing());

    // Next send goes cleanly into the empty field.
    let next_send = plan_composer_action_with_context(
        &ComposerAction::Submit {
            text: "Reply with only: STOP_A_NEXT".to_owned(),
            attachments: Vec::new(),
        },
        AgentKind::Claude,
        PanelAgentState::WaitingForInput,
        None,
        true,
        &AgentInputField::Empty,
        recovery.is_clearing(),
    );
    assert!(matches!(next_send, ComposerWriteOutcome::Write(_)));
}

#[test]
fn real_claude_cases_b_and_c_leave_field_empty_and_write_zero_clear_bytes() {
    for (label, fixture) in [
        ("case_b_streaming", "claude-stop-b-streaming.txt"),
        ("case_c_running_tool", "claude-stop-c-tool.txt"),
    ] {
        let lines = load_fixture_lines(fixture);
        let observed = extract_agent_input_field(AgentKind::Claude, &lines);
        assert_eq!(observed, AgentInputField::Empty, "{label} field must be empty");

        let mut recovery = StopPromptRecovery::new();
        recovery.note_composer_submit("Run a long task".to_owned(), None);
        let t0 = Instant::now();
        recovery.note_interrupt(t0);

        assert_eq!(
            recovery.observe(t0 + Duration::from_millis(100), &observed),
            StopRecoveryStep::Noop,
            "{label} must not emit clear bytes while field is empty"
        );
        assert_eq!(
            recovery.observe(t0 + STOP_RESTORE_OBSERVE_WINDOW, &observed),
            StopRecoveryStep::Expired,
            "{label} watch expires cleanly"
        );
        assert!(!recovery.is_active());
    }
}

#[test]
fn real_claude_case_d_restores_stopped_prompt_without_losing_next_draft() {
    let lines = load_fixture_lines("claude-stop-d-queued.txt");
    let observed = extract_agent_input_field(AgentKind::Claude, &lines);
    assert_eq!(
        observed,
        AgentInputField::NonEmpty {
            text: "Write a 35-line rhyming poem about tide pools.".to_owned(),
            line_count: 1,
        }
    );

    let mut recovery = StopPromptRecovery::new();
    recovery.note_composer_submit("Write a 35-line rhyming poem about tide pools.".to_owned(), None);
    let t0 = Instant::now();
    recovery.note_interrupt(t0);

    let step = recovery.observe(t0 + Duration::from_millis(50), &observed);
    assert_eq!(
        step,
        StopRecoveryStep::RestoreAndClear {
            restored_text: "Write a 35-line rhyming poem about tide pools.".to_owned(),
            restored_draft: None,
            clear_bytes: vec![STOP_CLEAR_BYTE; 2],
        }
    );
    assert_eq!(
        recovery.observe(t0 + Duration::from_millis(120), &AgentInputField::Empty),
        StopRecoveryStep::Completed
    );
}

fn sent_draft(text: &str) -> ComposerDraft {
    let mut draft = ComposerDraft::new();
    draft.set_text(text).expect("draft fits");
    draft
}

fn field(text: &str) -> AgentInputField {
    AgentInputField::NonEmpty {
        text: text.to_owned(),
        line_count: text.lines().count(),
    }
}

/// agy puts all of its queued messages back into its field, one per line.
#[test]
fn stop_restores_the_queued_messages_of_the_turn_as_one_draft() {
    let mut recovery = StopPromptRecovery::new();
    recovery.note_composer_submit("Count the boats".to_owned(), Some(sent_draft("Count the boats")));
    for text in ["Then the piers", "Then the gulls"] {
        recovery.note_queued_submit(text.to_owned(), Some(sent_draft(text)));
    }
    let t0 = Instant::now();
    recovery.note_interrupt(t0);
    let step = recovery.observe(t0 + Duration::from_millis(50), &field("Then the piers\nThen the gulls"));
    let StopRecoveryStep::RestoreAndClear {
        restored_text,
        restored_draft,
        clear_bytes,
    } = step
    else {
        panic!("expected both queued messages back, got {step:?}");
    };
    assert_eq!(restored_text, "Then the piers\nThen the gulls");
    assert_eq!(restored_draft, Some(sent_draft("Then the piers\nThen the gulls")));
    assert!(!clear_bytes.is_empty() && clear_bytes.iter().all(|byte| *byte == STOP_CLEAR_BYTE));
}

#[test]
fn stop_leaves_queued_text_in_the_field_when_one_draft_cannot_hold_it() {
    let half = "a".repeat(ComposerLimits::MAX_DRAFT_BYTES / 2 + 1);
    let mut recovery = StopPromptRecovery::new();
    recovery.note_composer_submit(half.clone(), Some(sent_draft(&half)));
    recovery.note_queued_submit(half.clone(), Some(sent_draft(&half)));
    let t0 = Instant::now();
    recovery.note_interrupt(t0);
    let step = recovery.observe(t0 + Duration::from_millis(50), &field(&format!("{half}\n{half}")));
    assert!(
        !matches!(step, StopRecoveryStep::RestoreAndClear { .. }),
        "Horizon must not clear text that it cannot give back"
    );
}

#[test]
fn multiline_and_wrapped_prompts_match_and_clear_in_bounded_rounds() {
    // Multi-line prompt with explicit newlines.
    let multiline_sent = "Line one\nLine two\nLine three";
    assert!(field_text_matches_sent(
        multiline_sent,
        "Line one\nLine two\nLine three"
    ));

    // Prompt longer than field width (word-boundary wrap + mid-word URL wrap).
    let long_sent = "Inspect https://example.com/very/long/path/tide_pool_notes.txt and summarize every station.";
    let wrapped_obs = "Inspect https://example.com/very/long/\npath/tide_pool_notes.txt and\nsummarize every station.";
    assert!(field_text_matches_sent(long_sent, wrapped_obs));
    assert!(field_text_is_sent_prefix(
        long_sent,
        "Inspect https://example.com/very/long/"
    ));

    // Partial deletion across multiple bounded Ctrl-U rounds stops immediately when Empty.
    let mut recovery = StopPromptRecovery::new();
    recovery.note_composer_submit(multiline_sent.to_owned(), None);
    let t0 = Instant::now();
    recovery.note_interrupt(t0);

    let round1 = recovery.observe(
        t0 + Duration::from_millis(40),
        &AgentInputField::NonEmpty {
            text: multiline_sent.to_owned(),
            line_count: 3,
        },
    );
    assert_eq!(
        round1,
        StopRecoveryStep::RestoreAndClear {
            restored_text: multiline_sent.to_owned(),
            restored_draft: None,
            clear_bytes: clear_bytes_for_lines(3),
        }
    );
    // Before STOP_CLEAR_OBSERVE_STEP elapses, no duplicate write is emitted.
    let too_early = recovery.observe(
        t0 + Duration::from_millis(60),
        &AgentInputField::NonEmpty {
            text: "Line one".to_owned(),
            line_count: 1,
        },
    );
    assert_eq!(too_early, StopRecoveryStep::Noop);

    // After STOP_CLEAR_OBSERVE_STEP, remaining prefix triggers one more bounded clear round.
    let round2 = recovery.observe(
        t0 + Duration::from_millis(40) + STOP_CLEAR_OBSERVE_STEP,
        &AgentInputField::NonEmpty {
            text: "Line one".to_owned(),
            line_count: 1,
        },
    );
    assert_eq!(
        round2,
        StopRecoveryStep::ClearMore {
            clear_bytes: clear_bytes_for_lines(1),
        }
    );

    // Screen confirms empty -> Completed.
    assert_eq!(
        recovery.observe(
            t0 + Duration::from_millis(40) + STOP_CLEAR_OBSERVE_STEP + Duration::from_millis(20),
            &AgentInputField::Empty,
        ),
        StopRecoveryStep::Completed
    );

    // Clear round cap stops runaway loops when a broken terminal never empties.
    let mut stuck = StopPromptRecovery::new();
    let twenty_lines = (1..=20).map(|i| format!("row {i}")).collect::<Vec<_>>().join("\n");
    stuck.note_composer_submit(twenty_lines.clone(), None);
    let mut clock = t0;
    stuck.note_interrupt(clock);
    let field = AgentInputField::NonEmpty {
        text: twenty_lines,
        line_count: 20,
    };
    let first = stuck.observe(clock, &field);
    assert!(matches!(
        first,
        StopRecoveryStep::RestoreAndClear { ref clear_bytes, .. }
            if clear_bytes.len() == MAX_CLEAR_PRESSES_PER_ROUND
    ));
    let mut extra_rounds = 0usize;
    loop {
        clock += STOP_CLEAR_OBSERVE_STEP;
        match stuck.observe(clock, &field) {
            StopRecoveryStep::ClearMore { clear_bytes } => {
                assert_eq!(clear_bytes.len(), MAX_CLEAR_PRESSES_PER_ROUND);
                extra_rounds += 1;
            }
            StopRecoveryStep::Expired => break,
            other => panic!("unexpected step for stuck terminal: {other:?}"),
        }
    }
    assert_eq!(extra_rounds + 1, MAX_CLEAR_ROUNDS);
    assert!(!stuck.is_active());
}

#[test]
fn text_above_a_wrapped_codex_status_line_blocks_the_next_message() {
    for columns in [80, 60, 45] {
        let path = conversation_fixtures_root().join(format!("codex-0-180-0-status-{columns}-columns.txt"));
        let screen = fs::read_to_string(&path).unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
        let field = extract_agent_input_field(AgentKind::Codex, &TerminalLines::from_raw_lines(0, screen.lines()));
        assert_eq!(
            check_input_field_for_composer_send(PanelAgentState::WaitingForInput, &field, false),
            Err(ComposerError::TerminalInputNotEmpty),
            "{columns} columns"
        );
    }
}

#[test]
fn foreign_text_in_terminal_is_never_cleared_and_blocks_both_desktop_and_away_sends() {
    assert!(!field_text_matches_sent("foo bar", "foobar"));
    assert!(!field_text_matches_sent("hello world", "hello"));
    assert!(!field_text_matches_sent("hello", "hello world"));

    let foreign = AgentInputField::NonEmpty {
        text: "text typed by person in terminal".to_owned(),
        line_count: 1,
    };

    // After Stop, foreign text must never be cleared.
    let mut recovery = StopPromptRecovery::new();
    recovery.note_composer_submit("different prompt sent earlier".to_owned(), None);
    let t0 = Instant::now();
    recovery.note_interrupt(t0);
    assert_eq!(
        recovery.observe(t0 + Duration::from_millis(50), &foreign),
        StopRecoveryStep::StoppedForeignText
    );
    assert!(!recovery.is_active());

    // General guard refuses both desktop and away composer sends until the field is empty.
    assert_eq!(
        check_input_field_for_composer_send(PanelAgentState::WaitingForInput, &foreign, false),
        Err(ComposerError::TerminalInputNotEmpty)
    );
    assert_eq!(
        plan_composer_action_with_context(
            &ComposerAction::Submit {
                text: "next composer message".to_owned(),
                attachments: Vec::new(),
            },
            AgentKind::Claude,
            PanelAgentState::WaitingForInput,
            None,
            true,
            &foreign,
            false,
        ),
        ComposerWriteOutcome::Refused(ComposerError::TerminalInputNotEmpty)
    );
    assert_eq!(
        validate_remote_raw_bytes_with_input_field(
            PanelAgentState::WaitingForInput,
            RemoteTerminalInputKind::ComposerSubmit,
            &foreign,
            false,
        ),
        Err(ComposerError::TerminalInputNotEmpty)
    );
    // Direct terminal input from an away device still passes so the person can clear it.
    assert_eq!(
        validate_remote_raw_bytes_with_input_field(
            PanelAgentState::WaitingForInput,
            RemoteTerminalInputKind::DirectTerminalInput,
            &foreign,
            false,
        ),
        Ok(())
    );
}

#[test]
fn codex_stop_is_unchanged_and_paste_mode_on_or_off_matches_restored_prompt() {
    // Differential: real Codex STOP recording leaves the field empty -> zero Ctrl-U bytes.
    let codex_stop = load_fixture_lines("codex-stop-a-before-reply.txt");
    let codex_field = extract_agent_input_field(AgentKind::Codex, &codex_stop);
    assert_eq!(codex_field, AgentInputField::Empty);

    let mut recovery = StopPromptRecovery::new();
    recovery.note_composer_submit(
        "Write a detailed 50-line essay about intertidal barnacles.".to_owned(),
        None,
    );
    let t0 = Instant::now();
    recovery.note_interrupt(t0);
    assert_eq!(
        recovery.observe(t0 + Duration::from_millis(100), &codex_field),
        StopRecoveryStep::Noop
    );
    assert_eq!(
        recovery.observe(t0 + STOP_RESTORE_OBSERVE_WINDOW, &codex_field),
        StopRecoveryStep::Expired
    );

    // Paste mode ON vs OFF both yield the exact same normalized sent text.
    for bracketed_paste in [true, false] {
        let outcome = plan_composer_action_with_context(
            &ComposerAction::Submit {
                text: "Write a 50-line essay about coastal kelp forests.".to_owned(),
                attachments: Vec::new(),
            },
            AgentKind::Claude,
            PanelAgentState::WaitingForInput,
            None,
            bracketed_paste,
            &AgentInputField::Empty,
            false,
        );
        let ComposerWriteOutcome::Write(plan) = outcome else {
            panic!("expected Write for bracketed_paste={bracketed_paste}");
        };
        let sent = String::from_utf8(strip_bracketed_paste(&plan.initial)).expect("utf8");
        assert!(field_text_matches_sent(
            &sent,
            "Write a 50-line essay about coastal kelp forests."
        ));
    }
}

#[test]
fn send_guard_does_not_block_question_card_answers_or_tab_navigation() {
    use horizon_conversation::{ForwardedKey, QuestionCardForm};

    let stale_non_empty = AgentInputField::NonEmpty {
        text: "stale text".to_owned(),
        line_count: 1,
    };
    let form = QuestionCardForm::SingleSelect {
        option_count: 2,
        tab_count: 2,
        active_tab: Some(0),
        has_cursor: true,
        free_text_option: Some(2),
        focus: QuestionFocus::Choice,
    };
    let state = PanelAgentState::QuestionOpen(form);

    // Answering a question card is not a composer send into the agent's normal input field.
    assert_eq!(
        check_input_field_for_composer_send(state, &stale_non_empty, false),
        Ok(())
    );
    assert_eq!(
        check_input_field_for_composer_send(state, &stale_non_empty, true),
        Ok(())
    );

    // Free-text question answer, option click, tab switch, and forwarded key all succeed.
    assert!(matches!(
        plan_composer_action_with_context(
            &ComposerAction::Submit {
                text: "custom answer".to_owned(),
                attachments: Vec::new(),
            },
            AgentKind::Claude,
            state,
            None,
            true,
            &stale_non_empty,
            true,
        ),
        ComposerWriteOutcome::Write(_)
    ));
    assert!(matches!(
        plan_composer_action_with_context(
            &ComposerAction::AnswerQuestion { option: 0 },
            AgentKind::Claude,
            state,
            None,
            true,
            &stale_non_empty,
            true,
        ),
        ComposerWriteOutcome::Write(_)
    ));
    assert!(matches!(
        plan_composer_action_with_context(
            &ComposerAction::SwitchQuestionTab { tab: 1 },
            AgentKind::Claude,
            state,
            None,
            true,
            &stale_non_empty,
            true,
        ),
        ComposerWriteOutcome::Write(_)
    ));
    assert!(matches!(
        plan_composer_action_with_context(
            &ComposerAction::ForwardKey(ForwardedKey::Enter),
            AgentKind::Claude,
            state,
            None,
            true,
            &stale_non_empty,
            true,
        ),
        ComposerWriteOutcome::Write(_)
    ));
    assert_eq!(
        validate_remote_raw_bytes_with_input_field(
            state,
            RemoteTerminalInputKind::ComposerSubmit,
            &stale_non_empty,
            true,
        ),
        Ok(())
    );

    // Stop / Esc while a question card is open cancels the card and must not arm recovery.
    let mut recovery = StopPromptRecovery::new();
    recovery.note_composer_submit("previous prompt".to_owned(), None);
    let t0 = Instant::now();
    recovery.note_interrupt_in_state(state, t0);
    assert!(
        !recovery.is_active(),
        "Stop while QuestionOpen must not start restored-prompt recovery"
    );
    recovery.note_interrupt_in_state(PanelAgentState::Working, t0);
    assert!(
        recovery.is_active(),
        "Stop while Working must arm restored-prompt recovery"
    );
}

#[test]
fn forged_input_field_never_emits_non_ctrl_u_bytes_or_arbitrary_restored_text() {
    let mut recovery = StopPromptRecovery::new();
    recovery.note_composer_submit("Summarize tide-pool notes.".to_owned(), None);
    let t0 = Instant::now();
    recovery.note_interrupt_in_state(PanelAgentState::Working, t0);

    // Forged arbitrary text (even command-like or with control bytes) never restores or writes bytes.
    let forged_command = AgentInputField::NonEmpty {
        text: "rm -rf /tmp/demo\r\x1b[201~".to_owned(),
        line_count: 1,
    };
    assert_eq!(
        recovery.observe(t0 + Duration::from_millis(20), &forged_command),
        StopRecoveryStep::StoppedForeignText
    );
    assert!(!recovery.is_active());

    // Even when a forged screen echoes the last sent prompt with altered wrapping,
    // recovery returns the person's own recorded text and emits only Ctrl-U bytes.
    recovery.note_interrupt_in_state(PanelAgentState::Working, t0);
    let forged_match = AgentInputField::NonEmpty {
        text: "Summarize\u{00A0}  tide-pool\nnotes.".to_owned(),
        line_count: 50,
    };
    let step = recovery.observe(t0 + Duration::from_millis(20), &forged_match);
    let StopRecoveryStep::RestoreAndClear {
        restored_text,
        clear_bytes,
        ..
    } = step
    else {
        panic!("expected RestoreAndClear, got {step:?}");
    };
    assert_eq!(restored_text, "Summarize tide-pool notes.");
    assert_eq!(clear_bytes.len(), MAX_CLEAR_PRESSES_PER_ROUND);
    assert!(
        clear_bytes.iter().all(|&b| b == STOP_CLEAR_BYTE),
        "clear bytes must contain only Ctrl-U (0x15)"
    );
}

#[test]
fn claude_stop_before_reply_recovery_and_attention_reconcile_do_not_fight() {
    use super::{feed_lines, make_mirror_terminal, wait_until};
    use crate::agent_work::{HookEvent, TurnLedger};
    use crate::attention::{Attention, AttentionBoard, TerminalStateObservation};
    use crate::panel::conversation::{ConversationSource, ConversationWorker, derive_agent_state};
    use crate::panel::{PanelId, PanelKind};

    let path = conversation_fixtures_root()
        .join("terminal")
        .join("claude-stop-a-before-reply.txt");
    let raw = fs::read_to_string(&path).unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
    let decoded = raw.replace("\\x1b", "\x1b").replace("\\x20", " ");
    let raw_lines: Vec<&str> = decoded.split('\n').collect();

    let terminal = make_mirror_terminal(50, 200, 1_024);
    feed_lines(&terminal, &raw_lines);

    let worker = ConversationWorker::new();
    let mut source = ConversationSource::new(PanelId(1), PanelKind::Claude);
    let t0 = Instant::now();
    source.update_at(&terminal, &worker, true, true, t0);
    wait_until(
        || {
            let _ = source.poll();
            source.is_settled(&terminal)
        },
        "worker must settle claude-stop-a-before-reply snapshot",
    );

    let expected_prompt = "Write a 50-line essay about coastal kelp forests.";
    assert_eq!(
        source.input_field(),
        &AgentInputField::NonEmpty {
            text: expected_prompt.to_owned(),
            line_count: 1,
        }
    );
    assert_eq!(source.interrupt_marker(), None);
    let doc = source.current().expect("conversation document built");
    let panel_state = derive_agent_state(Some(&doc), crate::AgentProcessLife::Alive, source.is_alternate_screen());
    assert_eq!(panel_state, PanelAgentState::WaitingForInput);

    // Stop recovery sees the restored prompt and begins bounded Ctrl-U clearing.
    let mut recovery = StopPromptRecovery::new();
    recovery.note_composer_submit(expected_prompt.to_owned(), None);
    recovery.note_interrupt_in_state(PanelAgentState::Working, t0);
    assert_eq!(
        recovery.observe(t0 + Duration::from_millis(50), source.input_field()),
        StopRecoveryStep::RestoreAndClear {
            restored_text: expected_prompt.to_owned(),
            restored_draft: None,
            clear_bytes: vec![STOP_CLEAR_BYTE; 2],
        }
    );
    assert!(recovery.is_clearing());

    // Attention reconciliation sees no interrupt marker, so it keeps Working
    // without requesting a fresh-ledger clear or fighting Stop recovery.
    let mut board = AttentionBoard::default();
    let mut ledger = TurnLedger::default();
    ledger.apply(
        &HookEvent {
            session_id: "s1".into(),
            prompt_id: Some("p1".into()),
            hook_event_name: "UserPromptSubmit".into(),
            ..HookEvent::default()
        },
        100,
    );
    assert!(board.observe_ledger("claude", &ledger, 100));
    assert_eq!(board.state("claude"), Attention::Working);

    let observation = TerminalStateObservation {
        panel_state,
        settled: source.is_settled(&terminal),
        terminal_working: false,
        title_working: false,
        interrupt_marker: source.interrupt_marker(),
    };
    assert!(!board.reconcile_terminal_state("claude", observation, 200));
    assert_eq!(board.begin_fresh_ledger_read(), None);
    assert_eq!(board.state("claude"), Attention::Working);

    // Once clearing finishes, recovery completes while attention still holds Working.
    assert_eq!(
        recovery.observe(t0 + Duration::from_millis(90), &AgentInputField::Empty),
        StopRecoveryStep::Completed
    );
    assert!(!recovery.is_active());
    assert!(!board.reconcile_terminal_state("claude", observation, 250));
    assert_eq!(board.state("claude"), Attention::Working);
}
