//! Full-`HorizonApp` tests for displaying an agent's dim prompt suggestion in
//! the Conversation composer and accepting it into the editable local draft
//! with plain `Tab` or `Space`.

use std::time::Duration;

use egui::{Event, Key, Modifiers};
use horizon_core::PanelKind;

use super::focus_height::{assert_idle_steps_quiet, quiet_conversation_app, run_idle_step, wait_for_panels_settled};
use super::{
    WORKING_CLAUDE_TRANSCRIPT, add_capturing_panel, app_with_flag, find_text_rect, frame, key_press, take_writes,
    wait_for_doc,
};
use crate::conversation_composer::composer_text_edit_id;

const SUGGESTION_TEXT: &str = "Check the afternoon tide log";
const SUGGESTION_HINT: &str = "Tab or Space to use suggestion · Enter sends";

const CLAUDE_WITH_SUGGESTION: &[u8] = b"\
\x1b[?2004h\
\xe2\x9d\xaf Summarize the morning harbour checks.\r\n\
\r\n\
\xe2\x8f\xba All three morning harbour checks are recorded.\r\n\
\r\n\
\x1b[38;2;136;136;136m\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\x1b[0m\r\n\
\x1b[38;2;153;153;153m\xe2\x9d\xaf\xc2\xa0\x1b[39;7mC\x1b[27;2mheck the afternoon tide log\x1b[0m\r\n\
\x1b[38;2;136;136;136m\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\x1b[0m\r\n\
\x1b[39m  ? for shortcuts\r\n";

const CLAUDE_WITH_STATIC_TIP: &[u8] = b"\
\x1b[?2004h\
\xe2\x9d\xaf Summarize the morning harbour checks.\r\n\
\r\n\
\xe2\x8f\xba All three morning harbour checks are recorded.\r\n\
\r\n\
\x1b[38;2;136;136;136m\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\x1b[0m\r\n\
\x1b[39m\xe2\x9d\xaf\xc2\xa0\x1b[2mTry \"refactor notes.txt\"\x1b[0m\r\n\
\x1b[38;2;136;136;136m\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\x1b[0m\r\n\
\x1b[39m  ? for shortcuts\r\n";

#[test]
fn space_fills_agent_prompt_suggestion_for_editing_without_writing_pty_and_enter_sends() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        CLAUDE_WITH_SUGGESTION,
        [40.0, 40.0],
        [760.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);
    let out = frame(&ctx, &mut app, Vec::new());

    assert!(
        find_text_rect(&out, SUGGESTION_TEXT).is_some(),
        "empty composer should display the agent's dim prompt suggestion as hint text"
    );
    assert!(
        find_text_rect(&out, SUGGESTION_HINT).is_some(),
        "action row should advertise Tab or Space while a suggestion is active"
    );

    // Plain Space on empty field fills the editable draft and writes zero PTY bytes.
    let out_after_space = frame(
        &ctx,
        &mut app,
        vec![key_press(Key::Space, Modifiers::NONE), Event::Text(" ".to_owned())],
    );
    assert!(
        take_writes(&writes).is_empty(),
        "accepting a suggestion with Space must never write directly to the PTY"
    );
    assert_eq!(
        app.panel_render_caches
            .conversation_composers
            .get(&panel_id)
            .map(|c| c.draft.text.as_str()),
        Some(SUGGESTION_TEXT)
    );
    assert!(
        find_text_rect(&out_after_space, SUGGESTION_HINT).is_none(),
        "once the draft is filled, the suggestion hint should return to the normal send hint"
    );

    // Subsequent Space and text edit the filled draft normally (never re-triggering replace).
    let _ = frame(
        &ctx,
        &mut app,
        vec![key_press(Key::Space, Modifiers::NONE), Event::Text(" now".to_owned())],
    );
    assert_eq!(
        app.panel_render_caches
            .conversation_composers
            .get(&panel_id)
            .map(|c| c.draft.text.as_str()),
        Some("Check the afternoon tide log now")
    );
    assert!(take_writes(&writes).is_empty());

    // Enter sends the edited draft through the normal submit path.
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    assert_eq!(
        take_writes(&writes),
        vec![b"\x1b[200~Check the afternoon tide log now\x1b[201~".to_vec()]
    );
}

#[test]
fn tab_fills_suggestion_while_shift_tab_still_forwards_to_agent() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        CLAUDE_WITH_SUGGESTION,
        [40.0, 40.0],
        [760.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);
    let _ = frame(&ctx, &mut app, Vec::new());

    // Shift+Tab on empty field forwards Shift+Tab to the agent and does not fill the suggestion.
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Tab, Modifiers::SHIFT)]);
    assert_eq!(take_writes(&writes), vec![b"\x1b[Z".to_vec()]);
    assert_eq!(
        app.panel_render_caches
            .conversation_composers
            .get(&panel_id)
            .map(|c| c.draft.text.as_str()),
        Some("")
    );

    // Plain Tab fills the suggestion into the draft with zero PTY writes and keeps focus.
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Tab, Modifiers::NONE)]);
    assert!(take_writes(&writes).is_empty());
    assert_eq!(
        app.panel_render_caches
            .conversation_composers
            .get(&panel_id)
            .map(|c| c.draft.text.as_str()),
        Some(SUGGESTION_TEXT)
    );
    let text_edit_id = composer_text_edit_id(&format!("panel_{}", panel_id.0));
    assert!(
        ctx.memory(|mem| mem.has_focus(text_edit_id)),
        "Tab accept must keep keyboard focus in the composer field"
    );
}

#[test]
fn static_placeholder_and_working_state_do_not_activate_prompt_suggestion() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (static_id, static_writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        CLAUDE_WITH_STATIC_TIP,
        [40.0, 40.0],
        [760.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, static_id);
    let out = frame(&ctx, &mut app, Vec::new());

    assert!(
        find_text_rect(&out, "Message the agent").is_some(),
        "static Claude Code Try tips must fall back to the normal placeholder"
    );
    assert!(find_text_rect(&out, SUGGESTION_HINT).is_none());

    // Plain Space with no suggestion types a normal space and writes zero PTY bytes.
    let _ = frame(
        &ctx,
        &mut app,
        vec![key_press(Key::Space, Modifiers::NONE), Event::Text(" ".to_owned())],
    );
    assert_eq!(
        app.panel_render_caches
            .conversation_composers
            .get(&static_id)
            .map(|c| c.draft.text.as_str()),
        Some(" ")
    );
    assert!(take_writes(&static_writes).is_empty());

    // While Working, no suggestion hint appears even if a terminal row is dim.
    let (_temp2, ctx2, mut app2) = app_with_flag(true);
    let (working_id, _) = add_capturing_panel(
        &mut app2,
        PanelKind::Claude,
        WORKING_CLAUDE_TRANSCRIPT,
        [40.0, 40.0],
        [760.0, 560.0],
    );
    let _ = wait_for_doc(&ctx2, &mut app2, working_id);
    let working_out = frame(&ctx2, &mut app2, Vec::new());
    assert!(find_text_rect(&working_out, SUGGESTION_HINT).is_none());
}

#[test]
fn idle_composer_with_prompt_suggestion_requests_zero_repaints() {
    let (_temp, ctx, mut app) = quiet_conversation_app();
    let (panel_id, _writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        CLAUDE_WITH_SUGGESTION,
        [40.0, 40.0],
        [760.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);
    let mut clock = 1.0;
    wait_for_panels_settled(&ctx, &mut app, &[panel_id]);
    // Blur focus so caret-blink timer does not schedule periodic wakeups, then let layout settle.
    ctx.memory_mut(|mem| {
        if let Some(id) = mem.focused() {
            mem.surrender_focus(id);
        }
    });
    for _ in 0..3 {
        let _ = run_idle_step(&ctx, &mut app, &mut clock, true);
    }
    assert_idle_steps_quiet(
        &ctx,
        &mut app,
        &mut clock,
        true,
        5,
        Duration::from_secs(10),
        "prompt_suggestion_idle",
    );
}
