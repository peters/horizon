use std::time::{Duration, Instant};

use horizon_conversation::reader::{
    RawQuestionForm, RawQuestionOption, RawQuestionReview, RawQuestionState, RawQuestionTab, RawReviewAnswer,
};
use horizon_conversation::{
    AgentKind, AssetRef, Block, BlockBody, BlockId, ComposerAction, ComposerError, ConversationDocument, DelayedWrite,
    PROMPT_SUBMIT_ENTER_DELAY, Question, QuestionCardForm, QuestionOption, QuestionReviewAnswer, QuestionTab,
    StatusLine,
};

use crate::panel::PanelId;
use crate::panel::conversation::composer::{
    ComposerWriteOutcome, DelayedTerminalWrites, DelayedWriteDecision, DueDelayedWrite, ExpectedPanelStates,
    PanelAgentState, derive_agent_state, interrupt_bytes_for_agent, plan_composer_action, plan_panel_submit,
    plan_question_option_bytes, plan_question_skip_bytes, plan_question_submit_bytes, validate_delayed_submit_write,
};

fn doc_with(blocks: Vec<Block>, status: Option<&str>) -> ConversationDocument {
    ConversationDocument {
        has_conversation_form: true,
        blocks,
        status: status.map(|text| StatusLine { text: text.to_owned() }),
        revision: 1,
        ..ConversationDocument::default()
    }
}

fn single_select_question(option_count: usize, allow_free_text: bool, tab_count: usize) -> Question {
    Question {
        title: "Which storage backend?".to_owned(),
        prompt: None,
        options: (0..option_count)
            .map(|i| QuestionOption {
                label: format!("Option {}", i + 1),
                description: None,
                selected: i == 0,
            })
            .collect(),
        multi_select: false,
        tabs: (0..tab_count)
            .map(|i| QuestionTab {
                title: format!("Tab {i}"),
                answered: false,
            })
            .collect(),
        active_tab: None,
        review: Vec::new(),
        allow_free_text,
        submit_steps: None,
    }
}

fn multi_select_question(option_count: usize, allow_free_text: bool, tab_count: usize) -> Question {
    Question {
        title: "Which folders can go?".to_owned(),
        prompt: None,
        options: (0..option_count)
            .map(|i| QuestionOption {
                label: format!("Option {}", i + 1),
                description: None,
                selected: i == 0,
            })
            .collect(),
        multi_select: true,
        tabs: (0..tab_count)
            .map(|i| QuestionTab {
                title: format!("Tab {i}"),
                answered: false,
            })
            .collect(),
        active_tab: None,
        review: Vec::new(),
        allow_free_text,
        submit_steps: None,
    }
}

fn review_question(tab_count: usize) -> Question {
    Question {
        title: "Review your answers".to_owned(),
        prompt: None,
        options: vec![
            QuestionOption {
                label: "Submit answers".to_owned(),
                description: None,
                selected: true,
            },
            QuestionOption {
                label: "Cancel".to_owned(),
                description: None,
                selected: false,
            },
        ],
        multi_select: false,
        tabs: (0..tab_count)
            .map(|i| QuestionTab {
                title: format!("Tab {i}"),
                answered: true,
            })
            .collect(),
        active_tab: None,
        review: vec![QuestionReviewAnswer {
            question: "Which color?".to_owned(),
            answer: "Blue".to_owned(),
        }],
        allow_free_text: false,
        submit_steps: None,
    }
}

fn fallback_question() -> Question {
    Question {
        title: "Question".to_owned(),
        prompt: Some("Unparsed prompt text".to_owned()),
        options: Vec::new(),
        multi_select: false,
        tabs: Vec::new(),
        active_tab: None,
        review: Vec::new(),
        allow_free_text: false,
        submit_steps: None,
    }
}

#[test]
fn derive_agent_state_covers_all_five_states_and_precedence() {
    let idle_doc = doc_with(Vec::new(), None);
    let completed_claude_doc = doc_with(Vec::new(), Some("Cooked for 10s · done 8:56 PM"));
    let working_doc = doc_with(Vec::new(), Some("Running workspace tests…"));
    let working_codex_doc = doc_with(Vec::new(), Some("Working (4s • esc to interrupt)"));
    let question_doc = doc_with(
        vec![Block {
            id: BlockId::new(10),
            body: BlockBody::Question(single_select_question(2, true, 2)),
        }],
        Some("Waiting…"),
    );

    assert_eq!(
        derive_agent_state(Some(&idle_doc), crate::AgentProcessLife::Alive, false),
        PanelAgentState::WaitingForInput
    );
    assert_eq!(
        derive_agent_state(Some(&completed_claude_doc), crate::AgentProcessLife::Alive, false),
        PanelAgentState::WaitingForInput
    );
    for done_status in [
        "Cooked for 14m 0s · done 6:49 AM · 1 shell still running",
        "Churned for 1m 12s · done 9:05 AM · 2 shells still running",
        "Baked for 5.3s · done 8:15 AM",
        "Brewed for 7s · done 6:11 AM",
        "Worked for 8s • 6:14 AM",
    ] {
        let doc = doc_with(Vec::new(), Some(done_status));
        assert_eq!(
            derive_agent_state(Some(&doc), crate::AgentProcessLife::Alive, false),
            PanelAgentState::WaitingForInput,
            "completed turn must be idle: {done_status:?}"
        );
        assert_eq!(
            crate::panel::conversation::composer::derive_agent_state_with_status(
                Some(&doc),
                crate::AgentProcessLife::Alive,
                false,
                crate::agents::AgentStatus::Working,
            ),
            PanelAgentState::WaitingForInput,
            "completed turn must stay idle even with stale terminal working flag: {done_status:?}"
        );
    }
    assert_eq!(
        derive_agent_state(Some(&working_doc), crate::AgentProcessLife::Alive, false),
        PanelAgentState::Working
    );
    assert_eq!(
        derive_agent_state(Some(&working_codex_doc), crate::AgentProcessLife::Alive, false),
        PanelAgentState::Working
    );
    // Question takes precedence over a status line and carries the exact card form.
    assert_eq!(
        derive_agent_state(Some(&question_doc), crate::AgentProcessLife::Alive, false),
        PanelAgentState::QuestionOpen(QuestionCardForm::SingleSelect {
            option_count: 2,
            free_text_option: Some(3),
            tab_count: 2,
            active_tab: None,
            has_cursor: true,
        })
    );
    // Alternate screen takes precedence over question and working.
    assert_eq!(
        derive_agent_state(Some(&question_doc), crate::AgentProcessLife::Alive, true),
        PanelAgentState::AlternateScreen
    );
    // NotStarted and Exited take precedence over everything.
    assert_eq!(
        derive_agent_state(Some(&question_doc), crate::AgentProcessLife::NotStarted, true),
        PanelAgentState::Starting
    );
    assert_eq!(
        derive_agent_state(None, crate::AgentProcessLife::NotStarted, false),
        PanelAgentState::Starting
    );
    assert_eq!(
        derive_agent_state(Some(&question_doc), crate::AgentProcessLife::Ended, true),
        PanelAgentState::Exited
    );
    assert_eq!(
        derive_agent_state(None, crate::AgentProcessLife::Ended, false),
        PanelAgentState::Exited
    );
    assert_eq!(
        derive_agent_state(None, crate::AgentProcessLife::Alive, false),
        PanelAgentState::WaitingForInput
    );
}

#[test]
fn submit_plan_respects_bracketed_paste_mode_and_control_byte_sanitization() {
    let with_bp = plan_panel_submit(
        "line 1\x1b[201~\x03\nline 2",
        &[AssetRef::new("/home/demo/chart.png")],
        PanelAgentState::WaitingForInput,
        true,
    )
    .expect("plan with bracketed paste");
    assert_eq!(
        with_bp.initial,
        b"\x1b[200~/home/demo/chart.png line 1[201~\nline 2\x1b[201~"
    );
    assert_eq!(
        with_bp.follow_up,
        Some(DelayedWrite {
            delay: PROMPT_SUBMIT_ENTER_DELAY,
            bytes: b"\r".to_vec(),
        })
    );

    let without_bp = plan_panel_submit("hello world", &[], PanelAgentState::WaitingForInput, false)
        .expect("plan without bracketed paste");
    assert_eq!(without_bp.initial, b"hello world");
    assert_eq!(
        without_bp.follow_up,
        Some(DelayedWrite {
            delay: PROMPT_SUBMIT_ENTER_DELAY,
            bytes: b"\r".to_vec(),
        })
    );
}

fn raw_review_question() -> RawQuestionState {
    RawQuestionState::Parsed(RawQuestionForm {
        tabs: vec![RawQuestionTab {
            title: "Color".to_owned(),
            is_answered: true,
        }],
        active_tab: None,
        question: "Review your answers".to_owned(),
        options: vec![
            RawQuestionOption {
                number: 1,
                label: "Submit answers".to_owned(),
                description: String::new(),
                is_checked: false,
            },
            RawQuestionOption {
                number: 2,
                label: "Cancel".to_owned(),
                description: String::new(),
                is_checked: false,
            },
        ],
        other_option_number: None,
        submit_option_number: None,
        is_multi_select: false,
        cursor_number: Some(1),
        review: Some(RawQuestionReview {
            tabs: vec!["Color".to_owned()],
            answers: vec![RawReviewAnswer {
                question: "Which color?".to_owned(),
                value: "Blue".to_owned(),
            }],
        }),
    })
}

fn raw_custom_other_question(other_option_number: Option<usize>) -> RawQuestionState {
    RawQuestionState::Parsed(RawQuestionForm {
        tabs: Vec::new(),
        active_tab: None,
        question: "Pick".to_owned(),
        options: vec![
            RawQuestionOption {
                number: 1,
                label: "A".to_owned(),
                description: String::new(),
                is_checked: false,
            },
            RawQuestionOption {
                number: 2,
                label: "B".to_owned(),
                description: String::new(),
                is_checked: false,
            },
        ],
        other_option_number,
        submit_option_number: None,
        is_multi_select: false,
        cursor_number: Some(1),
        review: None,
    })
}

#[test]
fn reviewer_cases_refuse_free_text_on_review_fallback_and_digit_above_nine() {
    let submit = ComposerAction::Submit {
        text: "no, use DuckDB".to_owned(),
        attachments: Vec::new(),
    };

    // Case 1a: Review your answers card (other_option_number == None).
    let review_form = QuestionCardForm::from_raw(&raw_review_question());
    assert_eq!(
        plan_composer_action(
            &submit,
            AgentKind::Claude,
            PanelAgentState::QuestionOpen(review_form),
            true
        ),
        ComposerWriteOutcome::Refused(ComposerError::QuestionRequiresChoice)
    );

    // Case 1b: Fallback question card.
    let fallback_form = QuestionCardForm::from_question(&fallback_question());
    assert_eq!(fallback_form, QuestionCardForm::Fallback);
    assert_eq!(
        plan_composer_action(
            &submit,
            AgentKind::Claude,
            PanelAgentState::QuestionOpen(fallback_form),
            true
        ),
        ComposerWriteOutcome::Refused(ComposerError::QuestionRequiresChoice)
    );

    // Case 2: "Type something" digit would be 10 (> 9).
    let nine_options_form = QuestionCardForm::from_question(&single_select_question(9, true, 1));
    assert_eq!(
        nine_options_form,
        QuestionCardForm::SingleSelect {
            option_count: 9,
            free_text_option: Some(10),
            tab_count: 1,
            active_tab: None,
            has_cursor: true,
        }
    );
    assert_eq!(
        plan_composer_action(
            &submit,
            AgentKind::Claude,
            PanelAgentState::QuestionOpen(nine_options_form),
            true,
        ),
        ComposerWriteOutcome::Refused(ComposerError::QuestionRequiresChoice)
    );

    // Non-sequential reader other_option_number (e.g. 5 for 2 options) uses 5 directly.
    let custom_form = QuestionCardForm::from_raw(&raw_custom_other_question(Some(5)));
    let plan = plan_panel_submit("Use DuckDB", &[], PanelAgentState::QuestionOpen(custom_form), true)
        .expect("digit 5 is reachable");
    assert_eq!(plan.initial, b"5\x1b[200~Use DuckDB\x1b[201~");
}

#[test]
fn free_text_question_prefixes_type_something_option_digit() {
    let form = QuestionCardForm::from_question(&single_select_question(2, true, 2));
    let plan = plan_panel_submit("Use DuckDB instead", &[], PanelAgentState::QuestionOpen(form), true)
        .expect("free text plan");
    assert_eq!(plan.initial, b"3\x1b[200~Use DuckDB instead\x1b[201~");
    assert_eq!(
        plan.follow_up,
        Some(DelayedWrite {
            delay: PROMPT_SUBMIT_ENTER_DELAY,
            bytes: b"\r".to_vec(),
        })
    );
}

#[test]
fn question_card_planners_cover_single_multi_review_and_tabs() {
    let single = QuestionCardForm::from_question(&single_select_question(2, true, 2));
    assert_eq!(
        plan_question_option_bytes(single, 0).map(|p| p.initial),
        Some(b"1".to_vec())
    );
    assert_eq!(
        plan_question_option_bytes(single, 1).map(|p| p.initial),
        Some(b"2".to_vec())
    );
    assert_eq!(plan_question_option_bytes(single, 2), None);
    assert_eq!(plan_question_submit_bytes(single), None);
    assert_eq!(plan_question_skip_bytes(single), None);

    let multi_single_tab = QuestionCardForm::from_question(&multi_select_question(2, true, 1));
    assert_eq!(
        plan_question_option_bytes(multi_single_tab, 1).map(|p| p.initial),
        Some(b"2".to_vec())
    );
    assert_eq!(
        plan_question_submit_bytes(multi_single_tab).map(|p| p.initial),
        Some(b"\r".to_vec())
    );
    assert_eq!(
        plan_question_skip_bytes(multi_single_tab).map(|p| p.initial),
        Some(b"\x1b".to_vec())
    );

    let multi_two_tabs = QuestionCardForm::from_question(&multi_select_question(2, true, 2));
    assert_eq!(
        plan_question_skip_bytes(multi_two_tabs).map(|p| p.initial),
        Some(b"\t".to_vec())
    );

    let review = QuestionCardForm::from_question(&review_question(1));
    assert_eq!(
        plan_question_option_bytes(review, 0).map(|p| p.initial),
        Some(b"1".to_vec())
    );
    assert_eq!(
        plan_question_option_bytes(review, 1).map(|p| p.initial),
        Some(b"2".to_vec())
    );
    assert_eq!(plan_question_submit_bytes(review), None);
    assert_eq!(plan_question_skip_bytes(review), None);

    let fallback = QuestionCardForm::Fallback;
    assert_eq!(plan_question_option_bytes(fallback, 0), None);
    assert_eq!(plan_question_submit_bytes(fallback), None);
    assert_eq!(plan_question_skip_bytes(fallback), None);
}

#[test]
fn interrupt_bytes_match_agent_kind_and_state() {
    let q_state = PanelAgentState::QuestionOpen(QuestionCardForm::SingleSelect {
        option_count: 2,
        free_text_option: Some(3),
        tab_count: 1,
        active_tab: None,
        has_cursor: true,
    });
    for kind in [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::OpenCode,
        AgentKind::Agy,
        AgentKind::KiloCode,
        AgentKind::Pi,
    ] {
        assert_eq!(interrupt_bytes_for_agent(kind, PanelAgentState::Working), b"\x1b");
        assert_eq!(interrupt_bytes_for_agent(kind, q_state), b"\x1b");
        assert_eq!(interrupt_bytes_for_agent(kind, PanelAgentState::Exited), b"");
        assert_eq!(interrupt_bytes_for_agent(kind, PanelAgentState::AlternateScreen), b"");
        assert_eq!(
            interrupt_bytes_for_agent(kind, PanelAgentState::WaitingForInput),
            b"\x03"
        );
    }
    assert_eq!(
        interrupt_bytes_for_agent(AgentKind::Grok, PanelAgentState::Working),
        b"\x03"
    );
    assert_eq!(interrupt_bytes_for_agent(AgentKind::Grok, q_state), b"\x03");
}

#[test]
fn delayed_terminal_writes_expose_only_the_original_prompt_in_the_right_panel() {
    let mut queue = DelayedTerminalWrites::new();
    let t0 = Instant::now();
    for (number, state) in [
        (1, PanelAgentState::WaitingForInput),
        (2, PanelAgentState::QuestionOpen(QuestionCardForm::Queued)),
        (3, PanelAgentState::QuestionOpen(QuestionCardForm::Fallback)),
    ] {
        let draft = horizon_conversation::ComposerDraft {
            text: format!("Ferry {number}"),
            ..Default::default()
        };
        let follow_up = draft.validate_submit().expect("prompt").follow_up.expect("Enter");
        queue.schedule_submit_with_draft(PanelId(number), state, t0, follow_up, Some(draft));
    }
    assert_eq!(queue.sending_draft(PanelId(1)).expect("first").text, "Ferry 1");
    assert_eq!(queue.sending_draft(PanelId(2)).expect("second").text, "Ferry 2");
    assert!(queue.sending_draft(PanelId(3)).is_none());
    assert!(queue.sending_draft(PanelId(4)).is_none());
    queue.cancel_panel(PanelId(2));
    assert!(queue.sending_draft(PanelId(2)).is_none());
    assert_eq!(queue.poll_due(t0 + PROMPT_SUBMIT_ENTER_DELAY).len(), 2);
    assert!(queue.sending_draft(PanelId(1)).is_none());
}

#[test]
fn delayed_terminal_writes_fire_in_order_and_cancel_on_close() {
    let mut queue = DelayedTerminalWrites::new();
    let t0 = Instant::now();
    assert!(queue.is_empty());
    assert_eq!(queue.next_due_delay(t0), None);

    queue.schedule(
        PanelId(1),
        PanelAgentState::WaitingForInput,
        t0,
        DelayedWrite {
            delay: PROMPT_SUBMIT_ENTER_DELAY,
            bytes: b"\r".to_vec(),
        },
    );
    queue.schedule(
        PanelId(2),
        PanelAgentState::WaitingForInput,
        t0,
        DelayedWrite {
            delay: PROMPT_SUBMIT_ENTER_DELAY,
            bytes: b"\r".to_vec(),
        },
    );

    assert_eq!(queue.next_due_delay(t0), Some(PROMPT_SUBMIT_ENTER_DELAY));
    assert!(queue.poll_due(t0 + Duration::from_millis(100)).is_empty());

    // Closing panel 2 cancels its pending Enter.
    queue.cancel_panel(PanelId(2));

    let due = queue.poll_due(t0 + PROMPT_SUBMIT_ENTER_DELAY);
    assert_eq!(
        due,
        vec![DueDelayedWrite {
            panel_id: PanelId(1),
            expected_states: ExpectedPanelStates::WaitingForInput,
            bytes: b"\r".to_vec(),
            restore_draft: None,
        }]
    );
    assert!(queue.is_empty());
    assert_eq!(queue.next_due_delay(t0 + PROMPT_SUBMIT_ENTER_DELAY), None);
}

fn test_single_card(option_count: usize, free_text_option: Option<usize>, tab_count: usize) -> PanelAgentState {
    PanelAgentState::QuestionOpen(QuestionCardForm::SingleSelect {
        option_count,
        free_text_option,
        tab_count,
        active_tab: None,
        has_cursor: true,
    })
}

fn test_multi_card(option_count: usize, free_text_option: Option<usize>, tab_count: usize) -> PanelAgentState {
    PanelAgentState::QuestionOpen(QuestionCardForm::MultiSelect {
        submit_steps: None,
        option_count,
        free_text_option,
        tab_count,
        active_tab: None,
        has_cursor: true,
    })
}

fn test_review_card(option_count: usize, tab_count: usize) -> PanelAgentState {
    PanelAgentState::QuestionOpen(QuestionCardForm::Review {
        option_count,
        tab_count,
        active_tab: None,
        has_cursor: true,
    })
}

#[test]
fn delayed_submit_write_revalidates_state_at_fire_time() {
    // Same free-text state -> Write.
    assert_eq!(
        validate_delayed_submit_write(
            PanelAgentState::WaitingForInput,
            PanelAgentState::WaitingForInput,
            b"\r".to_vec()
        ),
        DelayedWriteDecision::Write(b"\r".to_vec())
    );

    // State transitions between paste and Enter -> Dropped with exact reason.
    let cases = [
        (
            PanelAgentState::WaitingForInput,
            test_review_card(2, 1),
            ComposerError::SubmitStateChanged,
        ),
        (
            PanelAgentState::WaitingForInput,
            test_single_card(2, Some(3), 1),
            ComposerError::SubmitStateChanged,
        ),
        (
            PanelAgentState::WaitingForInput,
            PanelAgentState::Exited,
            ComposerError::AgentExited,
        ),
        (
            PanelAgentState::WaitingForInput,
            PanelAgentState::AlternateScreen,
            ComposerError::AlternateScreenActive,
        ),
        (
            PanelAgentState::WaitingForInput,
            PanelAgentState::Working,
            ComposerError::AgentBusy,
        ),
    ];
    for (expected, current, err) in cases {
        assert_eq!(
            validate_delayed_submit_write(expected, current, b"\r".to_vec()),
            DelayedWriteDecision::Dropped { reason: err }
        );
    }

    // Free-text card still open (initial form or transitional Fallback while
    // typed text replaces "Type something.") -> Write; changed to Review,
    // different card, WaitingForInput, Working, Exited, or AltScreen -> Dropped.
    let ft_card = test_single_card(2, Some(3), 1);
    assert_eq!(
        validate_delayed_submit_write(ft_card, ft_card, b"\r".to_vec()),
        DelayedWriteDecision::Write(b"\r".to_vec())
    );
    assert_eq!(
        validate_delayed_submit_write(
            ft_card,
            PanelAgentState::QuestionOpen(QuestionCardForm::Fallback),
            b"\r".to_vec()
        ),
        DelayedWriteDecision::Write(b"\r".to_vec())
    );
    assert_eq!(
        validate_delayed_submit_write(ft_card, test_review_card(2, 1), b"\r".to_vec()),
        DelayedWriteDecision::Dropped {
            reason: ComposerError::SubmitStateChanged,
        }
    );
    assert_eq!(
        validate_delayed_submit_write(ft_card, PanelAgentState::WaitingForInput, b"\r".to_vec()),
        DelayedWriteDecision::Dropped {
            reason: ComposerError::SubmitStateChanged,
        }
    );
    assert_eq!(
        validate_delayed_submit_write(ft_card, test_single_card(4, Some(5), 1), b"\r".to_vec()),
        DelayedWriteDecision::Dropped {
            reason: ComposerError::SubmitStateChanged,
        }
    );
}

/// Property test over 4,096 deterministic randomized (`agent_kind`, state, `card_form`, draft,
/// attachments, `bracketed_paste`) combinations: a Submit plan NEVER contains a bare Enter
/// (`\r`) unless `state.accepts_free_text()` is true, and when it is true, `\r` appears
/// ONLY as the delayed follow-up write and never inside the initial paste bytes.
#[test]
fn property_submit_never_emits_bare_enter_unless_state_accepts_free_text() {
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }
        fn range(&mut self, upper: usize) -> usize {
            usize::try_from(self.next() % u64::try_from(upper).unwrap_or(1)).unwrap_or(0)
        }
    }

    const KINDS: [AgentKind; 7] = [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::OpenCode,
        AgentKind::Agy,
        AgentKind::KiloCode,
        AgentKind::Pi,
        AgentKind::Grok,
    ];
    const DRAFTS: [&str; 8] = [
        "",
        "   ",
        "Check the tide table",
        "Line 1\nLine 2",
        "malicious\r\n\x1b[201~\x03payload",
        "\r",
        "\x1b\x07\x00",
        "日本語 draft\twith tabs",
    ];

    let mut rng = Rng(0x5EED_C0DE_2026_1208);

    for _ in 0..4096 {
        let kind = KINDS[rng.range(KINDS.len())];
        let bracketed_paste = rng.range(2) == 1;
        let opt_count = rng.range(15);
        let tab_count = rng.range(5);
        let free_text_opt = match rng.range(4) {
            0 => None,
            1 => Some(0),
            2 => Some(rng.range(9) + 1),
            _ => Some(10 + rng.range(5)),
        };
        let state = match rng.range(8) {
            0 => PanelAgentState::WaitingForInput,
            1 => PanelAgentState::Working,
            2 => PanelAgentState::Exited,
            3 => PanelAgentState::AlternateScreen,
            4 => test_single_card(opt_count, free_text_opt, tab_count),
            5 => test_multi_card(opt_count, free_text_opt, tab_count),
            6 => test_review_card(opt_count, tab_count),
            _ => PanelAgentState::QuestionOpen(QuestionCardForm::Fallback),
        };
        let draft = DRAFTS[rng.range(DRAFTS.len())].to_owned();
        let attachments = if rng.range(3) == 0 {
            vec![AssetRef::new("/home/demo/report.png")]
        } else {
            Vec::new()
        };

        let outcome = plan_composer_action(
            &ComposerAction::Submit {
                text: draft,
                attachments,
            },
            kind,
            state,
            bracketed_paste,
        );

        if !state.accepts_free_text() {
            assert!(
                matches!(outcome, ComposerWriteOutcome::Refused(_)),
                "non-free-text state {state:?} must refuse Submit, got {outcome:?}"
            );
        } else if let ComposerWriteOutcome::Write(plan) = outcome {
            assert!(
                !plan.initial.contains(&b'\r'),
                "initial submit bytes must never contain bare CR: {:?}",
                plan.initial
            );
            assert_eq!(
                plan.follow_up.as_ref().map(|f| f.bytes.as_slice()),
                Some(&b"\r"[..]),
                "free-text submit must schedule CR only as delayed follow-up"
            );
        }
    }
}
