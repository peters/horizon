//! The reason of a refused message stays when only the connection ends and comes back (CONV-324).
//!
//! The away device reads the state of the agent from the conversation of the home. Without a connection it reads the
//! terminal of the mirror, and that screen can show another state for the same agent.

use std::time::{Duration, Instant};

use egui::{Key, Modifiers};
use horizon_conversation::ComposerError;
use horizon_core::PanelAgentState;
use horizon_core::sync::SyncSubmitResult;

use super::super::super::conversation_body::current_conversation_doc;
use super::super::background_shell::SyncedAway;
use super::super::refused_delivery::{HANG_LIMIT, composer, cut_for_slow_link, is_online, run_until, slow_link, typed};
use super::super::stop_recovery::{empty_claude_screen, permission_claude_screen, working_claude_screen};
use super::super::{frame, key_press, key_release};
use super::{end, ready_pair, sent_message};
use crate::conversation_composer::delivery::OneInputMessage;

pub(super) const PROMPT: ComposerError = ComposerError::PermissionRequiresChoice;
const OFFLINE: &str = "Draft not queued. Send it when connected.";

/// A message is on its way. Then the program of the home shows `screen`, and both terminals show `text`.
fn message_before(screen: &[u8], text: &str, state_at_home: PanelAgentState) -> (SyncedAway, OneInputMessage) {
    let mut pair = ready_pair();
    slow_link(&mut pair);
    let message = sent_message(&mut pair, "North");
    pair.show_at_home(screen, text);
    run_until(&mut pair, "the screen on the away device", |pair| {
        let panel = pair.away_app.board.panel(pair.away_panel_id).expect("mirror");
        let terminal = panel.terminal().expect("terminal");
        terminal.last_lines_text(40).contains(text) && is_online(pair) && state(pair) == Some(state_at_home)
    });
    draw(&mut pair);
    (pair, message)
}

/// The home refuses a message for an open prompt. It tells no prompt to the away device, so the state is the one of an
/// agent that waits.
///
/// The home shows a prompt only in the terminal, and withdraws the conversation. The terminal can arrive first. After a
/// cut between the two, the panel keeps the earlier page, and its state does not come from the terminal.
pub(super) fn message_to_an_open_prompt() -> (SyncedAway, OneInputMessage) {
    let (mut pair, message) = message_before(
        permission_claude_screen(),
        "Esc to cancel",
        PanelAgentState::WaitingForInput,
    );
    run_until(&mut pair, "the end of the conversation for the prompt", |pair| {
        let panel = pair.away_app.board.panel(pair.away_panel_id).expect("mirror");
        is_online(pair) && current_conversation_doc(panel, &pair.away_app.sync, pair.away_panel_id).is_none()
    });
    draw(&mut pair);
    (pair, message)
}

pub(super) fn state(pair: &SyncedAway) -> Option<PanelAgentState> {
    pair.away_app.live_panel_agent_state(pair.away_panel_id, pair.t0)
}

pub(super) fn draw(pair: &mut SyncedAway) {
    let _ = frame(&pair.away_ctx, &mut pair.away_app, Vec::new());
}

pub(super) fn refuse(pair: &mut SyncedAway, message: OneInputMessage, reason: &ComposerError) {
    end(pair, message, &SyncSubmitResult::NotTyped(reason.to_string()));
    assert_reason_and_draft(pair, reason);
}

/// End the connection, and draw the panel until its state comes from the terminal of the mirror.
pub(super) fn cut(pair: &mut SyncedAway) {
    cut_for_slow_link(pair, 1_000);
    run_until(pair, "the prompt in the terminal of the mirror", |pair| {
        matches!(state(pair), Some(PanelAgentState::PermissionOpen(_)))
    });
    draw(pair);
    assert!(composer(pair).home_offline());
}

/// The new connection is there, and the away device has not drawn the panel since the cut.
fn connect_without_a_draw(pair: &mut SyncedAway) {
    let until = Instant::now() + HANG_LIMIT;
    while !pair.away_app.sync.subscriber().expect("subscriber").is_online() {
        assert!(Instant::now() < until, "waiting for the new connection");
        let _ = frame(&pair.home_ctx, &mut pair.home_app, Vec::new());
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn draw_with_the_new_connection(pair: &mut SyncedAway) {
    run_until(pair, "the new connection", |pair| {
        is_online(pair) && !composer(pair).home_offline()
    });
}

pub(super) fn assert_reason_and_draft(pair: &SyncedAway, reason: &ComposerError) {
    assert_eq!(composer(pair).submit_error(), Some(reason.to_string().as_str()));
    assert_eq!(composer(pair).draft.text, "North");
}

#[test]
fn sync_refusal_that_comes_with_the_new_connection_keeps_its_reason() {
    let (mut pair, message) = message_to_an_open_prompt();
    cut(&mut pair);
    connect_without_a_draw(&mut pair);
    refuse(&mut pair, message, &PROMPT);
    draw_with_the_new_connection(&mut pair);
    assert_eq!(state(&pair), Some(PanelAgentState::WaitingForInput));
    assert_reason_and_draft(&pair, &PROMPT);
}

#[test]
fn sync_refusal_from_before_the_cut_keeps_its_reason() {
    let (mut pair, message) = message_to_an_open_prompt();
    refuse(&mut pair, message, &PROMPT);
    draw(&mut pair);
    cut(&mut pair);
    assert_reason_and_draft(&pair, &PROMPT);
    draw_with_the_new_connection(&mut pair);
    assert_eq!(state(&pair), Some(PanelAgentState::WaitingForInput));
    assert_reason_and_draft(&pair, &PROMPT);
}

/// Press Enter during the break. The break is the reason, and the reason ends with it.
fn assert_offline_reason_ends_with_the_break(pair: &mut SyncedAway) {
    for key in [key_press, key_release] {
        let enter = vec![key(Key::Enter, Modifiers::NONE)];
        let _ = frame(&pair.away_ctx, &mut pair.away_app, enter);
    }
    assert_eq!(composer(pair).submit_error(), Some(OFFLINE));
    draw_with_the_new_connection(pair);
    assert_eq!(state(pair), Some(PanelAgentState::WaitingForInput));
    assert_eq!(composer(pair).submit_error(), None);
    assert_eq!(composer(pair).draft.text, "North");
}

#[test]
fn sync_offline_reason_ends_with_the_break_for_an_agent_that_waits() {
    let mut pair = ready_pair();
    typed(&mut pair, "North");
    cut_for_slow_link(&mut pair, 1_000);
    draw(&mut pair);
    assert!(composer(&pair).home_offline());
    assert_offline_reason_ends_with_the_break(&mut pair);
}

#[test]
fn sync_offline_reason_ends_with_the_break_for_an_open_prompt() {
    let (mut pair, message) = message_to_an_open_prompt();
    refuse(&mut pair, message, &PROMPT);
    draw(&mut pair);
    cut(&mut pair);
    assert_offline_reason_ends_with_the_break(&mut pair);
}

/// The agent ends its turn during the break, so the reason is not true after it.
#[test]
fn sync_refusal_goes_when_the_agent_changed_during_the_break() {
    let (mut pair, message) = message_before(working_claude_screen(), "esc to interrupt", PanelAgentState::Working);
    refuse(&mut pair, message, &ComposerError::AgentBusy);
    draw(&mut pair);
    cut_for_slow_link(&mut pair, 1_000);
    pair.show_at_home(empty_claude_screen(), "plan mode on");
    draw(&mut pair);
    assert!(composer(&pair).home_offline());
    assert_reason_and_draft(&pair, &ComposerError::AgentBusy);
    run_until(&mut pair, "the end of the turn", |pair| {
        !composer(pair).home_offline() && state(pair) == Some(PanelAgentState::WaitingForInput)
    });
    draw(&mut pair);
    assert_eq!(composer(&pair).submit_error(), None);
    assert_eq!(composer(&pair).draft.text, "North");
}
