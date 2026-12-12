//! A prompt that the reader does not recognize shows in the fallback card
//! only. Its lines are not agent text too.

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, PermissionPromptKind};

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
