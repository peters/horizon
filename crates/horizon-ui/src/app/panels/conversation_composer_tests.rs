use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{Color32, ColorImage, Event, FullOutput, Key, Modifiers, PointerButton, Pos2, Rect, os::OperatingSystem};
use horizon_conversation::PROMPT_SUBMIT_ENTER_DELAY;
use horizon_core::sync::MirrorInputKind;
use horizon_core::{Panel, PanelContent, PanelId, PanelKind, PanelView, RuntimeState, StartupDecision, Terminal};

use super::super::HorizonApp;
use super::super::test_support::{
    dropped_file, fixture_config, raw_input, run_app_frame_with_input, test_app_with_config_and_startup,
};

mod attachment_thumbnails;
mod background_shell;
mod codex_queue;
mod composer_column;
mod copy_selection;
mod delivery;
mod fallback_draft;
mod focus_height;
mod focus_keeps_height;
mod idle_and_layout;
mod long_press;
mod mirror_drop;
mod model_picker;
mod model_picker_focus;
mod model_switch_gate;
mod nav_keys;
mod pasted_image;
mod permission_card;
mod prompt_suggestion;
mod scroll_anchor_idle;
mod stop_guard_matrix;
mod stop_recovery;
mod stop_recovery_timing;
mod stop_window;
mod unsent;
mod view_tab_focus;
mod visible_field;
mod working_send;
use working_send::{REFUSES_WHILE_WORKING, WORKING_GROK_TRANSCRIPT};

const VIEWPORT: [f32; 2] = [1280.0, 1400.0];
const IDLE_CLAUDE_TRANSCRIPT: &[u8] = b"\
\x1b[?2004h\
\xe2\x9d\xaf Check the harbour tide table.\r\n\
\r\n\
\xe2\x8f\xba The Oslo tide table shifts by one hour on 25 October.\r\n\
\r\n\
\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\r\n\
\xe2\x9d\xaf \r\n\
\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\r\n";

const WORKING_CLAUDE_TRANSCRIPT: &[u8] = b"\
\x1b[?2004h\
\xe2\x9d\xaf Run the tide workspace tests.\r\n\
\r\n\
\xe2\x8f\xba Running tests now.\r\n\
\xe2\x9c\xbd Running workspace tests... (esc to interrupt)\r\n";

const QUESTION_SINGLE_FIXTURE: &str =
    include_str!("../../../../horizon-conversation/tests/fixtures/terminal/q4-two-questions.txt");
const QUESTION_MULTI_FIXTURE: &str =
    include_str!("../../../../horizon-conversation/tests/fixtures/terminal/q3-multi-select.txt");
const QUESTION_REVIEW_FIXTURE: &str =
    include_str!("../../../../horizon-conversation/tests/fixtures/terminal/q7-review.txt");
const QUESTION_FALLBACK_FIXTURE: &str =
    include_str!("../../../../horizon-conversation/tests/fixtures/terminal/q5-cut-in-middle.txt");

type CapturedWrites = Arc<Mutex<Vec<Vec<u8>>>>;

fn app_with_flag(enabled: bool) -> (tempfile::TempDir, egui::Context, HorizonApp) {
    let mut config = fixture_config();
    config.features.conversation_view = enabled;
    test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    )
}

fn frame(ctx: &egui::Context, app: &mut HorizonApp, events: Vec<Event>) -> FullOutput {
    let mut input = raw_input(VIEWPORT, None);
    input.events = events;
    run_app_frame_with_input(ctx, app, input)
}

fn add_capturing_panel(
    app: &mut HorizonApp,
    kind: PanelKind,
    replay: &[u8],
    position: [f32; 2],
    size: [f32; 2],
) -> (PanelId, CapturedWrites) {
    let ws = app
        .board
        .active_workspace
        .unwrap_or_else(|| app.board.create_workspace("tide-pool"));
    let (terminal, handle) = Terminal::spawn_synced_mirror(40, 120, 2000);
    let writes: CapturedWrites = Arc::new(Mutex::new(Vec::new()));
    let sink_writes = Arc::clone(&writes);
    handle.set_input_sink(Some(Arc::new(move |bytes: &[u8], _: MirrorInputKind| {
        sink_writes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(bytes.to_vec());
    })));
    terminal.feed_static_bytes(replay);
    let next_id = app.board.panels.iter().map(|p| p.id.0).max().unwrap_or(0) + 1;
    let panel_id = PanelId(next_id);
    let mut panel = Panel::from_content(panel_id, ws, kind, PanelContent::Terminal(terminal));
    panel.layout.position = position;
    panel.layout.size = size;
    app.board.panels.push(panel);
    app.board.workspace_mut(ws).expect("workspace").add_panel(panel_id);
    app.board.focus(panel_id);
    (panel_id, writes)
}

fn take_writes(writes: &CapturedWrites) -> Vec<Vec<u8>> {
    std::mem::take(&mut *writes.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
}

fn wait_for_conversation(
    ctx: &egui::Context,
    app: &mut HorizonApp,
    panel_id: PanelId,
    label: &str,
    mut ready: impl FnMut(&horizon_core::ConversationSource) -> bool,
) -> FullOutput {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut clock = Instant::now();
    let _ = frame(ctx, app, Vec::new());
    loop {
        assert!(Instant::now() < deadline, "timed out waiting for {label}");
        if let Some(panel) = app.board.panel_mut(panel_id) {
            let _ = panel.conversation_mut().poll();
            if ready(panel.conversation()) {
                let _ = frame(ctx, app, Vec::new());
                return frame(ctx, app, Vec::new());
            }
            if let Some(delay) = panel.conversation().next_rebuild_delay(clock) {
                clock += delay.max(Duration::from_millis(1));
            }
            panel.update_conversation_at(&app.conversation_worker, true, true, clock);
        }
        std::thread::yield_now();
    }
}

fn wait_for_doc(ctx: &egui::Context, app: &mut HorizonApp, panel_id: PanelId) -> FullOutput {
    wait_for_conversation(ctx, app, panel_id, "initial conversation document", |conv| {
        conv.current().is_some()
    })
}

fn collect_texts(output: &FullOutput) -> Vec<(String, Rect)> {
    let mut found = Vec::new();
    for clipped in &output.shapes {
        collect_shape_texts(&clipped.shape, &mut found);
    }
    found
}

fn collect_shape_texts(shape: &egui::Shape, out: &mut Vec<(String, Rect)>) {
    match shape {
        egui::Shape::Text(text_shape) => {
            out.push((text_shape.galley.text().to_owned(), text_shape.visual_bounding_rect()));
        }
        egui::Shape::Vec(shapes) => {
            for inner in shapes {
                collect_shape_texts(inner, out);
            }
        }
        _ => {}
    }
}

fn find_text_rect(output: &FullOutput, needle: &str) -> Option<Rect> {
    collect_texts(output)
        .into_iter()
        .find(|(text, _)| text.contains(needle))
        .map(|(_, rect)| rect)
}

fn click_at(ctx: &egui::Context, app: &mut HorizonApp, pos: Pos2) -> FullOutput {
    let _ = frame(
        ctx,
        app,
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    frame(
        ctx,
        app,
        vec![Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
    )
}

fn key_press(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn key_release(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: false,
        repeat: false,
        modifiers,
    }
}

#[test]
fn send_single_line_multiline_control_bytes_paste_and_delayed_enter() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let mut clock = stop_recovery::TestClock::new(&ctx);
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [40.0, 40.0],
        [760.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);

    // 1. Single-line send via real Text + Enter events.
    let _ = frame(&ctx, &mut app, vec![Event::Text("Check tide offset".to_owned())]);
    let t_submit = clock.now();
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let initial = take_writes(&writes);
    assert_eq!(initial, vec![b"\x1b[200~Check tide offset\x1b[201~".to_vec()]);

    // Before delay expires: no trailing Enter yet.
    app.poll_delayed_composer_writes_at(&ctx, t_submit + Duration::from_millis(100));
    assert!(take_writes(&writes).is_empty());

    // After PROMPT_SUBMIT_ENTER_DELAY: exact trailing \r arrives.
    let due = clock.advance(PROMPT_SUBMIT_ENTER_DELAY + Duration::from_millis(5));
    app.poll_delayed_composer_writes_at(&ctx, due);
    assert_eq!(take_writes(&writes), vec![b"\r".to_vec()]);

    // 2. Multi-line send via Shift+Enter + Paste containing control bytes (ESC, Ctrl+C).
    let _ = frame(&ctx, &mut app, vec![Event::Text("Line one".to_owned())]);
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::SHIFT)]);
    let _ = frame(
        &ctx,
        &mut app,
        vec![Event::Paste("Line two\x1b[201~\x03safe".to_owned())],
    );
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    assert_eq!(
        take_writes(&writes),
        vec![b"\x1b[200~Line one\nLine two[201~safe\x1b[201~".to_vec()]
    );
    let due2 = clock.advance(PROMPT_SUBMIT_ENTER_DELAY + Duration::from_millis(5));
    app.poll_delayed_composer_writes_at(&ctx, due2);
    assert_eq!(take_writes(&writes), vec![b"\r".to_vec()]);

    // 3. History recall: first Up loads the 2-line newest entry (cursor on line 2),
    // second Up moves cursor to line 1, third Up loads the older entry.
    let _ = frame(&ctx, &mut app, vec![key_press(Key::ArrowUp, Modifiers::NONE)]);
    assert_eq!(
        app.panel_render_caches
            .conversation_composers
            .get(&panel_id)
            .expect("composer")
            .draft
            .text,
        "Line one\nLine two\x1b[201~\x03safe"
    );
    let _ = frame(&ctx, &mut app, vec![key_press(Key::ArrowUp, Modifiers::NONE)]);
    let _ = frame(&ctx, &mut app, vec![key_press(Key::ArrowUp, Modifiers::NONE)]);
    assert_eq!(
        app.panel_render_caches
            .conversation_composers
            .get(&panel_id)
            .expect("composer")
            .draft
            .text,
        "Check tide offset"
    );
}

#[test]
fn delayed_enter_is_cancelled_when_panel_closes() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [40.0, 40.0],
        [760.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);

    let _ = frame(&ctx, &mut app, vec![Event::Text("Cancel me".to_owned())]);
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let t_submit = Instant::now();
    assert_eq!(take_writes(&writes).len(), 1);

    // Queue panel close before delay fires.
    app.panels_to_close.push(panel_id);
    app.apply_panel_transitions(&ctx);

    app.poll_delayed_composer_writes_at(&ctx, t_submit + PROMPT_SUBMIT_ENTER_DELAY + Duration::from_millis(50));
    assert!(
        take_writes(&writes).is_empty(),
        "delayed Enter must not be written after panel close"
    );
}

#[test]
fn send_while_working_keeps_draft_with_reason_and_stop_sends_interrupt() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    // A fixed clock keeps each repeated key below inside the 600 ms Stop window.
    crate::terminal_widget::set_test_stop_guard_now(&ctx, Some(Instant::now()));
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        REFUSES_WHILE_WORKING,
        WORKING_GROK_TRANSCRIPT,
        [40.0, 40.0],
        [760.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);

    // No check proves what this agent does with a message during a turn.
    let _ = frame(&ctx, &mut app, vec![Event::Text("Do not lose this".to_owned())]);
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    assert!(take_writes(&writes).is_empty(), "working agent must block submit");

    let composer = app
        .panel_render_caches
        .conversation_composers
        .get(&panel_id)
        .expect("composer");
    assert_eq!(composer.draft.text, "Do not lose this");
    assert_eq!(composer.submit_error(), Some("Not queued. Wait for Send."));

    // Clear draft, then forward Escape / Ctrl+C (real Event::Copy on Linux) when empty.
    app.panel_render_caches
        .conversation_composers
        .get_mut(&panel_id)
        .expect("composer")
        .draft
        .text
        .clear();
    let _ = frame(&ctx, &mut app, Vec::new());

    // Real Event::Copy with Ctrl modifier on Linux forwards Ctrl+C (0x03) once per Stop window.
    ctx.set_os(OperatingSystem::Nix);
    let linux_ctrl = Modifiers::CTRL | Modifiers::COMMAND;
    let _ = frame(
        &ctx,
        &mut app,
        vec![
            Event::ModifiersChanged(linux_ctrl),
            Event::Copy,
            key_release(Key::C, linux_ctrl),
            Event::ModifiersChanged(Modifiers::NONE),
        ],
    );
    assert_eq!(take_writes(&writes), vec![b"\x03".to_vec()]);

    // A second Ctrl+C inside the Stop window is swallowed by StopGuard.
    let _ = frame(
        &ctx,
        &mut app,
        vec![
            Event::ModifiersChanged(linux_ctrl),
            Event::Copy,
            key_release(Key::C, linux_ctrl),
            Event::ModifiersChanged(Modifiers::NONE),
        ],
    );
    assert!(
        take_writes(&writes).is_empty(),
        "repeated Ctrl+C inside the Stop window must write zero bytes"
    );

    // Forget the Stop to verify macOS Cmd+C vs Ctrl+C.
    app.board.panel_mut(panel_id).expect("panel").stop_guard_mut().reset();

    // On macOS, Cmd+C produces Event::Copy (must NOT interrupt), while Ctrl+C arrives as Key::C + CTRL.
    ctx.set_os(OperatingSystem::Mac);
    let mac_cmd = Modifiers::MAC_CMD | Modifiers::COMMAND;
    let _ = frame(
        &ctx,
        &mut app,
        vec![
            Event::ModifiersChanged(mac_cmd),
            Event::Copy,
            key_release(Key::C, mac_cmd),
            Event::ModifiersChanged(Modifiers::NONE),
        ],
    );
    assert!(
        take_writes(&writes).is_empty(),
        "Cmd+C on macOS must stay clipboard copy and never interrupt"
    );
    let _ = frame(
        &ctx,
        &mut app,
        vec![
            Event::ModifiersChanged(Modifiers::CTRL),
            key_press(Key::C, Modifiers::CTRL),
            key_release(Key::C, Modifiers::CTRL),
            Event::ModifiersChanged(Modifiers::NONE),
        ],
    );
    assert_eq!(take_writes(&writes), vec![b"\x03".to_vec()]);

    // Shift+Tab forwards CSI Z even inside the Stop window.
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Tab, Modifiers::SHIFT)]);
    assert_eq!(take_writes(&writes), vec![b"\x1b[Z".to_vec()]);

    // Forget the Stop to verify the repeated Escape.
    app.board.panel_mut(panel_id).expect("panel").stop_guard_mut().reset();

    // The first Escape while working sends the Stop key of this agent.
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Escape, Modifiers::NONE)]);
    assert_eq!(take_writes(&writes), vec![b"\x03".to_vec()]);

    // A repeated Escape inside the Stop window writes zero bytes.
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Escape, Modifiers::NONE)]);
    assert!(
        take_writes(&writes).is_empty(),
        "repeated Escape inside the Stop window must write zero bytes"
    );
}

#[test]
fn draft_survives_view_switch_and_two_panel_focus_routes_to_focused_panel() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (panel_a, writes_a) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [20.0, 40.0],
        [560.0, 520.0],
    );
    let (panel_b, writes_b) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [620.0, 40.0],
        [560.0, 520.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_a);
    let _ = wait_for_doc(&ctx, &mut app, panel_b);

    // Panel B is focused; type draft into Panel B.
    let _ = frame(&ctx, &mut app, vec![Event::Text("Draft for B".to_owned())]);
    assert_eq!(
        app.panel_render_caches
            .conversation_composers
            .get(&panel_b)
            .expect("composer B")
            .draft
            .text,
        "Draft for B"
    );
    assert!(
        app.panel_render_caches
            .conversation_composers
            .get(&panel_a)
            .expect("composer A")
            .draft
            .text
            .is_empty()
    );

    // Switch Panel B to Terminal and back to Conversation: draft must survive.
    app.toggle_focused_panel_conversation_view(&ctx);
    let _ = frame(&ctx, &mut app, Vec::new());
    assert_eq!(
        app.board.panel(panel_b).expect("B").effective_view(true),
        PanelView::Terminal
    );
    app.toggle_focused_panel_conversation_view(&ctx);
    let _ = frame(&ctx, &mut app, Vec::new());
    assert_eq!(
        app.board.panel(panel_b).expect("B").effective_view(true),
        PanelView::Conversation
    );
    assert_eq!(
        app.panel_render_caches
            .conversation_composers
            .get(&panel_b)
            .expect("composer B")
            .draft
            .text,
        "Draft for B"
    );

    // Switch focus to Panel A and send a message: only Panel A receives bytes.
    app.board.focus(panel_a);
    app.panel_render_caches
        .conversation_composers
        .entry(panel_a)
        .or_default()
        .request_focus();
    let _ = frame(&ctx, &mut app, Vec::new());
    let _ = frame(&ctx, &mut app, vec![Event::Text("Hello A".to_owned())]);
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    assert_eq!(take_writes(&writes_a), vec![b"\x1b[200~Hello A\x1b[201~".to_vec()]);
    assert!(take_writes(&writes_b).is_empty());
}

fn assert_single_select_and_free_text_question_card() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let mut clock = stop_recovery::TestClock::new(&ctx);
    let ansi = QUESTION_SINGLE_FIXTURE.replace('\n', "\r\n");
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        ansi.as_bytes(),
        [40.0, 40.0],
        [760.0, 620.0],
    );
    let _out = wait_for_doc(&ctx, &mut app, panel_id);

    // Answer by key '2'.
    let _ = frame(
        &ctx,
        &mut app,
        vec![key_press(Key::Num2, Modifiers::NONE), Event::Text("2".to_owned())],
    );
    assert_eq!(take_writes(&writes), vec![b"2".to_vec()]);

    // Answer by click on option 1.
    let out = frame(&ctx, &mut app, Vec::new());
    let opt1 = find_text_rect(&out, "SQLite (Recommended)").unwrap_or_else(|| {
        let texts: Vec<_> = collect_texts(&out)
            .into_iter()
            .map(|(t, r)| format!("{t:?}@{:.0},{:.0}..{:.0},{:.0}", r.min.x, r.min.y, r.max.x, r.max.y))
            .collect();
        panic!("option 1 rect missing; got={texts:#?}");
    });
    let _ = click_at(&ctx, &mut app, opt1.center());
    assert_eq!(take_writes(&writes), vec![b"1".to_vec()]);

    // Card stays open because terminal has not dismissed it yet.
    assert!(
        app.board
            .panel(panel_id)
            .expect("panel")
            .conversation()
            .current()
            .is_some_and(|d| horizon_core::active_question(Some(&d)).is_some())
    );

    // Free-text "Type something" sends option 3 + text, then the terminal
    // echoes the typed text into row 3 (reader reports transitional
    // Fallback), and the delayed Enter completes submission.
    app.panel_render_caches
        .conversation_composers
        .get_mut(&panel_id)
        .expect("composer")
        .request_focus();
    let _ = frame(&ctx, &mut app, Vec::new());
    let _ = frame(&ctx, &mut app, vec![Event::Text("Custom store".to_owned())]);
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    assert_eq!(take_writes(&writes), vec![b"3Custom store".to_vec()]);

    let transitional =
        QUESTION_SINGLE_FIXTURE
            .replacen("❯ 1. ", "  1. ", 1)
            .replacen("  3. Type something.", "❯ 3. Custom store", 1);
    let transitional_ansi = format!("\x1b[2J\x1b[H{}", transitional.replace('\n', "\r\n"));
    stop_recovery::feed_screen(&app, panel_id, transitional_ansi.as_bytes());
    let _ = wait_for_conversation(&ctx, &mut app, panel_id, "transitional Fallback card", |conv| {
        let doc = conv.current();
        horizon_core::active_question(doc.as_deref()).is_some_and(|q| {
            horizon_conversation::QuestionCardForm::from_question(q) == horizon_conversation::QuestionCardForm::Fallback
        })
    });

    let due = clock.advance(PROMPT_SUBMIT_ENTER_DELAY + Duration::from_millis(20));
    app.poll_delayed_composer_writes_at(&ctx, due);
    assert_eq!(
        take_writes(&writes),
        vec![b"\r".to_vec()],
        "delayed Enter must fire when typed text replaces Type something."
    );
    let composer = app
        .panel_render_caches
        .conversation_composers
        .get(&panel_id)
        .expect("composer");
    assert!(composer.draft.is_empty(), "draft must stay empty after Enter completes");
    assert_eq!(
        composer.submit_error(),
        None,
        "no error after completed free-text submit"
    );
}

#[test]
fn question_cards_answer_by_click_and_key_for_single_multi_review_and_free_text() {
    // 1. Single-select + free text ("Type something")
    assert_single_select_and_free_text_question_card();

    // 2. Multi-select with Space, option click, Skip, and Submit
    {
        let (_temp, ctx, mut app) = app_with_flag(true);
        let ansi = QUESTION_MULTI_FIXTURE.replace('\n', "\r\n");
        let (panel_id, writes) = add_capturing_panel(
            &mut app,
            PanelKind::Claude,
            ansi.as_bytes(),
            [40.0, 40.0],
            [760.0, 680.0],
        );
        let out = wait_for_doc(&ctx, &mut app, panel_id);

        // Space forwards ' ' to toggle highlighted option.
        let _ = frame(
            &ctx,
            &mut app,
            vec![key_press(Key::Space, Modifiers::NONE), Event::Text(" ".to_owned())],
        );
        assert_eq!(take_writes(&writes), vec![b" ".to_vec()]);

        // Click Submit button sends '\r'.
        let submit_rect = find_text_rect(&out, "Submit").expect("Submit button");
        let _ = click_at(&ctx, &mut app, submit_rect.center());
        assert_eq!(take_writes(&writes), vec![b"\r".to_vec()]);

        // Click Skip button sends Esc ('\x1b') for single-tab multi-select.
        let skip_rect = find_text_rect(&out, "Skip").expect("Skip button");
        let _ = click_at(&ctx, &mut app, skip_rect.center());
        assert_eq!(take_writes(&writes), vec![b"\x1b".to_vec()]);
    }

    // 3. Review list card
    {
        let (_temp, ctx, mut app) = app_with_flag(true);
        let ansi = QUESTION_REVIEW_FIXTURE.replace('\n', "\r\n");
        let (panel_id, writes) = add_capturing_panel(
            &mut app,
            PanelKind::Claude,
            ansi.as_bytes(),
            [40.0, 40.0],
            [760.0, 620.0],
        );
        let out = wait_for_doc(&ctx, &mut app, panel_id);
        let submit_answers = find_text_rect(&out, "Submit answers").expect("Submit answers option");
        let _ = click_at(&ctx, &mut app, submit_answers.center());
        assert_eq!(take_writes(&writes), vec![b"1".to_vec()]);
    }
}

fn wait_for_attachment_count(ctx: &egui::Context, app: &mut HorizonApp, panel_id: PanelId, expected: usize) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let _ = frame(ctx, app, Vec::new());
        let count = app
            .panel_render_caches
            .conversation_composers
            .get(&panel_id)
            .map_or(0, |c| c.draft.attachments.len());
        if count == expected {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {expected} attachments (got {count})"
        );
        std::thread::yield_now();
    }
}

#[test]
fn file_drop_routes_to_right_panel_enforces_limits_and_clipboard_image_stages() {
    let (temp, ctx, mut app) = app_with_flag(true);
    let (panel_a, writes_a) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [20.0, 40.0],
        [560.0, 520.0],
    );
    let (panel_b, _writes_b) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [620.0, 40.0],
        [560.0, 520.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_a);
    let _ = wait_for_doc(&ctx, &mut app, panel_b);

    let file_a = temp.path().join("tide-notes.txt");
    std::fs::write(&file_a, "low tide at 06:15").expect("write fixture");

    // Drop file over Panel A's screen rect.
    let rect_a = *app.panel_screen_rects.get(&panel_a).expect("panel A rect");
    let mut input = raw_input(VIEWPORT, None);
    input.events.push(Event::PointerMoved(rect_a.center()));
    input.dropped_files.push(dropped_file(file_a.clone()));
    let _ = run_app_frame_with_input(&ctx, &mut app, input);
    wait_for_attachment_count(&ctx, &mut app, panel_a, 1);

    assert_eq!(
        app.panel_render_caches
            .conversation_composers
            .get(&panel_b)
            .map_or(0, |c| c.draft.attachments.len()),
        0,
        "drop over panel A must not attach to panel B"
    );

    // Paste a clipboard image into focused Panel A.
    let image = ColorImage::filled([4, 4], Color32::from_rgb(60, 120, 220));
    let _ = frame(&ctx, &mut app, vec![Event::PasteImage(Arc::new(image))]);
    wait_for_attachment_count(&ctx, &mut app, panel_a, 2);
    assert!(
        app.panel_render_caches
            .conversation_composers
            .get(&panel_a)
            .expect("composer A")
            .draft
            .attachments[1]
            .is_image
    );

    // Dropping 9 more files (2 + 9 = 11 > 10) must be refused with an inline error.
    let extra_files: Vec<_> = (0..9)
        .map(|i| {
            let p = temp.path().join(format!("extra-{i}.txt"));
            std::fs::write(&p, "ok").expect("write");
            dropped_file(p)
        })
        .collect();
    let mut overflow_input = raw_input(VIEWPORT, None);
    overflow_input.events.push(Event::PointerMoved(rect_a.center()));
    overflow_input.dropped_files = extra_files;
    let _ = run_app_frame_with_input(&ctx, &mut app, overflow_input);
    let composer_a = app
        .panel_render_caches
        .conversation_composers
        .get(&panel_a)
        .expect("composer A");
    assert_eq!(composer_a.draft.attachments.len(), 2);
    assert!(
        composer_a
            .submit_error()
            .is_some_and(|e| e.contains("exceeds limit of 10")),
        "expected attachment count refusal, got {:?}",
        composer_a.submit_error()
    );

    // Sending with attachments puts the paths before the prompt text.
    let _ = frame(&ctx, &mut app, vec![Event::Text("Inspect these".to_owned())]);
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let sent = take_writes(&writes_a);
    assert_eq!(sent.len(), 1);
    let sent_str = String::from_utf8_lossy(&sent[0]);
    assert!(sent_str.contains("tide-notes.txt"));
    assert!(sent_str.contains(".png"));
    assert!(sent_str.contains("Inspect these"));
    assert!(
        sent_str.find("tide-notes.txt").expect("file path") < sent_str.find("Inspect these").expect("prompt text"),
        "attachment paths must precede prompt text: {sent_str}"
    );
}

#[test]
fn typing_latency_key_event_to_pty_write_is_fast_and_does_not_rebuild_conversation() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [40.0, 40.0],
        [760.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);

    let rev_before = app.board.panel(panel_id).expect("panel").conversation().revision();

    // Typing into the composer must not trigger a conversation document rebuild.
    let _ = frame(&ctx, &mut app, vec![Event::Text("Fast typing check".to_owned())]);
    assert_eq!(
        app.board.panel(panel_id).expect("panel").conversation().revision(),
        rev_before
    );

    // Measure best-of-5 key-event-to-PTY-write latency (generous debug guard).
    let mut best = Duration::MAX;
    for i in 0..5 {
        let _ = frame(&ctx, &mut app, vec![Event::Text(format!("Prompt {i}"))]);
        let start = Instant::now();
        let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
        let elapsed = start.elapsed();
        delivery::finish_single_submit(&ctx, &mut app, &writes);
        best = best.min(elapsed);
    }
    eprintln!("measured composer Enter->PTY write best-of-5 latency: {best:?}");
    assert!(
        best < Duration::from_millis(250),
        "composer submit frame took too long: {best:?}"
    );
}

#[test]
fn question_without_free_text_refuses_typed_submit_and_keeps_draft() {
    // 1. Review card ("Review your answers", allow_free_text == false).
    {
        let (_temp, ctx, mut app) = app_with_flag(true);
        let ansi = QUESTION_REVIEW_FIXTURE.replace('\n', "\r\n");
        let (panel_id, writes) = add_capturing_panel(
            &mut app,
            PanelKind::Claude,
            ansi.as_bytes(),
            [40.0, 40.0],
            [760.0, 620.0],
        );
        let _ = wait_for_doc(&ctx, &mut app, panel_id);

        let _ = frame(&ctx, &mut app, vec![Event::Text("no, use DuckDB".to_owned())]);
        let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
        let t_submit = Instant::now();
        app.poll_delayed_composer_writes_at(&ctx, t_submit + PROMPT_SUBMIT_ENTER_DELAY + Duration::from_millis(20));

        assert!(
            take_writes(&writes).is_empty(),
            "review card must never write paste or delayed Enter on typed submit"
        );
        let composer = app
            .panel_render_caches
            .conversation_composers
            .get(&panel_id)
            .expect("composer");
        assert_eq!(composer.draft.text, "no, use DuckDB");
        assert!(
            composer
                .submit_error()
                .is_some_and(|msg| msg.contains("does not accept typed text")),
            "expected inline refusal reason, got {:?}",
            composer.submit_error()
        );
    }

    // 2. Fallback question card (no parsed options, allow_free_text == false).
    {
        let (_temp, ctx, mut app) = app_with_flag(true);
        let ansi = QUESTION_FALLBACK_FIXTURE.replace('\n', "\r\n");
        let (panel_id, writes) = add_capturing_panel(
            &mut app,
            PanelKind::Claude,
            ansi.as_bytes(),
            [40.0, 40.0],
            [760.0, 620.0],
        );
        let _ = wait_for_doc(&ctx, &mut app, panel_id);

        let _ = frame(&ctx, &mut app, vec![Event::Text("hello".to_owned())]);
        let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
        let t_submit = Instant::now();
        app.poll_delayed_composer_writes_at(&ctx, t_submit + PROMPT_SUBMIT_ENTER_DELAY + Duration::from_millis(20));

        assert!(
            take_writes(&writes).is_empty(),
            "fallback question card must never write paste or delayed Enter on typed submit"
        );
        let composer = app
            .panel_render_caches
            .conversation_composers
            .get(&panel_id)
            .expect("composer");
        assert_eq!(composer.draft.text, "hello");
        assert!(
            composer
                .submit_error()
                .is_some_and(|msg| msg.contains("does not accept typed text")),
            "expected inline refusal reason, got {:?}",
            composer.submit_error()
        );
    }
}

#[test]
fn delayed_enter_drops_with_reason_when_terminal_state_changes_after_paste() {
    // 1. A question card appears between the paste and the delayed Enter.
    {
        let (_temp, ctx, mut app) = app_with_flag(true);
        let mut clock = stop_recovery::TestClock::new(&ctx);
        let (panel_id, writes) = add_capturing_panel(
            &mut app,
            PanelKind::Claude,
            IDLE_CLAUDE_TRANSCRIPT,
            [40.0, 40.0],
            [760.0, 560.0],
        );
        let _ = wait_for_doc(&ctx, &mut app, panel_id);

        let _ = frame(&ctx, &mut app, vec![Event::Text("Ship the fix".to_owned())]);
        let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
        assert_eq!(take_writes(&writes), vec![b"\x1b[200~Ship the fix\x1b[201~".to_vec()]);

        // Before the 250 ms timer fires, a review question card appears in the terminal.
        let review_ansi = format!("\x1b[2J\x1b[H{}", QUESTION_REVIEW_FIXTURE.replace('\n', "\r\n"));
        stop_recovery::feed_screen(&app, panel_id, review_ansi.as_bytes());
        let _ = wait_for_conversation(&ctx, &mut app, panel_id, "question card", |conv| {
            conv.current()
                .is_some_and(|d| horizon_core::active_question(Some(&d)).is_some())
        });

        // Now the delayed Enter fires: it MUST be dropped with a visible reason.
        let due = clock.advance(PROMPT_SUBMIT_ENTER_DELAY + Duration::from_millis(20));
        app.poll_delayed_composer_writes_at(&ctx, due);
        assert!(
            take_writes(&writes).is_empty(),
            "delayed Enter must be dropped when a question card appeared"
        );
        let composer = app
            .panel_render_caches
            .conversation_composers
            .get(&panel_id)
            .expect("composer");
        assert_eq!(
            composer.draft.text, "Ship the fix",
            "draft must be restored when delayed Enter is dropped"
        );
        assert!(
            composer.submit_error().is_some_and(|msg| msg.contains("state changed")),
            "expected visible state-changed reason, got {:?}",
            composer.submit_error()
        );
    }

    // 2. Alternate screen starts between the paste and the delayed Enter.
    {
        let (_temp, ctx, mut app) = app_with_flag(true);
        let (panel_id, writes) = add_capturing_panel(
            &mut app,
            PanelKind::Claude,
            IDLE_CLAUDE_TRANSCRIPT,
            [40.0, 40.0],
            [760.0, 560.0],
        );
        let _ = wait_for_doc(&ctx, &mut app, panel_id);

        let _ = frame(&ctx, &mut app, vec![Event::Text("Open editor".to_owned())]);
        let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
        let t_submit = Instant::now();
        assert_eq!(take_writes(&writes), vec![b"\x1b[200~Open editor\x1b[201~".to_vec()]);

        app.board
            .panel(panel_id)
            .expect("panel")
            .terminal()
            .expect("terminal")
            .feed_static_bytes(b"\x1b[?1049h");

        app.poll_delayed_composer_writes_at(&ctx, t_submit + PROMPT_SUBMIT_ENTER_DELAY + Duration::from_millis(20));
        assert!(
            take_writes(&writes).is_empty(),
            "delayed Enter must be dropped when alternate screen starts"
        );
        let composer = app
            .panel_render_caches
            .conversation_composers
            .get(&panel_id)
            .expect("composer");
        assert_eq!(
            composer.draft.text, "Open editor",
            "draft must be restored when delayed Enter is dropped on alternate screen"
        );
        assert!(
            composer
                .submit_error()
                .is_some_and(|msg| msg.contains("full-screen program")),
            "expected visible alternate-screen reason, got {:?}",
            composer.submit_error()
        );
    }
}
