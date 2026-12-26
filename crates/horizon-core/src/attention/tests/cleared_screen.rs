//! An agent clears its screen before it paints the next rows. Until then the text of the panel ends with the old menu,
//! which is only in the scrollback. That menu says nothing: the prompt is not open again and did not close.

use super::super::{Attention, AttentionBoard, ScreenEvidence, TerminalStateObservation};
use super::approved_permission::{
    ANSWER, observation, one_request, permission_open, prompt_id, read, round, tick, tick_after_input, work,
};
use crate::PanelAgentState;
use crate::agent_work::TurnLedger;

/// A read that finds the menu only in the scrollback.
fn old_menu(board: &mut AttentionBoard, ledger: &TurnLedger, answer: Option<i64>, title_working: bool, at: i64) {
    let evidence = ScreenEvidence {
        shows_free_field: false,
        menu_is_above_screen: true,
        ..read(at, answer)
    };
    let seen = TerminalStateObservation {
        title_working,
        ..permission_open()
    };
    round(board, ledger, seen, evidence, at);
}

#[test]
fn an_empty_screen_that_stays_leaves_the_prompt_as_it_was() {
    let (mut board, ledger) = one_request();
    tick(&mut board, &ledger, permission_open(), 200);
    let first = prompt_id(&board);
    for at in (1_000..60_000).step_by(500) {
        old_menu(&mut board, &ledger, None, false, at);
        assert_eq!(board.state("p"), Attention::NeedsYou, "{at}");
        assert_eq!(prompt_id(&board), first, "{at}");
    }
    tick(&mut board, &ledger, permission_open(), 60_000);
    assert_eq!(prompt_id(&board), first);
}

#[test]
fn an_empty_screen_after_the_answer_keeps_the_answer() {
    let (mut board, ledger) = one_request();
    tick(&mut board, &ledger, permission_open(), 200);
    tick_after_input(&mut board, &ledger, work(), 1_000);
    for at in [1_100, 1_200] {
        old_menu(&mut board, &ledger, Some(ANSWER), false, at);
    }
    // The next rows of the work come when the input is no longer new.
    for at in [4_000, 4_500] {
        tick_after_input(&mut board, &ledger, work(), at);
    }
    assert_eq!(board.state("p"), Attention::Working);
}

#[test]
fn an_empty_screen_during_the_approved_command_does_not_open_the_prompt_again() {
    let (mut board, ledger) = one_request();
    tick(&mut board, &ledger, permission_open(), 200);
    for at in [1_000, 1_500] {
        tick_after_input(&mut board, &ledger, work(), at);
    }
    let first = prompt_id(&board);
    for at in (2_000..10_000).step_by(100) {
        old_menu(&mut board, &ledger, Some(ANSWER), false, at);
        assert_eq!(board.state("p"), Attention::Working, "{at}");
        assert_eq!(prompt_id(&board), first, "{at}");
    }
}

#[test]
fn the_title_can_show_work_above_an_empty_screen() {
    let (mut board, ledger) = one_request();
    tick(&mut board, &ledger, permission_open(), 200);
    for at in [1_000, 1_500] {
        old_menu(&mut board, &ledger, Some(ANSWER), true, at);
    }
    assert_eq!(board.state("p"), Attention::Working);
}

/// The rule changes only a permission menu.
#[test]
fn an_old_menu_does_not_change_another_screen() {
    let (board, _ledger) = one_request();
    let read = ScreenEvidence {
        menu_is_above_screen: true,
        ..read(1_000, None)
    };
    for state in [PanelAgentState::Working, PanelAgentState::WaitingForInput] {
        let seen = observation(state, false);
        assert_eq!(board.screen_over_open_prompt("p", seen, Some(read)).panel_state, state);
    }
    let seen = board.screen_over_open_prompt("q", permission_open(), Some(read));
    assert_eq!(seen.panel_state, PanelAgentState::OverlayOpen);
}
