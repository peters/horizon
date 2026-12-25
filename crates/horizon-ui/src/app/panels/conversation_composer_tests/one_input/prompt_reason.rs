//! A reason that names an open prompt goes when no prompt is open (CONV-327).

use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers};
use horizon_conversation::ComposerError;
use horizon_core::sync::{RemoteConversationSnapshot, RemoteConversationStatus, SyncSubmitResult};
use horizon_core::{PanelAgentState, PanelKind};

use super::super::background_shell::SyncedAway;
use super::super::refused_delivery::{composer, cut_for_slow_link, is_online, run_until, slow_link};
use super::super::stop_recovery::{empty_claude_screen, feed_screen, permission_claude_screen, working_claude_screen};
use super::super::{
    add_capturing_panel, app_with_flag, frame, key_press, key_release, wait_for_conversation, wait_for_doc,
};
use super::reason_after_cut::{PROMPT, assert_reason_and_draft, cut, draw, message_to_an_open_prompt, refuse, state};
use super::{UNKNOWN, end, ready_pair, sent_message};
use crate::app::panels::conversation_body::current_conversation_doc;
use crate::conversation_composer::ComposerWidgetState;
use crate::conversation_composer::delivery::OneInputMessage;

fn refused_for_a_prompt() -> SyncedAway {
    let (mut pair, message) = message_to_an_open_prompt();
    refuse(&mut pair, message, &PROMPT);
    draw(&mut pair);
    assert_reason_and_draft(&pair, &PROMPT);
    pair
}

fn has_conversation(pair: &SyncedAway) -> bool {
    let panel = pair.away_app.board.panel(pair.away_panel_id).expect("mirror");
    current_conversation_doc(panel, &pair.away_app.sync, pair.away_panel_id).is_some()
}

/// The last answer of the home about the conversation. It stays during a break.
fn from_home(pair: &SyncedAway) -> RemoteConversationSnapshot {
    let sync = &pair.away_app.sync;
    let (node, remote) = sync.remote_panel_key(pair.away_panel_id).expect("a mirror");
    let subscriber = sync.subscriber().expect("subscriber");
    let last = subscriber.remote_conversation(&node, &remote);
    last.expect("an answer of the home")
}

/// This number grows when the home withdraws the conversation, also when no conversation was there.
fn withdrawals(pair: &SyncedAway) -> u64 {
    from_home(pair).history_generation
}

/// The new connection is there, and the home told on it that a prompt is open. The reason shows in each frame until
/// then.
fn connect_to_an_open_prompt(pair: &mut SyncedAway) {
    let before = withdrawals(pair);
    run_until(pair, "the open prompt on the new connection", |pair| {
        assert_reason_and_draft(pair, &PROMPT);
        is_online(pair) && !has_conversation(pair) && withdrawals(pair) > before
    });
    draw(pair);
    assert!(!has_conversation(pair));
    assert_reason_and_draft(pair, &PROMPT);
}

/// The program at the home shows `screen`, and the away device has the conversation again.
fn answer_at_home(pair: &mut SyncedAway, screen: &[u8], text: &str, next: PanelAgentState) {
    pair.show_at_home(screen, text);
    run_until(pair, "the conversation after the prompt", |pair| {
        is_online(pair) && state(pair) == Some(next) && has_conversation(pair)
    });
    draw(pair);
}

#[test]
fn sync_prompt_reason_goes_when_the_agent_works_after_the_answer() {
    let mut pair = refused_for_a_prompt();
    answer_at_home(
        &mut pair,
        working_claude_screen(),
        "esc to interrupt",
        PanelAgentState::Working,
    );
    assert_eq!(composer(&pair).submit_error(), None);
    assert_eq!(composer(&pair).draft.text, "North");
}

#[test]
fn sync_prompt_reason_goes_when_the_agent_waits_after_the_answer() {
    let mut pair = refused_for_a_prompt();
    answer_at_home(
        &mut pair,
        empty_claude_screen(),
        "plan mode on",
        PanelAgentState::WaitingForInput,
    );
    assert_eq!(composer(&pair).submit_error(), None);
    assert_eq!(composer(&pair).draft.text, "North");
}

/// The person can read the answer in the terminal of the mirror, and the page of the home comes only with the connection.
#[test]
fn sync_prompt_reason_goes_after_a_break_that_hid_the_answer() {
    let mut pair = refused_for_a_prompt();
    cut(&mut pair);
    pair.show_at_home(empty_claude_screen(), "plan mode on");
    draw(&mut pair);
    assert!(composer(&pair).home_offline());
    assert_reason_and_draft(&pair, &PROMPT);
    run_until(&mut pair, "the conversation after the prompt", |pair| {
        is_online(pair) && !composer(pair).home_offline() && has_conversation(pair)
    });
    draw(&mut pair);
    assert_eq!(composer(&pair).submit_error(), None);
    assert_eq!(composer(&pair).draft.text, "North");
}

#[test]
fn sync_prompt_reason_stays_after_a_break_while_the_prompt_is_open() {
    let mut pair = refused_for_a_prompt();
    cut(&mut pair);
    connect_to_an_open_prompt(&mut pair);
    answer_at_home(
        &mut pair,
        working_claude_screen(),
        "esc to interrupt",
        PanelAgentState::Working,
    );
    assert_eq!(composer(&pair).submit_error(), None);
    assert_eq!(composer(&pair).draft.text, "North");
}

/// The panel still has the page from before the prompt when the connection ends, and also when it comes back.
#[test]
fn sync_prompt_reason_stays_when_the_break_comes_before_the_prompt() {
    let mut pair = ready_pair();
    slow_link(&mut pair);
    let message = sent_message(&mut pair, "North");
    refuse(&mut pair, message, &PROMPT);
    cut_for_slow_link(&mut pair, 1_000);
    pair.show_at_home(permission_claude_screen(), "Esc to cancel");
    draw(&mut pair);
    assert!(composer(&pair).home_offline());
    assert!(matches!(from_home(&pair).status, RemoteConversationStatus::Document(_)));
    connect_to_an_open_prompt(&mut pair);
    answer_at_home(
        &mut pair,
        working_claude_screen(),
        "esc to interrupt",
        PanelAgentState::Working,
    );
    assert_eq!(composer(&pair).submit_error(), None);
    assert_eq!(composer(&pair).draft.text, "North");
}

/// The answer to the message can come before the home withdraws the conversation. The page from before the prompt is no
/// proof that the prompt closed.
#[test]
fn sync_prompt_reason_that_comes_before_the_prompt_stays_until_the_answer() {
    let mut pair = ready_pair();
    slow_link(&mut pair);
    let message = sent_message(&mut pair, "North");
    refuse(&mut pair, message, &PROMPT);
    assert!(has_conversation(&pair));
    draw(&mut pair);
    assert_reason_and_draft(&pair, &PROMPT);

    pair.show_at_home(permission_claude_screen(), "Esc to cancel");
    run_until(&mut pair, "the end of the conversation for the prompt", |pair| {
        is_online(pair) && !has_conversation(pair)
    });
    draw(&mut pair);
    assert_reason_and_draft(&pair, &PROMPT);

    answer_at_home(
        &mut pair,
        working_claude_screen(),
        "esc to interrupt",
        PanelAgentState::Working,
    );
    assert_eq!(composer(&pair).submit_error(), None);
    assert_eq!(composer(&pair).draft.text, "North");
}

#[test]
fn sync_second_prompt_directly_after_the_first_keeps_the_reason() {
    let mut pair = refused_for_a_prompt();
    let first = String::from_utf8(permission_claude_screen().to_vec()).expect("text");
    let second = first.replace("build_dir", "cache_dir");
    assert_ne!(first, second);
    pair.show_at_home(second.as_bytes(), "cache_dir");
    run_until(&mut pair, "the second prompt on the away device", |pair| {
        let panel = pair.away_app.board.panel(pair.away_panel_id).expect("mirror");
        let terminal = panel.terminal().expect("terminal");
        is_online(pair) && terminal.last_lines_text(40).contains("cache_dir")
    });
    draw(&mut pair);
    assert!(!has_conversation(&pair));
    assert_reason_and_draft(&pair, &PROMPT);
}

/// A reason that names no open prompt is still true when the prompt closes, so it has the rules from before.
fn assert_other_reason_stays(reason: &str, set: impl FnOnce(&mut SyncedAway, OneInputMessage)) {
    let (mut pair, message) = message_to_an_open_prompt();
    set(&mut pair, message);
    draw(&mut pair);
    assert_eq!(composer(&pair).submit_error(), Some(reason));
    let draft = composer(&pair).draft.text.clone();
    assert!(!draft.is_empty());
    answer_at_home(
        &mut pair,
        working_claude_screen(),
        "esc to interrupt",
        PanelAgentState::Working,
    );
    assert_eq!(composer(&pair).submit_error(), Some(reason));
    assert_eq!(composer(&pair).draft.text, draft);
}

fn assert_other_refusal_stays(reason: &str) {
    assert_other_reason_stays(reason, |pair, message| {
        end(pair, message, &SyncSubmitResult::NotTyped(reason.to_owned()));
    });
}

#[test]
fn sync_unknown_delivery_stays_when_the_agent_works_after_the_answer() {
    assert_other_reason_stays(UNKNOWN, |pair, message| {
        next_draft(pair);
        end(pair, message, &SyncSubmitResult::Unknown);
    });
}

#[test]
fn sync_other_text_in_the_input_field_stays_when_the_agent_works_after_the_answer() {
    assert_other_refusal_stays(&ComposerError::TerminalInputNotEmpty.to_string());
}

#[test]
fn sync_too_many_files_stays_when_the_agent_works_after_the_answer() {
    assert_other_refusal_stays(&ComposerError::TooManyAttachments { count: 11, max: 10 }.to_string());
}

#[test]
fn sync_picture_that_timed_out_stays_when_the_agent_works_after_the_answer() {
    assert_other_reason_stays(
        "A picture or a file timed out. Check the draft before sending.",
        |pair, _message| {
            let ctx = pair.away_ctx.clone();
            let field = next_draft(pair);
            field.expect_attachment(&ctx, 17);
            field.expire_attachments_at(Instant::now() + Duration::from_secs(15));
        },
    );
}

/// The home tells only the text, so a prompt text of another version is a text like all others.
#[test]
fn sync_unknown_text_for_a_prompt_stays_when_the_agent_works_after_the_answer() {
    assert_other_refusal_stays("answer the prompt first");
}

fn next_draft(pair: &mut SyncedAway) -> &mut ComposerWidgetState {
    let composers = &mut pair.away_app.panel_render_caches.conversation_composers;
    let field = composers.get_mut(&pair.away_panel_id).expect("composer");
    field.draft.set_text("West").expect("short text");
    field
}

#[test]
fn local_prompt_reason_goes_when_the_agent_works_after_the_answer() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (id, _writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        empty_claude_screen(),
        [40.0, 40.0],
        [440.0, 460.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, id);
    let _ = frame(&ctx, &mut app, vec![Event::Text("North".into())]);
    feed_screen(&app, id, permission_claude_screen());
    let _ = wait_for_conversation(&ctx, &mut app, id, "the prompt", |conv| {
        conv.current().is_some_and(|doc| doc.permission_prompt.is_some())
    });
    for key in [key_press, key_release] {
        let _ = frame(&ctx, &mut app, vec![key(Key::Enter, Modifiers::NONE)]);
    }
    let reason = PROMPT.to_string();
    let composer = &app.panel_render_caches.conversation_composers[&id];
    assert_eq!(composer.submit_error(), Some(reason.as_str()));

    feed_screen(&app, id, working_claude_screen());
    let _ = wait_for_conversation(&ctx, &mut app, id, "the work", |conv| {
        conv.current().is_some_and(|doc| doc.permission_prompt.is_none())
    });
    let composer = &app.panel_render_caches.conversation_composers[&id];
    assert_eq!(composer.submit_error(), None);
    assert_eq!(composer.draft.text, "North");
}
