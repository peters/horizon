//! An approval sends no hook. Only the live screen says that the prompt is closed.

use std::time::Duration;

use super::super::{Attention, AttentionBoard, ScreenEvidence, TerminalStateObservation};
use crate::agent_work::{BlockedCause, HookEvent, TurnLedger};
use crate::{Config, PanelAgentState, PanelKind};
use horizon_conversation::{PermissionPrompt, PermissionPromptForm, PermissionPromptKind};

fn observation(panel_state: PanelAgentState, working: bool) -> TerminalStateObservation {
    TerminalStateObservation {
        panel_state,
        settled: true,
        terminal_working: working,
        title_working: working,
        interrupt_marker: None,
    }
}

fn permission_open() -> TerminalStateObservation {
    let form = PermissionPromptForm::Parsed {
        option_count: 3,
        has_default: true,
    };
    observation(PanelAgentState::PermissionOpen(form), false)
}

fn hook(ledger: &mut TurnLedger, at: i64, name: &str, id: Option<&str>, command: &str) {
    let mut value = serde_json::json!({
        "session_id": "s1", "prompt_id": "p1", "hook_event_name": name,
        "tool_name": "Bash", "tool_input": {"command": command}
    });
    if let Some(id) = id {
        value["tool_use_id"] = id.into();
    }
    let event: HookEvent = serde_json::from_value(value).expect("hook event");
    ledger.apply(&event, at);
}

fn menu(command: &str) -> PermissionPrompt {
    PermissionPrompt {
        kind: PermissionPromptKind::Command,
        title: "Bash command".into(),
        target: Some(command.into()),
        environment: None,
        description: None,
        fields: Vec::new(),
        code: None,
        options: Vec::new(),
        default_option: None,
    }
}

/// The time of the answer in most of these tests.
const ANSWER: i64 = 900;

/// A read at `at_millis`, with the time of the last input of the person before it.
const fn read(at_millis: i64, answer_at_millis: Option<i64>) -> ScreenEvidence {
    ScreenEvidence {
        started_at_millis: at_millis,
        at_millis,
        answer_at_millis,
    }
}

/// One round of the window: the screen, and then the ledger. Nobody sent an input.
fn tick(board: &mut AttentionBoard, ledger: &TurnLedger, seen: TerminalStateObservation, at: i64) {
    round(board, ledger, seen, read(at, None), at);
}

/// As [`tick`], after the input of the person at [`ANSWER`].
fn tick_after_input(board: &mut AttentionBoard, ledger: &TurnLedger, seen: TerminalStateObservation, at: i64) {
    round(board, ledger, seen, read(at, Some(ANSWER)), at);
}

fn round(
    board: &mut AttentionBoard,
    ledger: &TurnLedger,
    seen: TerminalStateObservation,
    read: ScreenEvidence,
    at: i64,
) {
    let open = matches!(seen.panel_state, PanelAgentState::PermissionOpen(_)).then(|| menu("make tide"));
    show(board, ledger, seen, read, open.as_ref(), at);
}

fn show(
    board: &mut AttentionBoard,
    ledger: &TurnLedger,
    seen: TerminalStateObservation,
    read: ScreenEvidence,
    prompt: Option<&PermissionPrompt>,
    at: i64,
) {
    board.observe_open_prompt("p", seen, read, prompt, at);
    board.reconcile_terminal_state("p", seen, at);
    if let Some(seq) = board.begin_fresh_ledger_read() {
        let _ = board.observe_ledger("p", ledger, at);
        board.finish_fresh_ledger_read(seq);
    }
}

fn prompt_id(board: &AttentionBoard) -> String {
    let since = u64::try_from(board.since_millis("p")).expect("time");
    Config::sync_active_prompt_for_attention(
        PanelKind::Claude,
        "p",
        since,
        board.prompt_number("p"),
        Some(BlockedCause::Permission),
    )
    .prompt_id
}

#[test]
fn a_permission_that_was_approved_shows_working_while_the_command_runs() {
    let (mut board, mut ledger) = (AttentionBoard::default(), TurnLedger::default());
    hook(&mut ledger, 100, "UserPromptSubmit", None, "");
    hook(&mut ledger, 110, "PreToolUse", Some("one"), "make tide");
    hook(&mut ledger, 120, "PermissionRequest", None, "make tide");
    board.observe_ledger("p", &ledger, 120);
    tick(&mut board, &ledger, permission_open(), 200);
    assert_eq!(board.state("p"), Attention::NeedsYou);

    // The person approves. The command runs for ten seconds and no hook arrives.
    for at in (1_000..11_000).step_by(500) {
        tick_after_input(&mut board, &ledger, observation(PanelAgentState::Working, true), at);
    }
    assert_eq!(board.state("p"), Attention::Working, "the prompt is closed");
}

#[test]
fn a_quiet_screen_after_the_answer_names_the_time_of_the_next_look() {
    let (mut board, mut ledger) = (AttentionBoard::default(), TurnLedger::default());
    hook(&mut ledger, 100, "UserPromptSubmit", None, "");
    hook(&mut ledger, 120, "PermissionRequest", None, "make tide");
    board.observe_ledger("p", &ledger, 120);
    tick(&mut board, &ledger, permission_open(), 200);
    assert_eq!(board.open_prompt_wait(200), None, "an open prompt needs no look");

    tick_after_input(&mut board, &ledger, observation(PanelAgentState::Working, true), 1_000);
    assert_eq!(board.open_prompt_wait(1_100), Some(Duration::from_millis(300)));
    tick_after_input(&mut board, &ledger, observation(PanelAgentState::Working, true), 1_400);
    assert_eq!(board.state("p"), Attention::Working);
    assert_eq!(board.open_prompt_wait(1_400), None);
}

#[test]
fn two_permission_requests_in_one_wait_have_different_prompt_ids() {
    let (mut board, mut ledger) = (AttentionBoard::default(), TurnLedger::default());
    hook(&mut ledger, 100, "UserPromptSubmit", None, "");
    hook(&mut ledger, 110, "PreToolUse", Some("one"), "make tide");
    hook(&mut ledger, 111, "PreToolUse", Some("two"), "make wave");
    hook(&mut ledger, 120, "PermissionRequest", None, "make tide");
    board.observe_ledger("p", &ledger, 120);
    let first = prompt_id(&board);

    // The first command was approved and still runs. The second one asks.
    hook(&mut ledger, 5_000, "PermissionRequest", None, "make wave");
    board.observe_ledger("p", &ledger, 5_000);
    assert_eq!(board.state("p"), Attention::NeedsYou);
    assert_ne!(
        first,
        prompt_id(&board),
        "an answer to the first must not reach the second"
    );
}

#[test]
fn a_request_after_the_first_command_ended_has_a_different_prompt_id() {
    let (mut board, mut ledger) = (AttentionBoard::default(), TurnLedger::default());
    hook(&mut ledger, 100, "UserPromptSubmit", None, "");
    hook(&mut ledger, 110, "PreToolUse", Some("one"), "make tide");
    hook(&mut ledger, 120, "PermissionRequest", None, "make tide");
    board.observe_ledger("p", &ledger, 120);
    let first = prompt_id(&board);
    hook(&mut ledger, 200, "PostToolUse", Some("one"), "make tide");
    hook(&mut ledger, 210, "PreToolUse", Some("two"), "make tide");
    hook(&mut ledger, 220, "PermissionRequest", None, "make tide");
    // One read of the ledger can hold all three hooks.
    board.observe_ledger("p", &ledger, 220);
    assert_ne!(first, prompt_id(&board));
}

#[test]
fn a_distinct_parallel_command_ends_only_its_own_request() {
    let (mut board, mut ledger) = (AttentionBoard::default(), TurnLedger::default());
    hook(&mut ledger, 100, "UserPromptSubmit", None, "");
    hook(&mut ledger, 110, "PreToolUse", Some("one"), "make tide");
    hook(&mut ledger, 111, "PreToolUse", Some("two"), "make wave");
    hook(&mut ledger, 120, "PermissionRequest", None, "make tide");
    hook(&mut ledger, 5_000, "PostToolUse", Some("one"), "make tide");
    board.observe_ledger("p", &ledger, 5_000);
    assert_eq!(board.state("p"), Attention::Working, "the other call needs no answer");
}

fn call(ledger: &mut TurnLedger, at: i64, name: &str, fields: serde_json::Value) {
    let mut value = serde_json::json!({"session_id": "s1", "prompt_id": "p1", "hook_event_name": name});
    let serde_json::Value::Object(fields) = fields else {
        panic!("the fields of an event are an object");
    };
    value.as_object_mut().expect("event").extend(fields);
    ledger.apply(&serde_json::from_value(value).expect("hook event"), at);
}

/// Command `a` is open, `b` asks, two messages `c` and `d` wait behind it, and a sub-agent runs `e`.
fn five_open_calls() -> (AttentionBoard, TurnLedger) {
    let (mut board, mut ledger) = (AttentionBoard::default(), TurnLedger::default());
    hook(&mut ledger, 100, "UserPromptSubmit", None, "");
    hook(&mut ledger, 110, "PreToolUse", Some("a"), "make sand");
    hook(&mut ledger, 120, "PreToolUse", Some("b"), "make tide");
    for (at, id) in [(130, "c"), (140, "d")] {
        call(
            &mut ledger,
            at,
            "PreToolUse",
            serde_json::json!({"tool_name": "SendMessage", "tool_use_id": id, "tool_input": {"to": id}}),
        );
    }
    call(
        &mut ledger,
        150,
        "PreToolUse",
        serde_json::json!({"tool_name": "Bash", "tool_use_id": "e", "agent_id": "sub", "tool_input": {"command": "make wave"}}),
    );
    hook(&mut ledger, 200, "PermissionRequest", None, "make tide");
    board.observe_ledger("p", &ledger, 200);
    assert_eq!(board.state("p"), Attention::NeedsYou);
    (board, ledger)
}

fn end_message(ledger: &mut TurnLedger, at: i64, id: &str) {
    let fields = serde_json::json!({"tool_name": "SendMessage", "tool_use_id": id, "tool_input": {"to": id}});
    call(ledger, at, "PostToolUse", fields);
}

#[test]
fn the_end_of_the_command_that_asked_ends_the_wait_beside_open_calls() {
    let (mut board, mut ledger) = five_open_calls();
    hook(&mut ledger, 5_000, "PostToolUse", Some("b"), "make tide");
    board.observe_ledger("p", &ledger, 5_000);
    assert_eq!(board.state("p"), Attention::Working, "b ended");
    end_message(&mut ledger, 5_100, "c");
    end_message(&mut ledger, 5_200, "d");
    board.observe_ledger("p", &ledger, 5_200);
    assert_eq!(board.state("p"), Attention::Working, "a and e need no answer");
}

#[test]
fn a_late_notice_after_the_command_never_brings_its_prompt_id_back() {
    let (mut board, mut ledger) = five_open_calls();
    let answered = prompt_id(&board);
    hook(&mut ledger, 5_000, "PostToolUse", Some("b"), "make tide");
    call(
        &mut ledger,
        6_200,
        "Notification",
        serde_json::json!({"notification_type": "permission_prompt"}),
    );
    board.observe_ledger("p", &ledger, 6_200);
    end_message(&mut ledger, 6_300, "c");
    end_message(&mut ledger, 6_400, "d");
    board.observe_ledger("p", &ledger, 6_400);
    assert_ne!(answered, prompt_id(&board));
}

#[test]
fn a_notice_about_an_open_prompt_keeps_its_id() {
    let (mut board, mut ledger) = one_request();
    tick(&mut board, &ledger, permission_open(), 200);
    let open = prompt_id(&board);
    call(
        &mut ledger,
        6_200,
        "Notification",
        serde_json::json!({"notification_type": "permission_prompt"}),
    );
    tick(&mut board, &ledger, permission_open(), 6_300);
    assert_eq!(board.state("p"), Attention::NeedsYou);
    assert_eq!(prompt_id(&board), open);
}

#[test]
fn a_request_of_a_sub_agent_during_the_wait_has_its_own_prompt_id() {
    let (mut board, mut ledger) = five_open_calls();
    let first = prompt_id(&board);
    call(
        &mut ledger,
        4_000,
        "PermissionRequest",
        serde_json::json!({"tool_name": "Bash", "agent_id": "sub", "tool_input": {"command": "make wave"}}),
    );
    hook(&mut ledger, 5_000, "PostToolUse", Some("b"), "make tide");
    board.observe_ledger("p", &ledger, 5_000);
    assert_eq!(board.state("p"), Attention::NeedsYou, "e asks");
    assert_ne!(first, prompt_id(&board));
}

/// One command asked, and nobody answered.
fn one_request() -> (AttentionBoard, TurnLedger) {
    let (mut board, mut ledger) = (AttentionBoard::default(), TurnLedger::default());
    hook(&mut ledger, 100, "UserPromptSubmit", None, "");
    hook(&mut ledger, 110, "PreToolUse", Some("one"), "make tide");
    hook(&mut ledger, 120, "PermissionRequest", None, "make tide");
    board.observe_ledger("p", &ledger, 120);
    (board, ledger)
}

fn work() -> TerminalStateObservation {
    observation(PanelAgentState::Working, true)
}

#[test]
fn a_prompt_that_nobody_answered_stays_open() {
    // The screen can be older than the request. It never showed this prompt, so work on it proves nothing.
    let (mut board, ledger) = one_request();
    for at in (200..5_000).step_by(500) {
        tick(&mut board, &ledger, work(), at);
        assert_eq!(board.state("p"), Attention::NeedsYou, "no prompt was on the screen");
    }

    let covered = observation(PanelAgentState::OverlayOpen, true);
    let mut title_only = work();
    title_only.terminal_working = false;
    for (seen, answer, title_spins_at_the_prompt) in [
        (work(), None, false),
        (covered, Some(ANSWER), false),
        (title_only, Some(ANSWER), true),
    ] {
        let (mut board, ledger) = one_request();
        let mut open = permission_open();
        open.title_working = title_spins_at_the_prompt;
        tick(&mut board, &ledger, open, 200);
        let first = prompt_id(&board);
        for at in (1_000..5_000).step_by(500) {
            round(&mut board, &ledger, seen, read(at, answer), at);
            assert_eq!(board.state("p"), Attention::NeedsYou, "{seen:?}");
        }
        assert_eq!(prompt_id(&board), first, "{seen:?}");
    }
}

/// The screen changed again after this read.
const fn followed(mut seen: TerminalStateObservation) -> TerminalStateObservation {
    seen.settled = false;
    seen
}

#[test]
fn two_reads_of_work_close_an_answered_prompt_although_newer_output_followed_each() {
    let (mut board, ledger) = one_request();
    tick(&mut board, &ledger, permission_open(), 200);
    // One read proves one moment, also when the window looks at it again and again.
    for at in (1_000..1_400).step_by(100) {
        round(&mut board, &ledger, followed(work()), read(950, Some(ANSWER)), at);
    }
    round(&mut board, &ledger, followed(work()), read(1_349, Some(ANSWER)), 1_449);
    assert_eq!(board.state("p"), Attention::NeedsYou, "the reads are 399 ms apart");
    round(&mut board, &ledger, followed(work()), read(1_350, Some(ANSWER)), 1_450);
    assert_eq!(board.state("p"), Attention::Working);
}

#[test]
fn a_menu_in_a_later_read_starts_the_count_again() {
    let (mut board, ledger) = one_request();
    tick(&mut board, &ledger, permission_open(), 200);
    let first = prompt_id(&board);
    for (at, seen) in [
        (1_000, work()),
        (1_300, permission_open()),
        (1_500, work()),
        (1_899, work()),
    ] {
        round(&mut board, &ledger, followed(seen), read(at, Some(ANSWER)), at + 50);
        assert_eq!(board.state("p"), Attention::NeedsYou, "{at}");
    }
    // The program still draws. This screen does not say which menu it is.
    show(
        &mut board,
        &ledger,
        followed(permission_open()),
        read(1_950, Some(ANSWER)),
        Some(&menu("make ti")),
        2_000,
    );
    assert_eq!(prompt_id(&board), first);
}

#[test]
fn a_read_from_before_the_request_proves_nothing() {
    let (mut board, mut ledger) = one_request();
    tick(&mut board, &ledger, permission_open(), 200);
    round(&mut board, &ledger, followed(work()), read(1_000, Some(ANSWER)), 1_050);
    hook(&mut ledger, 1_100, "PermissionRequest", None, "make wave");
    board.observe_ledger("p", &ledger, 1_100);

    // Reads of the first prompt and its work, which end later than the second request.
    round(
        &mut board,
        &ledger,
        followed(permission_open()),
        read(1_050, Some(ANSWER)),
        1_200,
    );
    assert_eq!(board.open_menu("p"), None);
    for at in [1_600, 2_100, 2_600] {
        round(&mut board, &ledger, followed(work()), read(at, Some(1_500)), at + 50);
        assert_eq!(board.state("p"), Attention::NeedsYou, "the second menu was not seen");
    }
}

#[test]
fn an_input_that_left_the_menu_open_does_not_close_it_later() {
    let (mut board, ledger) = one_request();
    tick(&mut board, &ledger, permission_open(), 200);
    // An arrow key moves the mark in the menu.
    for at in [1_000, 2_000, 3_001] {
        tick_after_input(&mut board, &ledger, permission_open(), at);
    }
    for at in (3_500..9_000).step_by(500) {
        tick_after_input(&mut board, &ledger, work(), at);
        assert_eq!(board.state("p"), Attention::NeedsYou, "{at}");
    }
    // The next key answers.
    for at in [9_000, 9_500] {
        round(&mut board, &ledger, work(), read(at, Some(8_900)), at);
    }
    assert_eq!(board.state("p"), Attention::Working);
}

#[test]
fn an_input_answers_only_a_request_from_before_it() {
    // The request came at 120. The first read of its menu can be later than the answer.
    for (answer, state) in [(120, Attention::NeedsYou), (121, Attention::Working)] {
        let (mut board, ledger) = one_request();
        round(&mut board, &ledger, permission_open(), read(200, Some(answer)), 200);
        for at in [600, 1_100] {
            round(&mut board, &ledger, work(), read(at, Some(answer)), at);
        }
        assert_eq!(board.state("p"), state, "{answer}");
    }

    // The second request needs its own answer.
    let (mut board, mut ledger) = one_request();
    tick(&mut board, &ledger, permission_open(), 200);
    hook(&mut ledger, 1_000, "PermissionRequest", None, "make wave");
    board.observe_ledger("p", &ledger, 1_000);
    tick_after_input(&mut board, &ledger, permission_open(), 1_100);
    for at in [1_600, 2_100, 2_600] {
        tick_after_input(&mut board, &ledger, work(), at);
        assert_eq!(board.state("p"), Attention::NeedsYou, "{at}");
    }
}

#[test]
fn an_input_answers_only_the_menu_that_was_open_then() {
    let (mut board, ledger) = one_request();
    tick(&mut board, &ledger, permission_open(), 200);
    let wave = menu("make wave");
    let answered = read(1_000, Some(ANSWER));
    show(&mut board, &ledger, permission_open(), answered, Some(&wave), 1_000);
    for at in [1_500, 2_000, 2_500] {
        tick_after_input(&mut board, &ledger, work(), at);
        assert_eq!(board.state("p"), Attention::NeedsYou, "{at}");
    }
}

#[test]
fn work_long_after_an_input_does_not_close_the_prompt() {
    let answer = 1_000;
    for (first, state) in [
        (answer + 2_000, Attention::Working),
        (answer + 2_001, Attention::NeedsYou),
        // The clock of the computer went back.
        (answer - 2_001, Attention::NeedsYou),
    ] {
        let (mut board, ledger) = one_request();
        tick(&mut board, &ledger, permission_open(), 200);
        // Only the first read of work must follow the input directly.
        for at in [first, first + 3_000] {
            round(&mut board, &ledger, work(), read(at, Some(answer)), at);
        }
        assert_eq!(board.state("p"), state, "{first}");
    }
}

#[test]
fn a_menu_that_shows_again_ends_the_effect_of_an_earlier_input() {
    let (mut board, ledger) = one_request();
    tick(&mut board, &ledger, permission_open(), 200);
    // An arrow key: one read finds the menu half painted, and the next one finds it complete.
    tick_after_input(&mut board, &ledger, work(), 1_000);
    tick_after_input(&mut board, &ledger, permission_open(), 1_300);
    for at in (5_000..9_000).step_by(500) {
        tick_after_input(&mut board, &ledger, work(), at);
        assert_eq!(board.state("p"), Attention::NeedsYou, "{at}");
    }
}

#[test]
fn a_title_that_starts_to_spin_closes_the_prompt_without_a_status_line() {
    for state in [PanelAgentState::Working, PanelAgentState::WaitingForInput] {
        let (mut board, ledger) = one_request();
        // The title of the work before the prompt is still there at the first read.
        let mut open = permission_open();
        open.title_working = true;
        tick(&mut board, &ledger, open, 200);
        tick(&mut board, &ledger, permission_open(), 700);
        let mut seen = observation(state, true);
        seen.terminal_working = false;
        tick_after_input(&mut board, &ledger, seen, 1_200);
        assert_eq!(board.state("p"), Attention::NeedsYou, "one read is not enough");
        tick_after_input(&mut board, &ledger, seen, 1_700);
        assert_eq!(board.state("p"), Attention::Working, "{state:?}");
    }
}

#[test]
fn one_read_of_work_between_two_reads_of_the_prompt_does_not_close_it() {
    let (mut board, ledger) = one_request();
    for at in (1_000..5_000).step_by(1_000) {
        round(&mut board, &ledger, permission_open(), read(at, Some(at - 100)), at);
        round(&mut board, &ledger, work(), read(at + 500, Some(at + 400)), at + 500);
        assert_eq!(board.state("p"), Attention::NeedsYou);
    }
    tick(&mut board, &ledger, permission_open(), 5_000);
    assert_eq!(board.prompt_number("p"), 1, "it is the same prompt");
}

#[test]
fn a_prompt_that_opens_after_an_answer_needs_the_person_under_a_new_id() {
    let (mut board, ledger) = one_request();
    tick(&mut board, &ledger, permission_open(), 200);
    let first = prompt_id(&board);
    for at in [1_000, 1_500] {
        tick_after_input(&mut board, &ledger, work(), at);
    }
    assert_eq!(board.state("p"), Attention::Working);
    assert_eq!(board.since_millis("p"), 1_500);
    assert_eq!(board.open_menu("p"), None);

    // The same command asks again, and its hook has not arrived.
    tick(&mut board, &ledger, permission_open(), 2_000);
    assert_eq!(board.state("p"), Attention::NeedsYou);
    assert_ne!(prompt_id(&board), first);
}

#[test]
fn another_menu_in_one_wait_has_its_own_id() {
    let (mut board, ledger) = one_request();
    tick(&mut board, &ledger, permission_open(), 200);
    let (first, first_menu) = (prompt_id(&board), board.open_menu("p"));
    show(
        &mut board,
        &ledger,
        permission_open(),
        read(700, None),
        Some(&menu("make wave")),
        700,
    );
    assert_eq!(board.state("p"), Attention::NeedsYou);
    assert_ne!(prompt_id(&board), first);
    assert_ne!(board.open_menu("p"), first_menu);
}

#[test]
fn the_end_of_another_command_does_not_open_an_answered_prompt_again() {
    let (mut board, mut ledger) = five_open_calls();
    tick(&mut board, &ledger, permission_open(), 300);
    for at in [1_000, 1_500] {
        tick_after_input(&mut board, &ledger, work(), at);
    }
    assert_eq!(board.state("p"), Attention::Working);
    hook(&mut ledger, 2_000, "PostToolUse", Some("a"), "make sand");
    board.observe_ledger("p", &ledger, 2_000);
    assert_eq!(board.state("p"), Attention::Working, "b was approved and still runs");
}

#[test]
fn a_command_that_the_person_stops_after_the_answer_shows_idle() {
    let (mut board, ledger) = one_request();
    tick(&mut board, &ledger, permission_open(), 200);
    for at in [1_000, 1_500] {
        tick_after_input(&mut board, &ledger, work(), at);
    }
    assert_eq!(board.state("p"), Attention::Working);
    for at in [2_000, 2_500, 3_000] {
        tick_after_input(
            &mut board,
            &ledger,
            observation(PanelAgentState::WaitingForInput, false),
            at,
        );
    }
    assert_eq!(board.state("p"), Attention::Idle);
}

#[test]
fn a_question_does_not_follow_the_screen() {
    let (mut board, mut ledger) = (AttentionBoard::default(), TurnLedger::default());
    hook(&mut ledger, 100, "UserPromptSubmit", None, "");
    call(
        &mut ledger,
        110,
        "PreToolUse",
        serde_json::json!({"tool_name": "AskUserQuestion", "tool_use_id": "q", "tool_input": {"questions": []}}),
    );
    board.observe_ledger("p", &ledger, 110);
    assert_eq!(board.state("p"), Attention::NeedsYou);
    for seen in [permission_open(), work(), work()] {
        assert!(!board.observe_open_prompt("p", seen, read(1_000, Some(ANSWER)), Some(&menu("make tide")), 1_000));
    }
    assert_eq!(board.state("p"), Attention::NeedsYou);
}
