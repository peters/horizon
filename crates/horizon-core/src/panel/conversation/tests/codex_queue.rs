//! Replay the Codex PTY updates through the terminal and the conversation reader.

use horizon_conversation::{
    AgentInputField, AgentKind, BlockBody, ComposerAction, ComposerError, QuestionCardForm, TerminalWritePlan, document,
};
use horizon_sync_protocol::{conversation_block_from_model, conversation_block_into_model};

use super::composer_table::DECISION_TABLE;
use super::{ConversationScrollTracker, conversation_fixtures_root, extract_terminal_lines, make_mirror_terminal};
use crate::panel::conversation::composer::{
    ComposerWriteOutcome, ExpectedPanelStates, PanelAgentState, plan_composer_action, plan_composer_action_with_gate,
    validate_remote_raw_bytes_with_input_field,
};

#[test]
fn codex_queue_replays_the_recorded_wait_tick_expiry_and_open_form() {
    let recording =
        std::fs::read_to_string(conversation_fixtures_root().join("codex-queued.pty")).expect("recorded Codex output");
    let mut frames = recording.split_inclusive("\x1b[?2026l");
    let terminal = make_mirror_terminal(30, 120, 4096);
    let mut tracker = ConversationScrollTracker::default();
    let mut previous = None;
    for remaining in [Some("20s remaining"), Some("19s remaining"), None] {
        terminal.feed_test_bytes(frames.next().expect("waiting frame").as_bytes());
        let lines = extract_terminal_lines(&terminal, &mut tracker);
        let doc = document::build(AgentKind::Codex, &lines, previous.as_ref());
        assert_eq!(doc.blocks.len(), 2, "{doc:?}");
        assert!(matches!(doc.blocks[0].body, BlockBody::Agent(_)));
        let reply = format!("{:?}", doc.blocks[0].body);
        assert!(reply.contains("suggesting a badge"));
        for removed in ["Which", "Blue", "Working", "Queued", "to answer"] {
            assert!(!reply.contains(removed), "{reply}");
        }
        let block = &doc.blocks[1];
        let BlockBody::Question(card) = &block.body else {
            panic!("expected one question card in {doc:?}");
        };
        assert_eq!(card.title, "The agent asks 2 questions");
        assert_eq!(card.prompt.as_deref(), remaining);
        assert_eq!(
            card.tabs.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(),
            ["Which color?", "Which shape?"]
        );
        assert_eq!(card.options, []);
        assert_eq!(QuestionCardForm::from_question(card), QuestionCardForm::Queued);
        assert!(doc.status.is_none() && doc.permission_prompt.is_none());
        assert!(doc.validate().is_ok());
        let wire = conversation_block_from_model(block);
        assert_eq!(conversation_block_into_model(wire).as_ref(), Ok(block));
        previous = Some(doc);
    }
    terminal.feed_test_bytes(frames.next().expect("open form").as_bytes());
    let lines = extract_terminal_lines(&terminal, &mut tracker);
    let opened = document::build(AgentKind::Codex, &lines, previous.as_ref());
    assert!(opened.permission_prompt.is_none(), "{opened:?}");
    let Some(BlockBody::Question(card)) = opened.blocks.last().map(|b| &b.body) else {
        panic!("expected the open form as a question card in {opened:?}");
    };
    assert_eq!(card.title, "Which color?");
    assert_eq!(
        card.prompt.as_deref(),
        Some("Question 1 of 2. For another answer, use Terminal.")
    );
    assert_eq!(
        card.options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(),
        ["Blue", "Gold"]
    );
    assert!(matches!(
        QuestionCardForm::from_question(card),
        QuestionCardForm::SingleSelect {
            option_count: 2,
            free_text_option: None,
            tab_count: 0,
            has_cursor: true,
            ..
        }
    ));
    assert!(opened.validate().is_ok());
    let previous = previous.expect("waiting group");
    assert_eq!(
        opened.blocks[..opened.blocks.len() - 1],
        previous.blocks[..1],
        "{opened:?}"
    );
    assert!(frames.next().is_none());
}

#[test]
fn queued_question_writes_only_the_open_key_and_accepts_plain_messages() {
    let queued = PanelAgentState::QuestionOpen(QuestionCardForm::Queued);
    let open = ComposerAction::OpenQueuedQuestions;
    let expected = ComposerWriteOutcome::Write(TerminalWritePlan {
        initial: b"\x1b[1;2D".to_vec(),
        follow_up: None,
    });
    for &state in DECISION_TABLE.iter().flat_map(|row| row.states) {
        for kind in [
            AgentKind::Codex,
            AgentKind::Claude,
            AgentKind::Agy,
            AgentKind::Grok,
            AgentKind::OpenCode,
            AgentKind::KiloCode,
            AgentKind::Pi,
        ] {
            let plan = plan_composer_action(&open, kind, state, true);
            if state == queued && kind == AgentKind::Codex {
                assert_eq!(plan, expected);
            } else {
                assert_eq!(plan, ComposerWriteOutcome::NoWrite, "{kind:?} / {state:?}");
            }
        }
    }

    let gated = |action, pending, field, clearing| {
        plan_composer_action_with_gate(action, AgentKind::Codex, queued, pending, None, true, field, clearing)
    };
    for (pending, clearing) in [(true, false), (false, true)] {
        assert_eq!(
            gated(&open, pending, &AgentInputField::Empty, clearing),
            ComposerWriteOutcome::NoWrite
        );
    }
    let message = ComposerAction::Submit {
        text: "2 badges".to_owned(),
        attachments: Vec::new(),
    };
    let ComposerWriteOutcome::Write(plan) = gated(&message, false, &AgentInputField::Empty, false) else {
        panic!("main input remains available");
    };
    assert_eq!(plan.initial, b"\x1b[200~2 badges\x1b[201~");
    assert_eq!(plan.follow_up.expect("delayed key").bytes, b"\r");
    let expected = ExpectedPanelStates::for_submit_enter(queued);
    assert!(expected.matches(queued));
    assert!(!expected.matches(PanelAgentState::QuestionOpen(QuestionCardForm::Fallback)));
    assert!(!expected.matches(PanelAgentState::Working));

    let field = AgentInputField::NonEmpty {
        text: "terminal draft".to_owned(),
        line_count: 1,
    };
    assert_eq!(
        gated(&message, false, &field, false),
        ComposerWriteOutcome::Refused(ComposerError::TerminalInputNotEmpty)
    );
    assert_eq!(
        validate_remote_raw_bytes_with_input_field(
            queued,
            crate::RemoteTerminalInputKind::ComposerSubmit,
            &field,
            false
        ),
        Err(ComposerError::TerminalInputNotEmpty)
    );
}
