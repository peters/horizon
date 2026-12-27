//! **Clear context** on an away device: one input with its Enter, or a refusal with a reason.

use alacritty_terminal::term::TermMode;
use horizon_conversation::ComposerAction;
use horizon_core::{ClearContextRefusal, ModelSwitchRefusal, PanelAgentState};

use super::super::background_shell::{SyncedAway, synced_away_claude_panel};
use super::super::frame;
use super::super::refused_delivery::{
    composer, cut_for_slow_link, permission_reason, run_until, sent_inputs, slow_link,
};
use super::super::stop_recovery::{empty_claude_screen, permission_claude_screen, working_claude_screen};
use super::{DRAFT, TERMINAL_TEXT, command_list, screen_with_line};

fn ready_pair() -> SyncedAway {
    let mut pair = synced_away_claude_panel();
    pair.show_at_home(empty_claude_screen(), "plan mode on");
    pair.away_app.board.focus(pair.away_panel_id);
    run_until(&mut pair, "the screen on the away device", |pair| {
        let panel = pair.away_app.board.panel(pair.away_panel_id).expect("mirror");
        let terminal = panel.terminal().expect("terminal");
        terminal.mode().contains(TermMode::BRACKETED_PASTE)
    });
    // For one second after an input or a start, the home does not trust an empty field.
    std::thread::sleep(std::time::Duration::from_millis(1_100));
    let composers = &mut pair.away_app.panel_render_caches.conversation_composers;
    let composer = composers.get_mut(&pair.away_panel_id).expect("composer");
    composer.draft.set_text(DRAFT).expect("draft");
    pair
}

fn clear(pair: &mut SyncedAway) {
    let waits = PanelAgentState::WaitingForInput;
    let panel = pair.away_panel_id;
    pair.away_app
        .execute_composer_actions(&pair.away_ctx, panel, vec![ComposerAction::ClearContext], waits);
}

fn interrupt(pair: &mut SyncedAway) {
    let works = PanelAgentState::Working;
    let panel = pair.away_panel_id;
    pair.away_app
        .execute_composer_actions(&pair.away_ctx, panel, vec![ComposerAction::Interrupt], works);
}

fn is_clearing(pair: &SyncedAway) -> bool {
    pair.away_app.is_clearing_context(pair.away_panel_id)
}

fn run_until_ended(pair: &mut SyncedAway) {
    run_until(pair, "the result of the clear", |pair| !is_clearing(pair));
    assert!(!composer(pair).clear_running());
    assert_eq!(composer(pair).draft.text, DRAFT);
}

#[test]
fn sync_clear_context_goes_as_one_input_with_its_enter_and_the_draft_stays() {
    let mut pair = ready_pair();
    let before = sent_inputs(&pair);
    clear(&mut pair);
    assert!(is_clearing(&pair), "{:?}", composer(&pair).submit_error());
    run_until(&mut pair, "the command at the home", |pair| {
        assert!(is_clearing(pair), "{:?}", composer(pair).submit_error());
        pair.typed_at_home().contains("/clear")
    });
    assert!(
        !pair.typed_at_home().contains('\r'),
        "no Enter before the field shows the command"
    );
    pair.show_at_home(&command_list(), "/clear");
    run_until_ended(&mut pair);
    assert_eq!(composer(&pair).submit_error(), None);
    assert_eq!(sent_inputs(&pair), before + 1);
    let typed = pair.typed_at_home();
    assert_eq!(typed.matches("/clear").count(), 1);
    assert_eq!(typed.matches('\r').count(), 1);
    let recoveries = &pair.away_app.stop_prompt_recoveries;
    assert!(!recoveries.contains_key(&pair.away_panel_id));
}

/// The home would write Escape directly after its Enter, and the command would come back into the field.
#[test]
fn sync_clear_context_on_its_way_lets_no_stop_out() {
    let mut pair = ready_pair();
    clear(&mut pair);
    run_until(&mut pair, "the command at the home", |pair| {
        pair.typed_at_home().contains("/clear")
    });
    let sent = sent_inputs(&pair);
    interrupt(&mut pair);
    assert_eq!(sent_inputs(&pair), sent);
    let error = composer(&pair).submit_error().expect("a reason").to_owned();
    assert!(error.contains("Stop has no effect now"), "{error}");
    pair.show_at_home(&command_list(), "/clear");
    run_until_ended(&mut pair);
    interrupt(&mut pair);
    assert_eq!(sent_inputs(&pair), sent, "directly after the Enter");
    let typed = pair.typed_at_home();
    assert!(typed.ends_with('\r'), "{typed:?}");
}

#[test]
fn sync_clear_context_with_a_text_in_the_field_of_the_home_types_nothing() {
    let mut pair = ready_pair();
    slow_link(&mut pair);
    pair.show_at_home(&screen_with_line(TERMINAL_TEXT), TERMINAL_TEXT);
    let before = sent_inputs(&pair);
    clear(&mut pair);
    assert!(is_clearing(&pair), "{:?}", composer(&pair).submit_error());
    run_until_ended(&mut pair);
    assert!(composer(&pair).submit_error().is_some());
    assert_eq!(pair.typed_at_home(), "");
    assert_eq!(sent_inputs(&pair), before + 1, "nothing goes out again");
}

#[test]
fn sync_clear_context_refused_by_a_prompt_of_the_home_shows_that_reason() {
    let mut pair = ready_pair();
    slow_link(&mut pair);
    pair.show_at_home(permission_claude_screen(), "Esc to cancel");
    clear(&mut pair);
    assert!(is_clearing(&pair), "{:?}", composer(&pair).submit_error());
    run_until_ended(&mut pair);
    let error = composer(&pair).submit_error().expect("the reason").to_owned();
    assert!(error.contains(permission_reason().trim_end_matches('.')), "{error}");
    assert!(error.starts_with("The context was not cleared: "), "{error}");
    assert_eq!(pair.typed_at_home(), "");
}

#[test]
fn sync_clear_context_never_queues_behind_the_work_of_the_home() {
    let mut pair = ready_pair();
    slow_link(&mut pair);
    pair.show_at_home(working_claude_screen(), "esc to interrupt");
    clear(&mut pair);
    run_until_ended(&mut pair);
    assert!(composer(&pair).submit_error().is_some());
    assert_eq!(pair.typed_at_home(), "");
}

#[test]
fn sync_clear_context_for_a_home_that_takes_two_inputs_sends_nothing() {
    let mut pair = ready_pair();
    pair.use_two_inputs();
    let before = sent_inputs(&pair);
    clear(&mut pair);
    assert!(!is_clearing(&pair));
    let reason = ClearContextRefusal::HomeCannotClear.message();
    assert_eq!(composer(&pair).submit_error(), Some(reason));
    assert_eq!(sent_inputs(&pair), before);
    assert_eq!(composer(&pair).draft.text, DRAFT);
}

#[test]
fn sync_clear_context_is_refused_when_the_home_is_offline_or_the_agent_works() {
    let mut pair = ready_pair();
    let before = sent_inputs(&pair);
    let (panel, action) = (pair.away_panel_id, vec![ComposerAction::ClearContext]);
    pair.away_app
        .execute_composer_actions(&pair.away_ctx, panel, action, PanelAgentState::Working);
    let busy = ClearContextRefusal::NotWaiting(ModelSwitchRefusal::AgentBusy);
    assert_eq!(composer(&pair).submit_error(), Some(busy.message()));

    cut_for_slow_link(&mut pair, 1_000);
    clear(&mut pair);
    assert!(!is_clearing(&pair));
    let offline = ClearContextRefusal::HomeOffline.message();
    assert_eq!(composer(&pair).submit_error(), Some(offline));
    assert_eq!(sent_inputs(&pair), before);
    assert_eq!(composer(&pair).draft.text, DRAFT);
}

#[test]
fn sync_clear_context_without_a_result_ends_as_unknown_and_is_not_sent_again() {
    let mut pair = ready_pair();
    slow_link(&mut pair);
    clear(&mut pair);
    let sent = sent_inputs(&pair);
    let subscriber_life = horizon_core::sync::SyncSubscriber::submit_life();
    let late = pair.t0 + subscriber_life + std::time::Duration::from_secs(1);
    let ctx = pair.away_ctx.clone();
    pair.away_app.poll_delayed_composer_writes_at(&ctx, late);
    assert!(!is_clearing(&pair));
    let error = composer(&pair).submit_error().expect("a text").to_owned();
    assert!(error.starts_with("Delivery unknown."), "{error}");
    let _ = frame(&ctx, &mut pair.away_app, Vec::new());
    assert_eq!(sent_inputs(&pair), sent);
    assert_eq!(composer(&pair).draft.text, DRAFT);
}
