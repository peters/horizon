//! An open question stays the same prompt while the program says that it waits below a view. Without these words the
//! screen ends the wait, because a question can close without a hook event.

use serde_json::{Value, json};

use super::super::{Attention, AttentionBoard, ScreenEvidence, TerminalStateObservation};
use super::approved_permission::{call, hook, observation, one_request, permission_open, prompt_id, read, round, tick};
use crate::PanelAgentState;
use crate::agent_work::TurnLedger;
use horizon_conversation::QuestionCardForm;

fn question(id: Option<&str>) -> Value {
    let mut fields = json!({"tool_name": "AskUserQuestion", "tool_input": {"questions": []}});
    if let Some(id) = id {
        fields["tool_use_id"] = id.into();
    }
    fields
}

fn ask(ledger: &mut TurnLedger, at: i64, id: &str) {
    call(ledger, at, "PreToolUse", question(Some(id)));
    call(ledger, at + 10, "PermissionRequest", question(None));
}

fn form() -> TerminalStateObservation {
    observation(PanelAgentState::QuestionOpen(QuestionCardForm::Fallback), false)
}

/// The form of one question was on the screen.
fn open_question() -> (AttentionBoard, TurnLedger) {
    let (mut board, mut ledger) = (AttentionBoard::default(), TurnLedger::default());
    hook(&mut ledger, 100, "UserPromptSubmit", None, "");
    ask(&mut ledger, 110, "one");
    board.observe_ledger("p", &ledger, 120);
    tick(&mut board, &ledger, form(), 200);
    assert_eq!(board.state("p"), Attention::NeedsYou);
    (board, ledger)
}

/// What an away device knows of the prompt.
fn prompt(board: &AttentionBoard) -> (Attention, String) {
    (board.state("p"), prompt_id(board))
}

/// What a screen that reads as an idle agent shows: a free input field, and the words that a dialog waits.
type Signs = (bool, bool);

/// The screens that end the wait. A field and the words at one time are not clear, so the words do not count.
const CLOSES: [Signs; 3] = [(false, false), (true, false), (true, true)];

fn idle_screen(board: &mut AttentionBoard, ledger: &TurnLedger, signs: Signs, at: i64) {
    let evidence = ScreenEvidence {
        shows_free_field: signs.0,
        dialog_waits_below_view: signs.1,
        ..read(at, None)
    };
    let seen = observation(PanelAgentState::WaitingForInput, false);
    round(board, ledger, seen, evidence, at);
}

/// A view has no input field.
fn view(board: &mut AttentionBoard, ledger: &TurnLedger, words: bool, at: i64) {
    idle_screen(board, ledger, (false, words), at);
}

fn close(board: &mut AttentionBoard, ledger: &TurnLedger, signs: Signs) {
    for at in [70_000, 70_500] {
        idle_screen(board, ledger, signs, at);
    }
}

#[test]
fn a_view_that_names_the_dialog_keeps_the_question_until_the_screen_says_that_it_closed() {
    for signs in CLOSES {
        let (mut board, ledger) = open_question();
        let open = prompt(&board);
        for at in (1_000..60_000).step_by(500) {
            view(&mut board, &ledger, true, at);
            assert_eq!(prompt(&board), open, "{at}");
        }
        for at in (60_000..61_000).step_by(100) {
            tick(&mut board, &ledger, form(), at);
            view(&mut board, &ledger, true, at + 50);
        }
        assert_eq!(prompt(&board), open);
        let marks = board.take_changed_marks();
        assert!(marks.iter().all(|(_, mark)| mark.reconciled_idle_at_millis.is_none()));

        close(&mut board, &ledger, signs);
        assert_eq!(board.state("p"), Attention::Idle, "{signs:?}");
    }
}

/// The new board did not see the form. The words alone are enough, also for the end of the wait.
#[test]
fn a_question_below_the_view_stays_open_over_a_restart_of_horizon() {
    for signs in CLOSES {
        let (mut board, ledger) = open_question();
        let open = prompt(&board);
        view(&mut board, &ledger, true, 1_000);
        let marks = board.take_changed_marks();
        let mut board = AttentionBoard::default();
        for (panel, mark) in marks {
            board.restore_mark(&panel, mark);
        }
        board.observe_ledger("p", &ledger, 3_000);
        for at in (3_000..10_000).step_by(500) {
            view(&mut board, &ledger, true, at);
            assert_eq!(prompt(&board), open, "{at}");
        }
        close(&mut board, &ledger, signs);
        assert_eq!(board.state("p"), Attention::Idle, "{signs:?}");
    }
}

#[test]
fn a_hook_event_ends_a_question_below_the_view() {
    let interrupt = json!({"tool_name": "AskUserQuestion", "tool_use_id": "one", "is_interrupt": true});
    for (name, fields, state) in [
        ("PostToolUse", question(Some("one")), Attention::Working),
        ("PostToolUseFailure", interrupt, Attention::Done),
        ("Stop", json!({}), Attention::Done),
    ] {
        let (mut board, mut ledger) = open_question();
        let first = prompt_id(&board);
        view(&mut board, &ledger, true, 1_000);
        call(&mut ledger, 5_000, name, fields);
        board.observe_ledger("p", &ledger, 5_005);
        // The program did not paint the row again yet.
        for at in [5_010, 5_500] {
            view(&mut board, &ledger, true, at);
        }
        assert_eq!(board.state("p"), state, "{name}");

        hook(&mut ledger, 6_000, "UserPromptSubmit", None, "");
        ask(&mut ledger, 6_010, "two");
        board.observe_ledger("p", &ledger, 6_020);
        view(&mut board, &ledger, true, 6_030);
        assert_eq!(board.state("p"), Attention::NeedsYou, "{name}");
        assert_ne!(prompt_id(&board), first, "{name}");
    }
}

/// The words name no kind of dialog, so they change only the wait for a question.
#[test]
fn the_words_do_not_change_another_wait() {
    for signs in [(true, false), (true, true)] {
        let (mut board, ledger) = one_request();
        tick(&mut board, &ledger, permission_open(), 200);
        let open = prompt(&board);
        assert_eq!(open.0, Attention::NeedsYou);
        for (words, at) in [(true, 1_000), (true, 1_500), (false, 2_000), (false, 2_500)] {
            view(&mut board, &ledger, words, at);
            assert_eq!(prompt(&board), open, "{at}");
        }
        close(&mut board, &ledger, signs);
        assert_eq!(board.state("p"), Attention::Idle, "{signs:?}");
    }

    let (mut board, mut ledger) = (AttentionBoard::default(), TurnLedger::default());
    hook(&mut ledger, 100, "UserPromptSubmit", None, "");
    hook(&mut ledger, 110, "PreToolUse", Some("one"), "make tide");
    board.observe_ledger("p", &ledger, 110);
    view(&mut board, &ledger, true, 1_000);
    assert_eq!(board.state("p"), Attention::Working);
}
