//! A prompt that the reader does not recognize shows in the fallback card
//! only. Its lines are not agent text too.

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, PermissionPrompt, PermissionPromptKind};

fn build_from_screen(kind: AgentKind, screen: &str) -> ConversationDocument {
    let lines: Vec<&str> = screen.split('\n').collect();
    let doc = build(kind, &TerminalLines::from_raw_lines(0, lines), None);
    assert_eq!(doc.validate(), Ok(()), "built document must satisfy DocumentLimits");
    doc
}

fn agent_text(doc: &ConversationDocument) -> String {
    doc.blocks
        .iter()
        .filter(|block| matches!(block.body, BlockBody::Agent(_)))
        .map(|block| format!("{:?}", block.body))
        .collect::<Vec<_>>()
        .join("\n")
}

fn card_text(doc: &ConversationDocument) -> &str {
    let prompt = doc.permission_prompt.as_ref().expect("fallback card");
    assert_eq!(prompt.kind, PermissionPromptKind::Unknown);
    &prompt.code.as_ref().expect("card lines").text
}

const CODEX_QUESTION: &str = "\
› Plan a label for notes.txt.

• I will ask for the label now.

  Question 1/1 (1 unanswered)
  Sand or Rock?

  › 1. Sand (Recommended)  Use a softer, lighter label.
    2. Rock                Use a harder, sturdier label.
    3. None of the above   Optionally, add details in notes (tab)

  tab to add notes | enter to submit answer | esc to interrupt";

#[test]
fn codex_question_shows_in_the_fallback_card_and_not_in_the_reply() {
    let doc = build_from_screen(AgentKind::Codex, CODEX_QUESTION);
    assert!(doc.has_conversation_form);
    let card = card_text(&doc);
    for part in [
        "Question 1/1 (1 unanswered)",
        "Sand or Rock?",
        "2. Rock",
        "esc to interrupt",
    ] {
        assert!(card.contains(part), "the card keeps {part:?}: {card:?}");
    }
    let reply = agent_text(&doc);
    assert!(reply.contains("I will ask for the label now."), "{reply}");
    for part in ["unanswered", "Sand", "Rock", "interrupt", "add notes"] {
        assert!(
            !reply.contains(part),
            "{part:?} is in the card and in the reply: {reply}"
        );
    }
}

const TWO_QUESTIONS_NARROW: &str = "\
› Plan labels for notes.txt and todo.txt.

• I will ask both label choices together.

  Question 2/2 (1 unanswered)
  Which label for todo.txt?

  › 1. Moss               A calm label that
                          feels gentle.
    2. Fern               A fresh label that
                          feels lively.
    3. None of the above  Optionally, add details
                          in notes (tab)

  option 1/3 | tab to add notes
  enter to submit all
  ←/→ to navigate questions
  esc to interrupt";

#[test]
fn narrow_form_with_a_wrapped_footer_shows_once() {
    let doc = build_from_screen(AgentKind::Codex, TWO_QUESTIONS_NARROW);
    let card = card_text(&doc);
    for part in ["Question 2/2 (1 unanswered)", "2. Fern", "enter to submit all"] {
        assert!(card.contains(part), "the card keeps {part:?}: {card:?}");
    }
    let reply = agent_text(&doc);
    assert!(reply.contains("I will ask both label choices together."), "{reply}");
    for part in ["unanswered", "Moss", "Fern", "navigate", "interrupt"] {
        assert!(
            !reply.contains(part),
            "{part:?} is in the card and in the reply: {reply}"
        );
    }
}

#[test]
fn form_with_the_notes_field_open_shows_once() {
    let screen = "\
› Plan a label for notes.txt.

• I will ask for the label now.

  Question 1/1 (1 unanswered)
  Sand or Rock?

  › 1. Sand               Use Sand as the label.
    2. Rock               Use Rock as the label.
    3. None of the above  Optionally, add details in notes (tab)

  ────────────────────────────────────────────────────────────
  › Add notes
  ────────────────────────────────────────────────────────────

  tab or esc to clear notes | enter to submit answer";
    let doc = build_from_screen(AgentKind::Codex, screen);
    assert!(card_text(&doc).contains("Question 1/1 (1 unanswered)"));
    let reply = agent_text(&doc);
    assert!(reply.contains("I will ask for the label now."), "{reply}");
    for part in ["unanswered", "Sand", "Rock", "Add notes"] {
        assert!(
            !reply.contains(part),
            "{part:?} is in the card and in the reply: {reply}"
        );
    }
}

#[test]
fn guessed_prompt_keeps_its_lines_in_the_reply() {
    let screen = "\
› Run the deploy script.

• Waiting for approval.

  Proceed with deployment? [y/N]";
    let doc = build_from_screen(AgentKind::Codex, screen);
    assert!(card_text(&doc).contains("Proceed with deployment? [y/N]"));
    let reply = agent_text(&doc);
    assert!(reply.contains("Waiting for approval."), "{reply}");
    assert!(reply.contains("Proceed with deployment"), "{reply}");
}

#[test]
fn header_in_a_reply_without_the_submit_hint_is_no_proof() {
    let screen = "\
› Show the header of a question form.

• The form starts with this line:

  Question 1/1 (1 unanswered)

  Continue? [y/N]";
    let doc = build_from_screen(AgentKind::Codex, screen);
    assert!(card_text(&doc).contains("Continue? [y/N]"));
    let reply = agent_text(&doc);
    assert!(reply.contains("Question 1/1 (1 unanswered)"), "{reply}");
}

#[test]
fn form_with_no_text_above_it_keeps_the_earlier_document() {
    let screen = "\
  Question 1/1 (1 unanswered)
  Sand or Rock?

  › 1. Sand (Recommended)  Use a softer, lighter label.
    2. Rock                Use a harder, sturdier label.

  tab to add notes | enter to submit answer | esc to interrupt";
    let doc = build_from_screen(AgentKind::Codex, screen);
    assert!(!doc.has_conversation_form, "a prompt alone is not a conversation");
    assert!(doc.permission_prompt.is_none());
}

#[test]
fn older_header_and_hint_are_no_proof_for_a_later_guessed_prompt() {
    let screen = "\
› Explain the Codex question form.

• The form starts with this line:

  Question 1/1 (1 unanswered)

  The footer says enter to submit answer.

› Run the deploy script.

• Waiting for approval of the deploy.

  Proceed with deployment? [y/N]";
    let doc = build_from_screen(AgentKind::Codex, screen);
    let reply = agent_text(&doc);
    for part in [
        "The form starts with this line:",
        "Question 1/1 (1 unanswered)",
        "The footer says enter to submit answer.",
        "Waiting for approval of the deploy.",
    ] {
        assert!(reply.contains(part), "the reply keeps {part:?}: {reply}");
    }
    assert!(format!("{:?}", doc.blocks).contains("Run the deploy script."));
}

#[test]
fn header_and_hint_above_a_guessed_prompt_in_one_reply_are_no_proof() {
    let screen = "\
› Explain the Codex question form, then deploy.

• The form starts with this line:

  Question 1/1 (1 unanswered)

  The footer says enter to submit answer.

  Proceed with deployment? [y/N]";
    let doc = build_from_screen(AgentKind::Codex, screen);
    let reply = agent_text(&doc);
    for part in ["Question 1/1 (1 unanswered)", "The footer says enter to submit answer."] {
        assert!(reply.contains(part), "the reply keeps {part:?}: {reply}");
    }
}

#[test]
fn blank_lines_below_the_form_keep_the_proof() {
    let screen = format!("{CODEX_QUESTION}\n\n\n");
    let doc = build_from_screen(AgentKind::Codex, &screen);
    let reply = agent_text(&doc);
    assert!(reply.contains("I will ask for the label now."), "{reply}");
    assert!(!reply.contains("unanswered"), "{reply}");
}

const OPEN_QUEUE: &str = "\
› Help choose a badge.

• I have two questions.

? Which color?

  • Blue
  • Gold

? Which shape?

  • Moon
  • Sun

• Working (12s • esc to interrupt)

• Queued follow-up inputs

  1 of 2
  Which color?

  › 1. Blue
    2. Gold
    3. Other

  enter submit   ^] skip   shift+→ main prompt   shift+← next question";

#[test]
fn opened_queue_stays_in_the_fallback_card_at_each_position() {
    let second = OPEN_QUEUE
        .replace("  1 of 2\n  Which color?", "  2 of 2\n  Which shape?")
        .replace("  › 1. Blue\n    2. Gold", "    1. Moon\n  › 2. Sun");
    for (screen, position, choice) in [
        (OPEN_QUEUE.to_owned(), "1 of 2", "2. Gold"),
        (
            OPEN_QUEUE.replace("• Working", "◦ Checking names   "),
            "1 of 2",
            "2. Gold",
        ),
        (second, "2 of 2", "2. Sun"),
    ] {
        let doc = build_from_screen(AgentKind::Codex, &screen);
        let prompt = doc.permission_prompt.as_ref().expect("fallback");
        assert_eq!(prompt.title, "Question in Terminal");
        assert_eq!(prompt.options, []);
        assert_eq!(prompt.default_option, None);
        for part in [position, choice, "enter submit"] {
            assert!(card_text(&doc).contains(part), "{doc:?}");
        }
        let expected = build_from_screen(AgentKind::Codex, OPEN_QUEUE.split("\n\n? ").next().expect("reply"));
        assert_eq!(doc.blocks, expected.blocks, "{doc:?}");
    }
}

#[test]
fn opened_queue_after_a_tool_summary_keeps_the_summary_without_the_activity() {
    let before = "• I have two questions.\n\n\x1b[2m    ▸ 3 tool calls · Ran ls\x1b[0m";
    let rest = OPEN_QUEUE.split_once("• Working").expect("waiting activity").1;
    let screen = format!("{before}\n\n• Checking labels{rest}").replace("esc to", "\x1b[1mesc\x1b[0m to");
    let doc = build_from_screen(AgentKind::Codex, &screen);
    assert_eq!(doc.blocks, build_from_screen(AgentKind::Codex, before).blocks);
    assert!(card_text(&doc).contains("Which color?"));
    let plain = build_from_screen(AgentKind::Codex, &screen.replace("\x1b[1mesc", "esc"));
    assert!(agent_text(&plain).contains("Checking labels"));
}

#[test]
fn an_incomplete_or_quoted_queue_is_not_proof_of_a_live_form() {
    for (from, to) in [
        ("1 of 2", "0 of 2"),
        ("1 of 2", "3 of 2"),
        ("1 of 2", "01 of 2"),
        ("1 of 2", "1 of two"),
        ("Queued follow-up inputs", "Queued messages"),
        ("enter submit", "enter to continue"),
        ("enter submit", "a note about enter submit"),
        ("  › 1.", "    1."),
        ("    2. Gold", "    3. Gold"),
        ("    3. Other", "    3. Other\n\nDifferent text"),
        ("• I have two questions.", "• ```text"),
        ("next question", "next question\n\n  Proceed? [y/N]"),
    ] {
        let doc = build_from_screen(AgentKind::Codex, &OPEN_QUEUE.replace(from, to));
        assert!(agent_text(&doc).contains("Which shape?"), "{from:?} → {to:?}: {doc:?}");
        assert!(agent_text(&doc).contains("Queued"), "{from:?} → {to:?}: {doc:?}");
        if let Some(prompt) = &doc.permission_prompt {
            assert_ne!(prompt.title, "Question in Terminal");
        }
    }
}

#[test]
fn the_open_form_keeps_a_submitted_answer_and_does_not_consume_a_later_reply() {
    let rows = OPEN_QUEUE
        .replace("• Working", "  ↳ Re: Pick a material.\n\n  Paper\n\n• Working")
        .replace("Which color?", "Which color should we\n  put on the front?");
    let expected = build_from_screen(AgentKind::Codex, &rows);
    let agent = agent_text(&expected);
    assert!(format!("{:?}", expected.blocks).contains("Paper"));
    assert!(
        !agent.contains("Queued follow-up inputs") && !agent.contains("enter submit"),
        "{expected:?}"
    );
    assert!(card_text(&expected).contains("put on the front?"));
    let later = build_from_screen(
        AgentKind::Codex,
        &format!("{rows}\n\n› Ready.\n\n• A separate message."),
    );
    assert!(agent_text(&later).contains("A separate message."), "{later:?}");
}

#[test]
fn only_the_complete_counter_and_controls_can_end_a_reply() {
    for (from, to) in [
        ("   shift+← next question", ""),
        ("   shift+→ main prompt   shift+← next question", ""),
        ("1 of 2", "1 of 65"),
        ("1 of 2", "2 of 1"),
        ("    3. Other", "  › 3. Other"),
        ("  › 1. Blue", "  › 01. Blue"),
        ("  Which color?\n\n  ›", "  \n\n  ›"),
        ("Which color?\n\n  ›", "Which color?\n› Additional reply.\n\n  ›"),
        ("next question", "next question\n\n  A different message."),
    ] {
        let doc = build_from_screen(AgentKind::Codex, &OPEN_QUEUE.replace(from, to));
        assert!(agent_text(&doc).contains("Which shape?"), "{from:?} → {to:?}: {doc:?}");
    }
}

#[test]
fn line_wrapping_and_blank_rows_preserve_the_preview_match() {
    let rows = OPEN_QUEUE
        .replace("? Which color?", "? Which color should we put on the front?")
        .replace("  Which color?", "  Which color should we\n  put on the front?");
    let doc = build_from_screen(AgentKind::Codex, &format!("{rows}\n\n\n"));
    let expected = build_from_screen(AgentKind::Codex, OPEN_QUEUE.split("\n\n? ").next().expect("reply"));
    assert_eq!(doc.blocks, expected.blocks);
    assert!(card_text(&doc).contains("put on the front?"));
}

#[test]
fn a_mismatched_form_cannot_hide_a_different_preview() {
    let screen = OPEN_QUEUE.replace("? Which color?", "? A separate earlier question?");
    let doc = build_from_screen(AgentKind::Codex, &screen);
    assert!(agent_text(&doc).contains("A separate earlier question?"));
    assert!(card_text(&doc).contains("Which color?"));
}

#[test]
fn opening_switching_and_closing_a_queue_matches_a_full_read() {
    let mut incremental = horizon_conversation::IncrementalDocumentBuilder::new(AgentKind::Codex);
    let history = "› Hello\n\n• Welcome.\n\n".repeat(42);
    let mut prev = None;
    for screen in [
        OPEN_QUEUE.replace("enter submit", ""),
        OPEN_QUEUE.to_owned(),
        OPEN_QUEUE.replace("  › 1. Blue\n    2. Gold", "    1. Blue\n  › 2. Gold"),
        OPEN_QUEUE
            .replace("  1 of 2\n  Which color?", "  2 of 2\n  Which shape?")
            .replace("  › 1. Blue\n    2. Gold", "    1. Moon\n  › 2. Sun"),
        "› Help choose a badge.\n\n• Done.".to_owned(),
    ] {
        let s = format!("{history}{screen}");
        let lines = TerminalLines::from_raw_lines(107, s.lines());
        let doc = build(AgentKind::Codex, &lines, prev.as_ref());
        assert_eq!(incremental.build(&lines), &doc);
        prev = Some(doc);
    }
}

/// A real Codex 0.178 screen after Shift+Left opened a single waiting question.
const OPEN_ONE: &str = include_str!("fixtures/codex-queue-opened-one.txt");
const FORM_QUESTION: &str = "  \x1b[38;2;99;168;248mWhich fruit?";

#[test]
fn an_opened_single_question_stays_in_the_fallback_card() {
    let doc = build_from_screen(AgentKind::Codex, OPEN_ONE);
    let prompt = doc.permission_prompt.as_ref().expect("fallback");
    assert_eq!(prompt.title, "Question in Terminal");
    assert!(prompt.is_terminal_question());
    for part in ["Which fruit?", "1. Apple", "3. Other", "enter submit"] {
        assert!(card_text(&doc).contains(part), "{doc:?}");
    }
    let is_compaction =
        |body: &BlockBody| matches!(body, BlockBody::Divider(label) if label == "Conversation compacted");
    assert!(doc.blocks.iter().any(|block| is_compaction(&block.body)), "{doc:?}");
    let reply = agent_text(&doc);
    assert!(doc.status.is_none(), "{doc:?}");
    for part in [
        "Queued follow-up",
        "Which fruit?",
        "enter submit",
        "Working (",
        "background terminal",
    ] {
        assert!(!reply.contains(part), "{part:?} in {reply}");
    }
    // The question text can contain the word "of".
    let of = OPEN_ONE.replace("Which fruit?", "Which of these?");
    let doc = build_from_screen(AgentKind::Codex, &of);
    assert!(
        doc.permission_prompt
            .as_ref()
            .is_some_and(PermissionPrompt::is_terminal_question)
    );
    assert!(!agent_text(&doc).contains("Which of these?"), "{doc:?}");
}

#[test]
fn an_opened_single_question_needs_its_own_layout() {
    let full_footer = "main prompt\x1b[0m   \x1b[1mshift+←\x1b[0m next question";
    for (from, to) in [
        ("main prompt", full_footer),
        ("main prompt", "main prompt   later"),
        ("Queued follow-up inputs\n\n\n", "Queued follow-up inputs\n\n"),
        ("Queued follow-up inputs\n\n\n", "Queued follow-up inputs\n\n\n\n"),
        ("Queued follow-up inputs", "Queued messages"),
        (FORM_QUESTION, "  1 of 1"),
        ("    2. Pear", "    4. Pear"),
    ] {
        assert!(OPEN_ONE.contains(from), "{from:?}");
        let doc = build_from_screen(AgentKind::Codex, &OPEN_ONE.replacen(from, to, 1));
        assert!(
            doc.permission_prompt.as_ref().is_none_or(|p| !p.is_terminal_question()),
            "{from:?} → {to:?}: {doc:?}"
        );
    }
}
