//! A screen without the menu does not say that a permission prompt closed. A menu that returns after a close needs
//! the person under a new ID.

use super::super::{Attention, AttentionBoard, ScreenEvidence, TerminalStateObservation};
use super::approved_permission::{
    hook, menu, observation, one_request, permission_open, prompt_id, read, round, show, tick, tick_after_input, work,
};
use crate::PanelAgentState;
use crate::agent_work::TurnLedger;
use horizon_conversation::{PermissionPrompt, PermissionPromptForm, PermissionPromptKind};

/// A screen that the reader takes for an idle agent, with or without a free input field.
fn idle_screen(board: &mut AttentionBoard, ledger: &TurnLedger, shows_free_field: bool, at: i64) {
    let evidence = ScreenEvidence {
        shows_free_field,
        ..read(at, None)
    };
    round(
        board,
        ledger,
        observation(PanelAgentState::WaitingForInput, false),
        evidence,
        at,
    );
}

/// The input field shows without an answer that Horizon knows, and the prompt ends.
fn closed_by_the_field(board: &mut AttentionBoard, ledger: &TurnLedger) {
    tick(board, ledger, permission_open(), 200);
    for at in [1_000, 1_500, 2_000] {
        idle_screen(board, ledger, true, at);
    }
    assert_eq!(board.state("p"), Attention::Idle);
}

fn closed_by_work(board: &mut AttentionBoard, ledger: &TurnLedger) {
    tick(board, ledger, permission_open(), 200);
    for at in [1_000, 1_500] {
        tick_after_input(board, ledger, work(), at);
    }
    assert_eq!(board.state("p"), Attention::Working);
}

type Close = fn(&mut AttentionBoard, &TurnLedger);
const CLOSES: [Close; 2] = [closed_by_the_field, closed_by_work];

#[test]
fn a_view_over_an_open_prompt_does_not_close_it() {
    let (mut board, ledger) = one_request();
    tick(&mut board, &ledger, permission_open(), 200);
    let first = prompt_id(&board);
    for at in (1_000..60_000).step_by(500) {
        idle_screen(&mut board, &ledger, false, at);
        assert_eq!(board.state("p"), Attention::NeedsYou, "{at}");
    }
    tick(&mut board, &ledger, permission_open(), 60_000);
    assert_eq!(prompt_id(&board), first);

    // The person refuses in the program.
    for at in [61_000, 61_500, 62_000] {
        idle_screen(&mut board, &ledger, true, at);
    }
    assert_eq!(board.state("p"), Attention::Idle);
}

#[test]
fn a_view_over_the_approved_command_keeps_working() {
    let (mut board, ledger) = one_request();
    closed_by_work(&mut board, &ledger);
    for at in [2_000, 2_500, 3_000] {
        idle_screen(&mut board, &ledger, false, at);
    }
    assert_eq!(board.state("p"), Attention::Working);
}

/// The ID after the menu of the first request, or an equal menu, returned at 3,000.
fn returned(board: &mut AttentionBoard, ledger: &TurnLedger) -> String {
    let (seen, menu) = (permission_open(), menu("make tide"));
    assert!(
        board.observe_open_prompt("p", seen, read(3_000, Some(2_900)), Some(&menu), 3_000),
        "the window must look again"
    );
    tick(board, ledger, seen, 3_100);
    assert_eq!(board.state("p"), Attention::NeedsYou);
    prompt_id(board)
}

/// The IDs of a menu and of an equal menu after each kind of close.
pub(crate) fn ids_of_equal_menus() -> [[String; 2]; 2] {
    CLOSES.map(|close| {
        let (mut board, ledger) = one_request();
        tick(&mut board, &ledger, permission_open(), 150);
        let first = prompt_id(&board);
        close(&mut board, &ledger);
        [first, returned(&mut board, &ledger)]
    })
}

#[test]
fn a_menu_that_returns_after_a_close_is_a_new_prompt() {
    for close in CLOSES {
        let (mut board, ledger) = one_request();
        tick(&mut board, &ledger, permission_open(), 150);
        let first = prompt_id(&board);
        close(&mut board, &ledger);
        let second = returned(&mut board, &ledger);
        assert_ne!(second, first);

        // The input from before the menu returned did not answer it. A later one does.
        for at in [3_500, 4_000, 4_500] {
            round(&mut board, &ledger, work(), read(at, Some(2_900)), at);
        }
        assert_eq!(board.state("p"), Attention::NeedsYou);
        assert_eq!(prompt_id(&board), second);
        for at in [5_000, 5_500] {
            round(&mut board, &ledger, work(), read(at, Some(4_900)), at);
        }
        assert_eq!(board.state("p"), Attention::Working);
    }
}

/// The program asks for the same command again, and its menu shows before Horizon reads the hook events.
#[test]
fn a_request_whose_menu_comes_before_its_hook_event_never_has_an_old_id() {
    for close in CLOSES {
        let (mut board, mut ledger) = one_request();
        let mut ids = vec![prompt_id(&board)];
        close(&mut board, &ledger);
        ids.push(returned(&mut board, &ledger));
        for (at, name, tool) in [
            (2_500, "PostToolUse", Some("one")),
            (2_700, "PreToolUse", Some("two")),
            (2_800, "PermissionRequest", None),
        ] {
            hook(&mut ledger, at, name, tool, "make tide");
        }
        board.observe_ledger("p", &ledger, 3_200);
        let last = prompt_id(&board);
        assert_eq!(board.state("p"), Attention::NeedsYou);
        assert!(!ids.contains(&last), "{ids:?}: {last}");
        tick(&mut board, &ledger, permission_open(), 3_300);
        assert_eq!(prompt_id(&board), last);
    }
}

/// The person allows the command and then stops it.
fn closed_by_work_and_the_field(board: &mut AttentionBoard, ledger: &TurnLedger) {
    closed_by_work(board, ledger);
    for at in [2_000, 2_300, 2_600] {
        idle_screen(board, ledger, true, at);
    }
    assert_eq!(board.state("p"), Attention::Idle);
}

#[test]
fn a_menu_with_newer_output_does_not_open_a_closed_prompt_again() {
    for close in [closed_by_the_field as Close, closed_by_work_and_the_field] {
        let (mut board, ledger) = one_request();
        close(&mut board, &ledger);
        let unsettled = TerminalStateObservation {
            settled: false,
            ..permission_open()
        };
        tick(&mut board, &ledger, unsettled, 2_800);
        assert_eq!(board.state("p"), Attention::Idle);
        tick(&mut board, &ledger, permission_open(), 3_000);
        assert_eq!(board.state("p"), Attention::NeedsYou);
    }
}

/// Without the menu there is no new ID, and the old ID must not come back.
#[test]
fn a_permission_screen_without_a_menu_does_not_open_a_closed_prompt_again() {
    let (mut board, ledger) = one_request();
    closed_by_the_field(&mut board, &ledger);
    show(&mut board, &ledger, permission_open(), read(3_000, None), None, 3_000);
    assert_eq!(board.state("p"), Attention::Idle);
}

/// The next hook event tells about the next turn. A screen of work does not open the ended request again.
#[test]
fn work_after_a_close_by_the_field_does_not_change_the_closed_prompt() {
    let (mut board, ledger) = one_request();
    closed_by_the_field(&mut board, &ledger);
    for at in [3_000, 3_500, 4_000] {
        round(&mut board, &ledger, work(), read(at, Some(2_900)), at);
        assert_eq!(board.state("p"), Attention::Idle, "{at}");
    }
}

#[test]
fn another_menu_after_a_close_is_a_new_prompt() {
    for close in CLOSES {
        let (mut board, ledger) = one_request();
        let first = prompt_id(&board);
        close(&mut board, &ledger);
        show(
            &mut board,
            &ledger,
            permission_open(),
            read(3_000, None),
            Some(&menu("make wave")),
            3_000,
        );
        assert_eq!(board.state("p"), Attention::NeedsYou);
        assert_ne!(prompt_id(&board), first);
    }
}

#[test]
fn a_request_after_a_close_is_a_new_prompt() {
    for close in CLOSES {
        let (mut board, mut ledger) = one_request();
        let first = prompt_id(&board);
        close(&mut board, &ledger);
        hook(&mut ledger, 2_500, "PostToolUse", Some("one"), "make tide");
        board.observe_ledger("p", &ledger, 2_500);
        assert_eq!(board.state("p"), Attention::Working);
        // The old menu is still in the last read.
        tick(&mut board, &ledger, permission_open(), 2_600);
        assert_eq!(board.state("p"), Attention::Working, "a hook event ended this request");
        hook(&mut ledger, 2_700, "PreToolUse", Some("two"), "make tide");
        hook(&mut ledger, 2_800, "PermissionRequest", None, "make tide");
        board.observe_ledger("p", &ledger, 2_800);
        let second = prompt_id(&board);
        assert_eq!(board.state("p"), Attention::NeedsYou);
        assert_ne!(second, first, "the hook event is sufficient");
        tick(&mut board, &ledger, permission_open(), 3_000);
        assert_eq!(prompt_id(&board), second);
    }
}

#[test]
fn a_menu_that_returns_after_a_restart_of_horizon_needs_the_person() {
    let (mut board, ledger) = one_request();
    let first = prompt_id(&board);
    closed_by_the_field(&mut board, &ledger);
    let marks = board.take_changed_marks();
    let mut board = AttentionBoard::default();
    for (panel, mark) in marks {
        board.restore_mark(&panel, mark);
    }
    board.observe_ledger("p", &ledger, 3_000);
    assert_eq!(board.state("p"), Attention::Idle);
    tick(&mut board, &ledger, permission_open(), 4_000);
    assert_eq!(board.state("p"), Attention::NeedsYou);
    assert_ne!(prompt_id(&board), first);
}

/// The menu above a message field with text has no options in the document.
fn permission_above_a_draft() -> TerminalStateObservation {
    observation(PanelAgentState::PermissionOpen(PermissionPromptForm::Unknown), false)
}

#[test]
fn a_request_that_only_a_draft_screen_showed_closes_with_the_field() {
    let (mut board, ledger) = one_request();
    tick(&mut board, &ledger, permission_above_a_draft(), 200);
    assert_eq!(board.state("p"), Attention::NeedsYou);
    for at in [1_000, 1_500, 2_000] {
        idle_screen(&mut board, &ledger, true, at);
    }
    assert_eq!(board.state("p"), Attention::Idle);
}

#[test]
fn a_menu_that_the_reader_does_not_know_closes_nothing() {
    let (mut board, ledger) = one_request();
    let unknown = PermissionPrompt {
        kind: PermissionPromptKind::Unknown,
        ..menu("make tide")
    };
    show(
        &mut board,
        &ledger,
        permission_above_a_draft(),
        read(200, None),
        Some(&unknown),
        200,
    );
    for at in [1_000, 1_500, 2_000] {
        idle_screen(&mut board, &ledger, true, at);
    }
    assert_eq!(board.state("p"), Attention::NeedsYou);
}

#[test]
fn a_draft_below_the_menu_does_not_change_the_prompt() {
    let (mut board, ledger) = one_request();
    tick(&mut board, &ledger, permission_open(), 200);
    let first = prompt_id(&board);
    for at in (1_000..70_000).step_by(500) {
        tick_after_input(&mut board, &ledger, permission_above_a_draft(), at);
        assert_eq!(
            (board.state("p"), prompt_id(&board)),
            (Attention::NeedsYou, first.clone()),
            "{at}"
        );
    }
    tick_after_input(&mut board, &ledger, permission_open(), 70_000);
    assert_eq!(prompt_id(&board), first);
}
