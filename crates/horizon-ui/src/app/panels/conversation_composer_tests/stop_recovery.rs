//! End-to-end desktop `HorizonApp` tests for Stop restored-prompt recovery
//! (Cases a and d) and the general non-empty terminal input-field send guard.

use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers, PointerButton};
use horizon_conversation::{AgentInputField, ComposerAction, ComposerError, PROMPT_SUBMIT_ENTER_DELAY};
use horizon_core::{PanelAgentState, PanelKind, PanelView, STOP_CLEAR_BYTE, STOP_CLEAR_OBSERVE_STEP};

use crate::terminal_widget::set_test_stop_guard_now;

use super::{add_capturing_panel, app_with_flag, frame, key_press, take_writes, wait_for_conversation, wait_for_doc};

const CLAUDE_STOP_A_FIXTURE: &str =
    include_str!("../../../../../horizon-conversation/tests/fixtures/terminal/claude-stop-a-before-reply.txt");
const CLAUDE_STOP_D_FIXTURE: &str =
    include_str!("../../../../../horizon-conversation/tests/fixtures/terminal/claude-stop-d-queued.txt");
const CLAUDE_MQ_OPEN_FIXTURE: &str =
    include_str!("../../../../../horizon-conversation/tests/fixtures/terminal/claude-question-mq-open.txt");

fn decode_fixture(raw: &str) -> Vec<u8> {
    raw.replace("\\x1b", "\x1b").replace('\n', "\r\n").into_bytes()
}

pub(super) fn empty_claude_screen() -> &'static [u8] {
    concat!(
        "\x1b[?2004h\x1b[2J\x1b[H\x1b[39m● Previous reply\r\n\r\n",
        "\x1b[38;2;136;136;136m────────────────────────────────────────────────────────\r\n",
        "\x1b[39m❯\u{00A0}\r\n",
        "\x1b[38;2;136;136;136m────────────────────────────────────────────────────────\r\n",
        "\x1b[39m  ⏸ plan mode on (shift+tab to cycle)\r\n"
    )
    .as_bytes()
}

pub(super) fn working_claude_screen() -> &'static [u8] {
    concat!(
        "\x1b[?2004h\x1b[2J\x1b[H\x1b[39m❯ Write a 50-line essay about coastal kelp forests.\r\n\r\n",
        "\x1b[38;2;153;153;153m✻ Thinking… (esc to interrupt)\x1b[39m\r\n\r\n",
        "\x1b[38;2;136;136;136m────────────────────────────────────────────────────────\r\n",
        "\x1b[39m❯\u{00A0}\r\n",
        "\x1b[38;2;136;136;136m────────────────────────────────────────────────────────\r\n",
        "\x1b[39m  ⏸ plan mode on (shift+tab to cycle)\r\n"
    )
    .as_bytes()
}

#[test]
fn desktop_stop_case_a_moves_restored_prompt_to_empty_composer_and_clears_terminal_field() {
    let (_tmp, ctx, mut app) = app_with_flag(true);
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        empty_claude_screen(),
        [40.0, 40.0],
        [900.0, 700.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);

    // Send prompt from composer.
    let prompt = "Write a 50-line essay about coastal kelp forests.";
    let _ = frame(&ctx, &mut app, vec![Event::Text(prompt.to_owned())]);
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let t_send = Instant::now();
    let initial = take_writes(&writes);
    assert_eq!(initial, vec![format!("\x1b[200~{prompt}\x1b[201~").into_bytes()]);
    app.poll_delayed_composer_writes_at(&ctx, t_send + PROMPT_SUBMIT_ENTER_DELAY + Duration::from_millis(5));
    assert_eq!(take_writes(&writes), vec![b"\r".to_vec()]);

    // Agent enters Working state before replying; person presses Esc (Stop).
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(working_claude_screen());
    let _ = wait_for_conversation(&ctx, &mut app, panel_id, "working status", |conv| {
        conv.current()
            .and_then(|d| d.status.as_ref().map(horizon_conversation::StatusLine::is_active_work))
            .unwrap_or(false)
    });
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Escape, Modifiers::NONE)]);
    assert_eq!(take_writes(&writes), vec![b"\x1b".to_vec()]);

    // Real Claude Code recording: prompt is restored into Claude's input box.
    // The normal frame loop inside `wait_for_conversation` automatically
    // observes the restored prompt, moves it to the empty composer, and writes
    // the first bounded Ctrl-U batch.
    let mut restored = b"\x1b[2J\x1b[H".to_vec();
    restored.extend_from_slice(&decode_fixture(CLAUDE_STOP_A_FIXTURE));
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(&restored);
    let _ = wait_for_conversation(&ctx, &mut app, panel_id, "restored input field", |conv| {
        conv.input_field().is_non_empty()
    });

    assert_eq!(take_writes(&writes), vec![vec![STOP_CLEAR_BYTE; 2]]);

    // Composer received the stopped prompt back as its draft.
    let composer = app
        .panel_render_caches
        .conversation_composers
        .get(&panel_id)
        .expect("composer");
    assert_eq!(composer.draft.text, prompt);
    assert!(composer.stashed_stopped_draft().is_none());

    // Screen confirms empty -> recovery completes without extra Ctrl-U writes.
    let t_obs = Instant::now();
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(empty_claude_screen());
    let _ = wait_for_conversation(&ctx, &mut app, panel_id, "empty input field", |conv| {
        *conv.input_field() == AgentInputField::Empty
    });
    app.poll_stop_recoveries_at(&ctx, t_obs + STOP_CLEAR_OBSERVE_STEP);
    assert!(take_writes(&writes).is_empty());
}

#[test]
fn desktop_stop_case_d_preserves_next_draft_stashes_stopped_prompt_and_swaps_without_loss() {
    let (_tmp, ctx, mut app) = app_with_flag(true);
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        empty_claude_screen(),
        [40.0, 40.0],
        [900.0, 700.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);

    let prompt = "Write a 35-line rhyming poem about tide pools.";
    let _ = frame(&ctx, &mut app, vec![Event::Text(prompt.to_owned())]);
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let t_send = Instant::now();
    let _ = take_writes(&writes);
    app.poll_delayed_composer_writes_at(&ctx, t_send + PROMPT_SUBMIT_ENTER_DELAY + Duration::from_millis(5));
    let _ = take_writes(&writes);

    // Agent is working; person drafts next message and clicks Stop (Interrupt).
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(working_claude_screen());
    let _ = wait_for_conversation(&ctx, &mut app, panel_id, "working status", |conv| {
        conv.current()
            .and_then(|d| d.status.as_ref().map(horizon_conversation::StatusLine::is_active_work))
            .unwrap_or(false)
    });
    let _ = frame(&ctx, &mut app, vec![Event::Text("Reply with just NEXT_D.".to_owned())]);
    app.execute_composer_actions(
        &ctx,
        panel_id,
        vec![ComposerAction::Interrupt],
        PanelAgentState::Working,
    );
    assert_eq!(take_writes(&writes), vec![b"\x1b".to_vec()]);

    // Real Claude Code Case (d) recording: prompt restored into Claude's input box.
    let mut restored = b"\x1b[2J\x1b[H".to_vec();
    restored.extend_from_slice(&decode_fixture(CLAUDE_STOP_D_FIXTURE));
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(&restored);
    let _ = wait_for_conversation(&ctx, &mut app, panel_id, "restored input field", |conv| {
        conv.input_field().is_non_empty()
    });

    assert_eq!(take_writes(&writes), vec![vec![STOP_CLEAR_BYTE; 2]]);

    // Existing draft is preserved untouched; stopped prompt is stashed (never merged silently).
    let composer = app
        .panel_render_caches
        .conversation_composers
        .get_mut(&panel_id)
        .expect("composer");
    assert_eq!(composer.draft.text, "Reply with just NEXT_D.");
    assert_eq!(composer.stashed_stopped_draft().map(|d| d.text.as_str()), Some(prompt));

    // Swapping exchanges the two drafts without losing either.
    composer.swap_stashed_stopped_draft();
    assert_eq!(composer.draft.text, prompt);
    assert_eq!(
        composer.stashed_stopped_draft().map(|d| d.text.as_str()),
        Some("Reply with just NEXT_D.")
    );
}

#[test]
fn desktop_composer_refuses_send_when_terminal_input_field_holds_foreign_text() {
    let foreign_screen = concat!(
        "\x1b[?2004h\x1b[39m● Previous reply\r\n\r\n",
        "\x1b[38;2;136;136;136m────────────────────────────────────────────────────────\r\n",
        "\x1b[39m❯\u{00A0}typed directly in terminal\r\n",
        "\x1b[38;2;136;136;136m────────────────────────────────────────────────────────\r\n",
        "\x1b[39m  ⏸ plan mode on (shift+tab to cycle)\r\n"
    )
    .as_bytes();
    let (_tmp, ctx, mut app) = app_with_flag(true);
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        foreign_screen,
        [40.0, 40.0],
        [900.0, 700.0],
    );
    let _ = wait_for_conversation(&ctx, &mut app, panel_id, "foreign input field", |conv| {
        conv.current().is_some() && conv.input_field().is_non_empty()
    });

    let _ = frame(&ctx, &mut app, vec![Event::Text("Composer message".to_owned())]);
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);

    assert!(
        take_writes(&writes).is_empty(),
        "must never concatenate onto foreign text in the agent's input field"
    );
    let composer = app
        .panel_render_caches
        .conversation_composers
        .get(&panel_id)
        .expect("composer");
    assert_eq!(composer.draft.text, "Composer message");
    assert_eq!(
        composer.submit_error(),
        Some(ComposerError::TerminalInputNotEmpty.to_string().as_str())
    );
}

#[test]
fn desktop_stop_while_question_open_does_not_start_recovery() {
    let (_tmp, ctx, mut app) = app_with_flag(true);
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        empty_claude_screen(),
        [40.0, 40.0],
        [900.0, 700.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);

    // Send a prompt so stop_prompt_recoveries remembers last_sent_text.
    let prompt = "Write a 50-line essay about coastal kelp forests.";
    let _ = frame(&ctx, &mut app, vec![Event::Text(prompt.to_owned())]);
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let t_send = Instant::now();
    let _ = take_writes(&writes);
    app.poll_delayed_composer_writes_at(&ctx, t_send + PROMPT_SUBMIT_ENTER_DELAY + Duration::from_millis(5));
    let _ = take_writes(&writes);

    // Agent opens a recorded multi-question form.
    let mut mq_screen = b"\x1b[2J\x1b[H".to_vec();
    mq_screen.extend_from_slice(&decode_fixture(CLAUDE_MQ_OPEN_FIXTURE));
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(&mq_screen);
    let _ = wait_for_conversation(&ctx, &mut app, panel_id, "multi-question open", |conv| {
        horizon_core::active_question(conv.current().as_deref()).is_some()
            && *conv.input_field() == AgentInputField::Unavailable
    });

    let doc = app.board.panel(panel_id).expect("panel").conversation().current();
    let state = horizon_core::derive_agent_state(doc.as_deref(), true, false);
    assert!(matches!(state, PanelAgentState::QuestionOpen(_)));

    // Clicking Stop while the question is open sends Esc to cancel the card,
    // but must NOT arm restored-prompt recovery.
    app.execute_composer_actions(&ctx, panel_id, vec![ComposerAction::Interrupt], state);
    assert_eq!(take_writes(&writes), vec![b"\x1b".to_vec()]);
    assert!(
        !app.stop_prompt_recoveries
            .get(&panel_id)
            .is_some_and(horizon_core::StopPromptRecovery::is_active),
        "Stop while QuestionOpen must not start recovery"
    );

    // Even if the restored prompt later appears on screen, no Ctrl-U is sent.
    let mut restored = b"\x1b[2J\x1b[H".to_vec();
    restored.extend_from_slice(&decode_fixture(CLAUDE_STOP_A_FIXTURE));
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(&restored);
    let _ = wait_for_conversation(&ctx, &mut app, panel_id, "restored input field", |conv| {
        conv.input_field().is_non_empty()
    });
    app.poll_stop_recoveries_at(&ctx, Instant::now() + STOP_CLEAR_OBSERVE_STEP);
    assert!(take_writes(&writes).is_empty());
}

#[test]
fn restored_stopped_prompt_stays_inert_in_desktop_composer_until_person_sends() {
    let (_tmp, ctx, mut app) = app_with_flag(true);
    let t_guard = Instant::now();
    set_test_stop_guard_now(&ctx, Some(t_guard));
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        empty_claude_screen(),
        [40.0, 40.0],
        [900.0, 700.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);

    let prompt = "Write a 50-line essay about coastal kelp forests.";
    let _ = frame(&ctx, &mut app, vec![Event::Text(prompt.to_owned())]);
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let t_send = Instant::now();
    let _ = take_writes(&writes);
    app.poll_delayed_composer_writes_at(&ctx, t_send + PROMPT_SUBMIT_ENTER_DELAY + Duration::from_millis(5));
    let _ = take_writes(&writes);

    // Enter Working, press Esc (Stop), and observe the restored prompt.
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(working_claude_screen());
    let _ = wait_for_conversation(&ctx, &mut app, panel_id, "working status", |conv| {
        conv.current()
            .and_then(|d| d.status.as_ref().map(horizon_conversation::StatusLine::is_active_work))
            .unwrap_or(false)
    });
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Escape, Modifiers::NONE)]);
    assert_eq!(take_writes(&writes), vec![b"\x1b".to_vec()]);

    let mut restored = b"\x1b[2J\x1b[H".to_vec();
    restored.extend_from_slice(&decode_fixture(CLAUDE_STOP_A_FIXTURE));
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(&restored);
    let _ = wait_for_conversation(&ctx, &mut app, panel_id, "restored input field", |conv| {
        conv.input_field().is_non_empty()
    });
    assert_eq!(take_writes(&writes), vec![vec![STOP_CLEAR_BYTE; 2]]);

    // Screen confirms empty; run several idle frames and delayed polls without user action.
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(empty_claude_screen());
    let _ = wait_for_conversation(&ctx, &mut app, panel_id, "empty input field", |conv| {
        *conv.input_field() == AgentInputField::Empty
    });
    let t_idle = Instant::now();
    for step in 1..=5 {
        let _ = frame(&ctx, &mut app, Vec::new());
        app.poll_delayed_composer_writes_at(
            &ctx,
            t_idle + PROMPT_SUBMIT_ENTER_DELAY + Duration::from_millis(step * 100),
        );
    }
    assert!(
        take_writes(&writes).is_empty(),
        "restored prompt must stay inert in the composer until the person explicitly sends it"
    );
    let composer = app
        .panel_render_caches
        .conversation_composers
        .get(&panel_id)
        .expect("composer");
    assert_eq!(composer.draft.text, prompt);

    // Pressing Enter inside the Stop window keeps the restored prompt inert
    // (preventing accidental immediate re-send); once the person edits or the
    // Stop window ends, pressing Enter sends it.
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    assert!(
        take_writes(&writes).is_empty(),
        "Enter inside the Stop window must not re-send a restored prompt"
    );
    set_test_stop_guard_now(&ctx, Some(t_guard + horizon_core::STOP_POST_COOLDOWN));
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    assert_eq!(
        take_writes(&writes),
        vec![format!("\x1b[200~{prompt}\x1b[201~").into_bytes()]
    );
}

fn submit_current_draft_and_enter_working(
    ctx: &egui::Context,
    app: &mut crate::app::HorizonApp,
    panel_id: horizon_core::PanelId,
    writes: &std::sync::Arc<std::sync::Mutex<Vec<Vec<u8>>>>,
) {
    let _ = frame(ctx, app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let t_send = Instant::now();
    let _ = take_writes(writes);
    app.poll_delayed_composer_writes_at(ctx, t_send + PROMPT_SUBMIT_ENTER_DELAY + Duration::from_millis(5));
    let _ = take_writes(writes);

    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(working_claude_screen());
    let _ = wait_for_conversation(ctx, app, panel_id, "working status", |conv| {
        conv.current()
            .and_then(|d| d.status.as_ref().map(horizon_conversation::StatusLine::is_active_work))
            .unwrap_or(false)
    });
}

#[test]
fn desktop_stop_swap_send_stop_and_dismiss_never_loses_unsent_draft() {
    let (_tmp, ctx, mut app) = app_with_flag(true);
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        empty_claude_screen(),
        [40.0, 40.0],
        [900.0, 700.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);

    // 1. Send prompt A, agent enters Working, person types unsent draft D, presses Stop (Case d).
    let prompt_a = "Write a 35-line rhyming poem about tide pools.";
    let draft_d = "Unsent draft D with notes.";
    let _ = frame(&ctx, &mut app, vec![Event::Text(prompt_a.to_owned())]);
    submit_current_draft_and_enter_working(&ctx, &mut app, panel_id, &writes);
    let _ = frame(&ctx, &mut app, vec![Event::Text(draft_d.to_owned())]);
    app.execute_composer_actions(
        &ctx,
        panel_id,
        vec![ComposerAction::Interrupt],
        PanelAgentState::Working,
    );
    let _ = take_writes(&writes);

    let mut restored_d = b"\x1b[2J\x1b[H".to_vec();
    restored_d.extend_from_slice(&decode_fixture(CLAUDE_STOP_D_FIXTURE));
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(&restored_d);
    let _ = wait_for_conversation(&ctx, &mut app, panel_id, "restored prompt A", |conv| {
        conv.input_field().is_non_empty()
    });
    let _ = take_writes(&writes);

    // 2. Person clicks Swap into draft: draft becomes A, stash becomes SwappedDraft(D).
    let composer = app
        .panel_render_caches
        .conversation_composers
        .get_mut(&panel_id)
        .expect("composer");
    assert_eq!(composer.draft.text, draft_d);
    composer.swap_stashed_stopped_draft();
    assert_eq!(composer.draft.text, prompt_a);
    assert!(composer.recovery_stash().is_swapped_draft());
    assert_eq!(composer.stashed_stopped_draft().map(|d| d.text.as_str()), Some(draft_d));

    // Confirm terminal field cleared.
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(empty_claude_screen());
    let _ = wait_for_conversation(&ctx, &mut app, panel_id, "empty field", |conv| {
        *conv.input_field() == AgentInputField::Empty
    });

    // 3. Person sends A and presses Stop again before any reply (Case a recovery).
    submit_current_draft_and_enter_working(&ctx, &mut app, panel_id, &writes);
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Escape, Modifiers::NONE)]);
    let _ = take_writes(&writes);

    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(&restored_d);
    let _ = wait_for_conversation(&ctx, &mut app, panel_id, "restored prompt A again", |conv| {
        conv.input_field().is_non_empty()
    });
    let _ = take_writes(&writes);

    // Draft A is back in the editor AND unsent draft D is still preserved in the stash.
    let composer = app
        .panel_render_caches
        .conversation_composers
        .get_mut(&panel_id)
        .expect("composer");
    assert_eq!(composer.draft.text, prompt_a);
    assert!(composer.recovery_stash().is_swapped_draft());
    assert_eq!(
        composer.stashed_stopped_draft().map(|d| d.text.as_str()),
        Some(draft_d),
        "Case a recovery must never drop a swapped-out person draft"
    );

    // 4. Case d recovery while SwappedDraft(D) is held must also preserve D and record prompt in history.
    composer.recover_stopped_prompt("Second stopped prompt B".to_owned(), None);
    assert_eq!(composer.draft.text, prompt_a);
    assert_eq!(composer.stashed_stopped_draft().map(|d| d.text.as_str()), Some(draft_d));

    // 5. Dismiss on SwappedDraft(D) moves D into prompt history instead of dropping it.
    composer.dismiss_stashed_stopped_draft();
    assert!(composer.stashed_stopped_draft().is_none());
    assert_eq!(composer.history.step_prev(""), Some(draft_d));
}

#[test]
fn desktop_stop_swapped_draft_survives_panel_restart_and_cancels_stale_recovery() {
    let (_tmp, ctx, mut app) = app_with_flag(true);
    let (panel_id, _writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        empty_claude_screen(),
        [40.0, 40.0],
        [900.0, 700.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);

    // Stage an active draft, a swapped-out person draft in the stash, and an armed recovery.
    let composer = app
        .panel_render_caches
        .conversation_composers
        .entry(panel_id)
        .or_default();
    let _ = composer.draft.set_text("Unsent draft D");
    composer.recover_stopped_prompt("Prompt A".to_owned(), None);
    composer.swap_stashed_stopped_draft();
    assert_eq!(composer.draft.text, "Prompt A");
    assert!(composer.recovery_stash().is_swapped_draft());
    assert_eq!(
        composer.stashed_stopped_draft().map(|d| d.text.as_str()),
        Some("Unsent draft D")
    );

    let now = Instant::now();
    let rec = app.stop_prompt_recoveries.entry(panel_id).or_default();
    rec.note_composer_submit("Prompt A".to_owned(), None);
    rec.note_interrupt_in_state(PanelAgentState::Working, now);
    assert!(rec.is_active());

    // Restarting the panel cancels the stale pre-restart StopPromptRecovery while keeping
    // the composer draft and swapped stash intact.
    app.finish_panel_restart(panel_id);
    assert!(
        !app.stop_prompt_recoveries
            .get(&panel_id)
            .is_some_and(horizon_core::StopPromptRecovery::is_active),
        "panel restart must cancel stale pre-restart StopPromptRecovery"
    );
    let composer = app
        .panel_render_caches
        .conversation_composers
        .get_mut(&panel_id)
        .expect("composer survives panel restart");
    assert_eq!(composer.draft.text, "Prompt A");
    assert!(composer.recovery_stash().is_swapped_draft());
    assert_eq!(
        composer.stashed_stopped_draft().map(|d| d.text.as_str()),
        Some("Unsent draft D")
    );
    composer.swap_stashed_stopped_draft();
    assert_eq!(composer.draft.text, "Unsent draft D");
}

fn streaming_claude_footer_only_screen() -> &'static [u8] {
    concat!(
        "\x1b[?2004h\x1b[2J\x1b[H\x1b[39m❯ Write a 35-line rhyming poem about tide pools.\r\n\r\n",
        "\x1b[39m● Along the granite ledge where coastal waters settle,\r\n",
        "  the starfish cling beside the silver barnacle.\r\n\r\n",
        "\x1b[38;2;136;136;136m────────────────────────────────────────────────────────\r\n",
        "\x1b[39m❯\u{00A0}\r\n",
        "\x1b[38;2;136;136;136m────────────────────────────────────────────────────────\r\n",
        "\x1b[39m  ⏵⏵ auto mode on (shift+tab to cycle) · esc to interrupt\r\n"
    )
    .as_bytes()
}

#[test]
fn desktop_stop_with_draft_during_streaming_footer_only_leads_to_recovery_banner() {
    let (_tmp, ctx, mut app) = app_with_flag(true);
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        empty_claude_screen(),
        [40.0, 40.0],
        [900.0, 700.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);

    // 1. Send the first prompt.
    let prompt = "Write a 35-line rhyming poem about tide pools.";
    let _ = frame(&ctx, &mut app, vec![Event::Text(prompt.to_owned())]);
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let t_send = Instant::now();
    let _ = take_writes(&writes);
    app.poll_delayed_composer_writes_at(&ctx, t_send + PROMPT_SUBMIT_ENTER_DELAY + Duration::from_millis(5));
    let _ = take_writes(&writes);

    // 2. Real Claude Code streaming prose screen: spinner row is gone while
    // the footer still shows `esc to interrupt`. State must remain Working.
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(streaming_claude_footer_only_screen());
    let _ = wait_for_conversation(&ctx, &mut app, panel_id, "streaming footer-only working", |conv| {
        conv.current()
            .and_then(|d| d.status.as_ref().map(horizon_conversation::StatusLine::is_active_work))
            .unwrap_or(false)
    });
    let panel = app.board.panel(panel_id).expect("panel");
    let doc = panel.conversation().current();
    assert_eq!(
        horizon_core::derive_agent_state_with_status(
            doc.as_deref(),
            panel.conversation().is_process_alive(),
            panel.conversation().is_alternate_screen(),
            panel.agent_status(),
        ),
        PanelAgentState::Working,
        "footer-only `esc to interrupt` Claude streaming screen must derive Working"
    );

    // 3. Person types a second draft while Claude streams, then presses Esc.
    let next_draft = "Reply with just NEXT_D.";
    let _ = frame(&ctx, &mut app, vec![Event::Text(next_draft.to_owned())]);
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Escape, Modifiers::NONE)]);
    assert_eq!(
        take_writes(&writes),
        vec![b"\x1b".to_vec()],
        "Esc while streaming with a draft must send interrupt byte"
    );

    // 4. Claude restores the stopped prompt into its input box -> the composer
    // keeps the person's draft untouched and surfaces the recovery stash banner.
    let mut restored = b"\x1b[2J\x1b[H".to_vec();
    restored.extend_from_slice(&decode_fixture(CLAUDE_STOP_D_FIXTURE));
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(&restored);
    let _ = wait_for_conversation(
        &ctx,
        &mut app,
        panel_id,
        "restored prompt after Esc with draft",
        |conv| conv.input_field().is_non_empty(),
    );
    assert_eq!(take_writes(&writes), vec![vec![STOP_CLEAR_BYTE; 2]]);

    let composer = app
        .panel_render_caches
        .conversation_composers
        .get(&panel_id)
        .expect("composer");
    assert_eq!(composer.draft.text, next_draft, "person draft must stay intact");
    assert!(
        matches!(
            composer.recovery_stash(),
            crate::conversation_composer::RecoveryStash::RestoredPrompt(_)
        ),
        "recovery banner must show stopped prompt kept aside"
    );
    assert_eq!(composer.stashed_stopped_draft().map(|d| d.text.as_str()), Some(prompt));
}

#[test]
fn desktop_stop_repeats_write_zero_bytes_for_600_ms_and_stuck_working_shows_send_after_2_s() {
    let (_tmp, ctx, mut app) = app_with_flag(true);
    let t0 = Instant::now();
    set_test_stop_guard_now(&ctx, Some(t0));
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Codex,
        concat!(
            "\x1b[?2004h\x1b[2J\x1b[H",
            "\x1b[1;2m› \x1b[0mWrite 250 words about sea stars.\r\n\r\n",
            "• Working (4s • esc to interrupt)\r\n\r\n",
            "────────────────────────────────────────────────────────\r\n",
            "› \r\n",
            "────────────────────────────────────────────────────────\r\n",
            "  ← for agents · esc to interrupt\r\n",
        )
        .as_bytes(),
        [40.0, 40.0],
        [900.0, 700.0],
    );
    let _ = wait_for_conversation(&ctx, &mut app, panel_id, "codex working", |conv| {
        conv.current()
            .and_then(|d| d.status.as_ref().map(horizon_conversation::StatusLine::is_active_work))
            .unwrap_or(false)
    });

    // The first Esc while working sends exactly 1 x 0x1b.
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Escape, Modifiers::NONE)]);
    assert_eq!(
        take_writes(&writes),
        vec![b"\x1b".to_vec()],
        "first Stop must send exactly one Esc byte"
    );

    // A second Esc and a Stop click inside the 600 ms Stop window send ZERO
    // bytes (never opens Codex's transcript rewind browser).
    set_test_stop_guard_now(&ctx, Some(t0 + Duration::from_millis(200)));
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Escape, Modifiers::NONE)]);
    set_test_stop_guard_now(&ctx, Some(t0 + Duration::from_millis(599)));
    app.execute_composer_actions(
        &ctx,
        panel_id,
        vec![horizon_conversation::ComposerAction::Interrupt],
        PanelAgentState::Working,
    );
    assert!(
        take_writes(&writes).is_empty(),
        "repeated Stop inside the Stop window must write zero bytes"
    );

    // The screen still shows the same working status and the panel is quiet
    // (AgentStatus::Idle) STOP_FALLBACK_RELEASE_AFTER after the Stop: the
    // composer state is WaitingForInput (Send), so the person is not locked out.
    let stuck_text = app
        .board
        .panel(panel_id)
        .and_then(|panel| panel.conversation().current())
        .and_then(|doc| horizon_core::active_status_text(Some(&doc)).map(str::to_owned))
        .expect("working status text");
    let t_release = t0 + horizon_core::STOP_FALLBACK_RELEASE_AFTER;
    let guard = app.board.panel(panel_id).expect("panel").stop_guard().clone();
    assert_eq!(
        guard.effective_agent_state(
            PanelAgentState::Working,
            horizon_core::AgentStatus::Idle,
            Some(&stuck_text),
            t0 + Duration::from_millis(1_999),
        ),
        PanelAgentState::Working
    );
    assert_eq!(
        guard.effective_agent_state(
            PanelAgentState::Working,
            horizon_core::AgentStatus::Idle,
            Some(&stuck_text),
            t_release,
        ),
        PanelAgentState::WaitingForInput,
        "a quiet panel with the same working status must show Send again"
    );

    // After the Stop window the agent still works: the next Stop is written.
    set_test_stop_guard_now(&ctx, Some(t0 + Duration::from_millis(600)));
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Escape, Modifiers::NONE)]);
    assert_eq!(
        take_writes(&writes),
        vec![b"\x1b".to_vec()],
        "Stop must send 1 x 0x1b again after the Stop window while the agent still works"
    );
    set_test_stop_guard_now(&ctx, None);
}

#[test]
fn desktop_stop_click_keeps_focus_and_blocks_esc_at_500_and_575_ms_across_all_paths() {
    let (_dir, ctx, mut app) = app_with_flag(true);
    app.minimap_visible = false;
    let t0 = Instant::now();
    set_test_stop_guard_now(&ctx, Some(t0));

    // Enable Kitty keyboard protocol (CSI > 31 u) on the PTY just like real
    // Claude Code and Codex so any terminal-handler Esc would emit `\x1b[27u`.
    let mut working_kitty = b"\x1b[>31u".to_vec();
    working_kitty.extend_from_slice(working_claude_screen());
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        &working_kitty,
        [40.0, -400.0],
        [760.0, 500.0],
    );
    let _ = wait_for_conversation(&ctx, &mut app, panel_id, "claude working", |conv| {
        conv.current()
            .and_then(|d| d.status.as_ref().map(horizon_conversation::StatusLine::is_active_work))
            .unwrap_or(false)
    });
    let _ = take_writes(&writes);

    assert!(
        app.panel_render_caches
            .conversation_composers
            .get(&panel_id)
            .is_some_and(|composer| composer.has_focus(&ctx)),
        "composer must hold focus before Stop is clicked"
    );
    let stop_pos = app
        .panel_render_caches
        .conversation_composers
        .get(&panel_id)
        .and_then(crate::conversation_composer::ComposerWidgetState::last_stop_button_screen_rect)
        .expect("Stop button rect must be recorded while working")
        .center();

    // Click Stop (separate pointer-down and pointer-up frames, matching real desktop clicks).
    let _ = frame(
        &ctx,
        &mut app,
        vec![
            Event::PointerMoved(stop_pos),
            Event::PointerButton {
                pos: stop_pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    assert!(
        app.panel_render_caches
            .conversation_composers
            .get(&panel_id)
            .is_some_and(|composer| composer.has_focus(&ctx)),
        "composer must keep focus on Stop pointer press"
    );
    let _ = frame(
        &ctx,
        &mut app,
        vec![
            Event::PointerMoved(stop_pos),
            Event::PointerButton {
                pos: stop_pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    assert_eq!(
        take_writes(&writes),
        vec![b"\x1b".to_vec()],
        "clicking Stop must send exact 1 x 0x1b"
    );
    assert!(
        app.panel_render_caches
            .conversation_composers
            .get(&panel_id)
            .is_some_and(|composer| composer.has_focus(&ctx)),
        "composer must keep focus after Stop click (focus must not move to terminal)"
    );

    // Agent returns to idle at +130 ms (before the trailing Esc presses).
    set_test_stop_guard_now(&ctx, Some(t0 + Duration::from_millis(130)));
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(empty_claude_screen());
    let _ = wait_for_conversation(&ctx, &mut app, panel_id, "claude idle after stop", |conv| {
        conv.current().is_some_and(|d| d.status.is_none())
    });
    let _ = take_writes(&writes);

    // Two Esc key events at +500 ms and +575 ms write ZERO bytes to the PTY.
    set_test_stop_guard_now(&ctx, Some(t0 + Duration::from_millis(500)));
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Escape, Modifiers::NONE)]);
    set_test_stop_guard_now(&ctx, Some(t0 + Duration::from_millis(575)));
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Escape, Modifiers::NONE)]);
    assert!(
        take_writes(&writes).is_empty(),
        "two Esc events at +500 ms and +575 ms after Stop click must write zero bytes"
    );

    assert_post_stop_terminal_and_card_paths(&ctx, &mut app, panel_id, &writes, t0);
    set_test_stop_guard_now(&ctx, None);
}

fn assert_post_stop_terminal_and_card_paths(
    ctx: &egui::Context,
    app: &mut crate::app::HorizonApp,
    panel_id: horizon_core::PanelId,
    writes: &std::sync::Arc<std::sync::Mutex<Vec<Vec<u8>>>>,
    t0: Instant,
) {
    // Defense in depth: even when focus IS explicitly moved to the panel's
    // terminal keyboard handler (Ctrl+Esc) inside the 600 ms window, Esc press
    // and release still write ZERO bytes (no Kitty `\x1b[27u` or `\x1b[27;1:3u`).
    let _ = frame(ctx, app, vec![key_press(Key::Escape, Modifiers::CTRL)]);
    assert!(
        app.panel_render_caches
            .conversation_composers
            .get(&panel_id)
            .is_some_and(|composer| !composer.has_focus(ctx)),
        "Ctrl+Esc must release focus to the panel terminal handler"
    );
    set_test_stop_guard_now(ctx, Some(t0 + Duration::from_millis(580)));
    let _ = frame(
        ctx,
        app,
        vec![
            key_press(Key::Escape, Modifiers::NONE),
            Event::Key {
                key: Key::Escape,
                physical_key: Some(Key::Escape),
                pressed: false,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    assert!(
        take_writes(writes).is_empty(),
        "unfocused panel terminal keyboard handler must also block Esc inside 600 ms"
    );

    // Terminal view during the 600 ms window also blocks plain Esc while
    // allowing ordinary typing unaffected.
    app.board
        .panel_mut(panel_id)
        .expect("panel")
        .set_view(PanelView::Terminal);
    set_test_stop_guard_now(ctx, Some(t0 + Duration::from_millis(590)));
    let _ = frame(ctx, app, vec![key_press(Key::Escape, Modifiers::NONE)]);
    assert!(
        take_writes(writes).is_empty(),
        "Terminal view must block plain Esc inside 600 ms after composer Stop"
    );
    let _ = frame(ctx, app, vec![Event::Text("a".to_owned())]);
    assert_eq!(
        take_writes(writes),
        vec![b"a".to_vec()],
        "Terminal view must keep all non-Esc keys working during 600 ms window"
    );

    // Question card open inside the 600 ms window: Esc is a deliberate
    // different command and works immediately.
    app.board
        .panel_mut(panel_id)
        .expect("panel")
        .set_view(PanelView::Conversation);
    app.sync_composer_focus_for_view(ctx, panel_id, PanelView::Conversation);
    let mut question_bytes = b"\x1b[2J\x1b[H".to_vec();
    question_bytes.extend_from_slice(&decode_fixture(CLAUDE_MQ_OPEN_FIXTURE));
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(&question_bytes);
    let _ = wait_for_conversation(ctx, app, panel_id, "question open", |conv| {
        conv.has_active_card_or_overlay()
    });
    let _ = take_writes(writes);
    set_test_stop_guard_now(ctx, Some(t0 + Duration::from_millis(595)));
    let _ = frame(ctx, app, vec![key_press(Key::Escape, Modifiers::NONE)]);
    assert_eq!(
        take_writes(writes),
        vec![b"\x1b".to_vec()],
        "Esc on an open question card must work immediately even inside 600 ms post-Stop window"
    );
}
