//! The worker runs without drawing a panel, as it does on a headless home.
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use horizon_core::{Panel, PanelContent, PanelKind, PanelView, Terminal};

use super::{HorizonApp, PanelId, PromptBarControls, SyncPromptAction};
use crate::app::test_support::test_app;
use crate::test_egui::DiscardTextures;

const APPROVAL: &str =
    include_str!("../../../../../horizon-conversation/tests/fixtures/terminal/codex-perm-command-open.txt");
const QUESTION: &str =
    "Question 1/3 (3 unanswered)\r\nWhich color?\r\n› 1. Yellow\r\n  2. Blue\r\nenter to submit answer";

fn replace_screen(app: &HorizonApp, id: PanelId, text: &str) {
    let terminal = app.board.panel(id).expect("panel").terminal().expect("terminal");
    let screen = text
        .replace("\\x1b", "\x1b")
        .replace("\r\n", "\n")
        .replace('\n', "\r\n");
    terminal.feed_static_bytes(format!("\x1b[0m\x1b[2J\x1b[3J\x1b[H{screen}").as_bytes());
}

fn settle(app: &mut HorizonApp, ctx: &egui::Context, panel: PanelId) {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        app.refresh_attention(ctx);
        if app.board.panel(panel).is_some_and(Panel::conversation_is_settled) {
            return;
        }
        assert!(Instant::now() < deadline, "background reader did not settle");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn setup(app: &mut HorizonApp) -> (PanelId, Arc<Mutex<Vec<u8>>>) {
    let workspace = app.board.create_workspace("Studio");
    let (terminal, mirror) = Terminal::spawn_synced_mirror(30, 120, 1000);
    let writes = Arc::new(Mutex::new(Vec::new()));
    let output = Arc::clone(&writes);
    mirror.set_input_sink(Some(Arc::new(
        move |bytes: &[u8], _: horizon_core::sync::MirrorInputKind| {
            output.lock().expect("writes").extend_from_slice(bytes);
        },
    )));
    let id = PanelId(132);
    let mut panel = Panel::from_content(id, workspace, PanelKind::Codex, PanelContent::Terminal(terminal));
    panel.terminal_title = "[ ! ] Action Required | Badge".into();
    panel.set_view(PanelView::Terminal);
    app.board.panels.push(panel);
    app.board.workspace_mut(workspace).expect("workspace").add_panel(id);

    (id, writes)
}

#[test]
fn sync_title_permission_does_not_compete_with_waiting_or_open_questions() {
    let (_temp, mut app) = test_app();
    let ctx = egui::Context::default();
    let (id, writes) = setup(&mut app);
    let recording = include_str!("../../../../../horizon-conversation/tests/fixtures/codex-queued.pty");
    let mut frames = recording.split_inclusive("\x1b[?2026l");
    for index in 0..4 {
        let panel = app.board.panel_mut(id).expect("panel");
        if index == 1 {
            panel.terminal_title = "[ . ] Action Required | Badge".into();
        }
        let terminal = panel.terminal().expect("terminal");
        if index == 0 {
            terminal.feed_static_bytes(b"\x1b[?2004h");
        }
        terminal.feed_static_bytes(frames.next().expect("frame").as_bytes());
        settle(&mut app, &ctx, id);
        let doc = app
            .board
            .panel(id)
            .expect("panel")
            .conversation()
            .current()
            .expect("read");
        assert!(horizon_core::active_question(Some(&doc)).is_some(), "frame {index}");
        assert!(app.panel_prompt_state(id).is_none());
        if let Some(catalog) = app.next_sync_catalog() {
            assert!(catalog.panels[0].active_prompt.is_none());
            assert!(catalog.panels[0].title_permission.is_none());
        } else {
            assert_ne!(index, 0, "missing first catalog");
        }
    }
    assert_eq!(*writes.lock().expect("writes"), b"");
}

/// After a change of the size, Codex can draw its open menu directly below the row of an earlier answer.
#[test]
fn sync_title_permission_has_buttons_below_an_earlier_answer() {
    let heading = APPROVAL.find("Would you like to run").expect("heading");
    let menu = APPROVAL[..heading].rfind('\n').expect("row") + 1;
    for answer in [
        "✔ You approved codex to run echo first this time",
        "✗ You did not approve codex to run echo first",
    ] {
        let (_temp, mut app) = test_app();
        let ctx = egui::Context::default();
        let (id, writes) = setup(&mut app);
        replace_screen(&app, id, &format!("{answer}\n\n\n{}", &APPROVAL[menu..]));
        settle(&mut app, &ctx, id);
        let approval = app.panel_prompt_state(id).expect("the open menu has buttons");
        assert_eq!(approval.controls, PromptBarControls::PermissionButtons);
        let catalog = app.next_sync_catalog().expect("catalog");
        let prompt = catalog.panels[0].active_prompt.as_ref().expect("away device");
        assert_eq!(prompt.prompt_id, approval.prompt_id);
        let action = SyncPromptAction::approve(&approval.prompt_id);
        app.dispatch_panel_prompt_action(id, approval.target, action, &ctx);
        assert_eq!(*writes.lock().expect("writes"), b"1", "{answer}");
    }
}

#[test]
fn sync_title_permission_requires_the_same_live_screen_on_a_windowless_home() {
    let (_temp, mut app) = test_app();
    let ctx = egui::Context::default();
    let (id, writes) = setup(&mut app);
    replace_screen(&app, id, QUESTION);
    settle(&mut app, &ctx, id);
    assert!(app.panel_prompt_state(id).is_none());
    let catalog = app.next_sync_catalog().expect("first catalog");
    assert!(catalog.panels[0].active_prompt.is_none());

    replace_screen(&app, id, APPROVAL);
    settle(&mut app, &ctx, id);
    let approval = app.panel_prompt_state(id).expect("proved permission");
    assert_eq!(approval.controls, PromptBarControls::PermissionButtons);
    let catalog = app.next_sync_catalog().expect("new cause under the same title");
    let home = &catalog.panels[0];
    let prompt = home.active_prompt.as_ref().expect("approval");
    assert_eq!(prompt.prompt_id, approval.prompt_id);
    assert_eq!(prompt.approve_bytes, b"1");
    assert_eq!(prompt.reject_bytes, b"3");
    assert!(
        prompt
            .resolve_action_bytes(&SyncPromptAction::reply_text(&prompt.prompt_id, "2"))
            .is_none()
    );
    app.pending_prompt_submits
        .push((id, Instant::now() + Duration::from_secs(30), vec![b'\r']));
    assert!(app.panel_prompt_state(id).is_none());
    let action = SyncPromptAction::approve(&approval.prompt_id);
    app.dispatch_panel_prompt_action(id, approval.target, action, &ctx);
    app.pending_prompt_submits.clear();
    let stale = app.panel_prompt_state(id).expect("still available");
    replace_screen(&app, id, QUESTION);
    let action = SyncPromptAction::reject(&stale.prompt_id);
    app.dispatch_panel_prompt_action(id, stale.target, action, &ctx);
    assert!(app.panel_prompt_state(id).is_none());
    settle(&mut app, &ctx, id);
    assert!(app.panel_prompt_state(id).is_none());

    replace_screen(&app, id, APPROVAL);
    settle(&mut app, &ctx, id);
    let reopened = app.panel_prompt_state(id).expect("reopened permission");
    assert_ne!(reopened.prompt_id, prompt.prompt_id);
    let action = SyncPromptAction::reject(&reopened.prompt_id);
    app.dispatch_panel_prompt_action(id, reopened.target, action, &ctx);
    assert_eq!(app.pending_prompt_submits.len(), 0);
    assert_eq!(*writes.lock().expect("writes"), b"3");
    assert!(app.panel_prompt_state(id).is_none());
    let catalog = app.next_sync_catalog().expect("withdraw consumed approval");
    assert!(catalog.panels[0].active_prompt.is_none());

    replace_screen(&app, id, APPROVAL);
    settle(&mut app, &ctx, id);
    assert!(app.panel_prompt_state(id).is_none(), "redraw allowed two decisions");
    app.board.panel_mut(id).expect("panel").terminal_title = "⠂ Working".into();
    app.refresh_attention(&ctx);
    app.board.panel_mut(id).expect("panel").terminal_title = "[ ! ] Action Required | Badge".into();
    settle(&mut app, &ctx, id);
    assert!(
        app.panel_prompt_state(id).is_none(),
        "a title spinner alone rearmed a visible menu"
    );
    app.board.panel_mut(id).expect("panel").terminal_title = "⠂ Working".into();
    replace_screen(&app, id, QUESTION);
    app.refresh_attention(&ctx);
    app.board.panel_mut(id).expect("panel").terminal_title = "[ ! ] Action Required | Badge".into();
    replace_screen(&app, id, APPROVAL);
    settle(&mut app, &ctx, id);
    let next = app.panel_prompt_state(id).expect("new wait");
    assert_ne!(next.prompt_id, reopened.prompt_id);
    let action = SyncPromptAction::approve(&next.prompt_id);
    app.dispatch_panel_prompt_action(id, next.target, action, &ctx);
    assert_eq!(app.pending_prompt_submits.len(), 0);
    assert_eq!(*writes.lock().expect("writes"), b"31");
}

#[test]
fn sync_title_permission_keeps_only_an_identical_screen_through_a_title_blink() {
    let (_temp, mut app) = test_app();
    let ctx = egui::Context::default();
    let (id, writes) = setup(&mut app);
    replace_screen(&app, id, APPROVAL);
    settle(&mut app, &ctx, id);
    let first = app.panel_prompt_state(id).expect("first approval");
    let panel = app.board.panel_mut(id).expect("panel");
    panel.terminal_title = "[ . ] Action Required | Badge".into();
    panel
        .terminal()
        .expect("terminal")
        .feed_static_bytes(b"\x1b]0;[ . ] Action Required | Badge\x07");
    app.refresh_attention(&ctx);
    let same = app.panel_prompt_state(id).expect("only the title blinked");
    assert_eq!(first.prompt_id, same.prompt_id);
    app.board.panel_mut(id).expect("panel").terminal_title = "[ ! ] Action Required | Badge".into();
    replace_screen(&app, id, &APPROVAL.replace("low tide", "new tide"));
    app.refresh_attention(&ctx);
    let action = SyncPromptAction::reject(&same.prompt_id);
    app.dispatch_panel_prompt_action(id, same.target, action, &ctx);
    assert_eq!(*writes.lock().expect("writes"), b"");
    settle(&mut app, &ctx, id);
    let next = app.panel_prompt_state(id).expect("changed command");
    assert_ne!(first.prompt_id, next.prompt_id);
}

#[test]
fn sync_title_permission_refuses_an_edit_without_selecting_persistent_access() {
    let (_temp, mut app) = test_app();
    let ctx = egui::Context::default();
    let (id, writes) = setup(&mut app);
    let menu = "Would you like to make the following edits?

  @@ -1 +1 @@
  -Blue
  +Gold

› 1. Yes, proceed (y)
  2. No, and tell Codex what to do differently (esc)

  Press enter to confirm or esc to cancel";
    replace_screen(&app, id, menu);
    settle(&mut app, &ctx, id);
    let edit = app.panel_prompt_state(id).expect("edit decision");
    let action = SyncPromptAction::reject(&edit.prompt_id);
    app.dispatch_panel_prompt_action(id, edit.target, action, &ctx);
    assert_eq!(*writes.lock().expect("writes"), b"2");
    assert_eq!(app.pending_prompt_submits.len(), 0);
}

#[test]
fn sync_title_permission_fails_closed_for_an_unrecognized_or_incomplete_menu() {
    let (_temp, mut app) = test_app();
    let ctx = egui::Context::default();
    let (id, writes) = setup(&mut app);
    for text in [
        APPROVAL.replace("Yes, proceed", "Switch profiles"),
        APPROVAL.replace("No, and tell", "Always allow and tell"),
        APPROVAL.replace("3. No", "4. No"),
        APPROVAL.replace("241mp", "241m1"),
        APPROVAL.replace("$ ", "Example "),
        format!("{APPROVAL}\r\nChoose a color"),
        APPROVAL.replace("3. No", "2. Choose a color\r\n  3. No"),
        APPROVAL.replace(
            "Would you like to run the following command?",
            "Would you like to proceed?",
        ),
        "\x1b[?1049h".into(),
    ] {
        replace_screen(&app, id, &text);
        settle(&mut app, &ctx, id);
        assert!(app.panel_prompt_state(id).is_none());
    }
    assert_eq!(*writes.lock().expect("writes"), b"");
}

#[test]
fn sync_title_permission_reserves_only_empty_space_during_a_recheck() {
    use egui::{Event, PointerButton, RawInput, ViewportId, pos2};

    let (_temp, mut app) = test_app();
    let ctx = egui::Context::default();
    let (id, writes) = setup(&mut app);
    let frame = |app: &mut HorizonApp, input| {
        let out = ctx
            .run_ui(input, |ui| {
                let response = app.render_sync_prompt_bar(ui, id, true);
                assert!(!response.interacted);
            })
            .discard_textures();
        out.viewport_output[&ViewportId::ROOT].repaint_delay
    };
    replace_screen(&app, id, APPROVAL);
    settle(&mut app, &ctx, id);
    frame(&mut app, RawInput::default());
    replace_screen(&app, id, QUESTION);
    assert!(app.panel_prompt_state(id).is_none());
    assert!(app.panel_prompt_bar_height(PanelId(id.0 + 1)).abs() < f32::EPSILON);
    let mut delay = Duration::ZERO;
    for _ in 0..5 {
        delay = frame(&mut app, RawInput::default());
    }
    assert!(delay > Duration::ZERO && delay <= super::SCREEN_ROW_GRACE);
    let pos = pos2(20.0, 20.0);
    frame(
        &mut app,
        RawInput {
            events: vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            ..RawInput::default()
        },
    );
    let rows = &mut app.panel_render_caches.brief_galleys.screen_rows;
    assert!(rows.get(&id).is_some_and(Option::is_some));
    rows.insert(id, Some(Instant::now()));
    frame(&mut app, RawInput::default());
    assert!((app.panel_prompt_bar_height(id) - super::PERMISSION_PROMPT_BAR_HEIGHT).abs() < f32::EPSILON);
    // Loss of focus may swallow the release. Clear the space and go idle.
    let wake = frame(
        &mut app,
        RawInput {
            focused: false,
            events: vec![Event::WindowFocused(false)],
            ..RawInput::default()
        },
    );
    assert!(wake.is_zero());
    assert!(app.panel_prompt_bar_height(id).abs() < f32::EPSILON);
    for _ in 0..5 {
        delay = frame(&mut app, RawInput::default());
    }
    assert_eq!(delay, Duration::MAX);
    assert_eq!(*writes.lock().expect("writes"), b"");
}

#[test]
fn sync_title_permission_can_reopen_only_after_a_settled_wait_and_absent_menu() {
    let (_temp, mut app) = test_app();
    let ctx = egui::Context::default();
    let (id, writes) = setup(&mut app);
    replace_screen(&app, id, APPROVAL);
    settle(&mut app, &ctx, id);
    let before = app.panel_prompt_state(id).expect("first title was a menu");
    let action = SyncPromptAction::reject(&before.prompt_id);
    app.dispatch_panel_prompt_action(id, before.target, action, &ctx);
    assert_eq!(*writes.lock().expect("writes"), b"3");

    // A partial redraw within the settle window cannot release the guard.
    app.board.panel_mut(id).expect("panel").terminal_title = "Badge".into();
    replace_screen(&app, id, QUESTION);
    app.refresh_attention(&ctx);
    assert!(app.attention.has_pending_settle());
    app.board.panel_mut(id).expect("panel").terminal_title = "[ ! ] Action Required | Badge".into();
    replace_screen(&app, id, APPROVAL);
    settle(&mut app, &ctx, id);
    assert!(app.panel_prompt_state(id).is_none());
    // A plain title can outlast the settle window without changing the screen.
    for absent in [false, true] {
        app.board.panel_mut(id).expect("panel").terminal_title = "Badge".into();
        if absent {
            replace_screen(&app, id, QUESTION);
        }
        app.refresh_attention(&ctx);
        assert!(
            app.attention.has_pending_settle(),
            "first plain title skipped the settle window"
        );
        std::thread::sleep(Duration::from_millis(425));
        app.refresh_attention(&ctx);
        assert!(!app.attention.has_pending_settle());
        app.board.panel_mut(id).expect("panel").terminal_title = "[ ! ] Action Required | Badge".into();
        replace_screen(&app, id, APPROVAL);
        settle(&mut app, &ctx, id);
        assert_eq!(
            app.panel_prompt_state(id).is_some(),
            absent,
            "a title transition alone cannot rearm"
        );
    }
    let next = app.panel_prompt_state(id).expect("menu reopened");
    assert_ne!(before.prompt_id, next.prompt_id);
    assert_eq!(*writes.lock().expect("writes"), b"3");
}
