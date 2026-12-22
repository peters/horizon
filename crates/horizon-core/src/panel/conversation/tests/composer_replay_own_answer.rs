//! Replay of a person's own answer to a Claude Code question through the real
//! reader, state derivation and checked write machine.

use horizon_conversation::{AgentKind, QuestionCardForm, QuestionFocus};

use super::composer_replay::{parse_screen, replay_submit, sample_draft, state_from_screen};
use crate::panel::conversation::composer::PanelAgentState;

/// The screens of Claude Code 2.1.346 before and after a person types an own
/// answer into the free-text row of a question, with synthetic content. The
/// program moves the cursor to that row, shows the typed text in place of the
/// label and changes the footer from "enter to select" to "enter to submit".
const CLAUDE_ASK_OPEN: &str = "\
❯ Ask me one question about the color.

────────────────────────────────────────────────────────────
  Ask · Color

  Red or Green?
  ❯ 1. Red
       Choose red
    2. Green
       Choose green
    3. Type something else

  ↑/↓ to navigate · enter to select · esc to cancel";

const CLAUDE_ASK_OWN_ANSWER_TYPED: &str = "\
❯ Ask me one question about the color.

────────────────────────────────────────────────────────────
  Ask · Color

  Red or Green?
    1. Red
       Choose red
    2. Green
       Choose green
  ❯ 3. Blue

  ↑/↓ to navigate · enter to submit · ctrl+g to edit in Vim · esc to cancel";

#[test]
fn claude_own_answer_in_the_edit_row_stays_a_question_and_gets_its_enter() {
    let initial_state = state_from_screen(AgentKind::Claude, CLAUDE_ASK_OPEN);
    assert_eq!(
        initial_state,
        PanelAgentState::QuestionOpen(QuestionCardForm::SingleSelect {
            option_count: 2,
            free_text_option: Some(3),
            tab_count: 0,
            active_tab: None,
            has_cursor: true,
            focus: QuestionFocus::Choice,
        })
    );

    let typed_doc = parse_screen(AgentKind::Claude, CLAUDE_ASK_OWN_ANSWER_TYPED);
    assert_eq!(
        typed_doc.permission_prompt, None,
        "an own answer in the edit row of a question is not a confirmation"
    );
    let typed_state = state_from_screen(AgentKind::Claude, CLAUDE_ASK_OWN_ANSWER_TYPED);
    assert_eq!(typed_state, PanelAgentState::QuestionOpen(QuestionCardForm::Fallback));

    let (written, draft, err) = replay_submit(
        AgentKind::Claude,
        initial_state,
        typed_state,
        sample_draft("Blue", false),
        true,
    );
    assert_eq!(
        written,
        vec![b"3\x1b[200~Blue\x1b[201~".to_vec(), b"\r".to_vec()],
        "the own answer must get its Enter"
    );
    assert!(draft.is_empty(), "the draft must clear after the Enter");
    assert_eq!(err, None);
}
