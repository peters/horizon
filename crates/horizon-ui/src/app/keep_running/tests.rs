use std::time::Duration;

use egui::{Context, Event, Key, Modifiers, ViewportCommand};
use horizon_core::{PanelKind, PanelOptions, WindowCloseSetting};

use crate::app::test_support::{raw_input, test_app};
use crate::test_egui::DiscardTextures;

use super::CloseAnswer;

fn persistent_test_app() -> (tempfile::TempDir, crate::app::HorizonApp) {
    let (temp, mut app) = test_app();
    let session = app
        .session_store
        .create_new_session(&app.template_config)
        .expect("persistent session");
    app.activate_persistent_session(&session);
    assert!(app.holds_session_lease());
    (temp, app)
}

#[cfg(unix)]
fn spawn_live_command_panel(
    app: &mut crate::app::HorizonApp,
    workspace: horizon_core::WorkspaceId,
) -> horizon_core::PanelId {
    app.board
        .create_panel(
            PanelOptions {
                kind: PanelKind::Command,
                command: Some("sh".to_owned()),
                args: vec!["-c".to_owned(), "sleep 30".to_owned()],
                name: Some("worker".to_owned()),
                ..PanelOptions::default()
            },
            workspace,
        )
        .expect("command panel")
}

fn device_panel(app: &mut crate::app::HorizonApp, workspace: horizon_core::WorkspaceId) -> horizon_core::PanelId {
    app.board
        .create_panel(
            PanelOptions {
                kind: PanelKind::Device,
                command: Some("127.0.0.1:5900".to_owned()),
                name: Some("device".to_owned()),
                ..PanelOptions::default()
            },
            workspace,
        )
        .expect("device panel")
}

fn viewport_commands(output: &egui::FullOutput) -> Vec<ViewportCommand> {
    output
        .viewport_output
        .get(&egui::ViewportId::ROOT)
        .map(|viewport| viewport.commands.clone())
        .unwrap_or_default()
}

fn run_close_modal(app: &mut crate::app::HorizonApp, ctx: &Context, events: Vec<Event>) -> egui::FullOutput {
    let mut input = raw_input([1200.0, 800.0], None);
    input.events = events;
    ctx.run_ui(input, |ui| app.show_close_ask(ui.ctx())).discard_textures()
}

fn key_event(key: Key) -> Vec<Event> {
    vec![
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        },
        Event::Key {
            key,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: Modifiers::NONE,
        },
    ]
}

fn rendered_texts(output: &egui::FullOutput) -> Vec<String> {
    output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) => Some(text.galley.job.text.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn ask_mode_with_no_running_programs_begins_shutdown_without_dialog() {
    let (_temp, mut app) = persistent_test_app();
    let ws = app.board.create_workspace("empty");
    device_panel(&mut app, ws);
    let ctx = Context::default();

    let output = ctx
        .run_ui(raw_input([1200.0, 800.0], None), |ui| app.close_main_window(ui.ctx()))
        .discard_textures();

    assert!(app.keep_running.ask.is_none());
    assert!(app.shutdown_progress.is_some());
    assert!(viewport_commands(&output).contains(&ViewportCommand::CancelClose));
}

#[cfg(unix)]
#[test]
fn ask_mode_with_running_program_opens_dialog_and_enter_hides_window() {
    let (_temp, mut app) = persistent_test_app();
    let ws = app.board.create_workspace("work");
    spawn_live_command_panel(&mut app, ws);
    let ctx = Context::default();

    app.close_main_window(&ctx);
    assert!(app.keep_running.ask.is_some());
    assert!(app.host_dialog_open());
    assert!(app.shutdown_progress.is_none());

    // A second close request while waiting does not reset the dialog.
    app.close_main_window(&ctx);
    assert!(app.keep_running.ask.is_some());

    // Prime Modal area layout on frame 1; shapes paint from frame 2 onward.
    let _ = run_close_modal(&mut app, &ctx, Vec::new());
    let output = run_close_modal(&mut app, &ctx, Vec::new());
    let texts = rendered_texts(&output);
    assert!(texts.iter().any(|text| text == "Close Horizon?"), "{texts:?}");
    assert!(texts.iter().any(|text| text == "1 program is running."), "{texts:?}");
    assert!(
        texts.iter().any(|text| text == "Keep running in the background"),
        "{texts:?}"
    );
    assert!(texts.iter().any(|text| text == "Remember this choice"), "{texts:?}");

    // Enter selects the primary non-destructive action and hides the window.
    let output = run_close_modal(&mut app, &ctx, key_event(Key::Enter));
    assert!(app.keep_running.ask.is_none());
    assert!(app.keep_running.hidden);
    assert!(app.shutdown_progress.is_none());
    let cmds = viewport_commands(&output);
    assert!(cmds.contains(&ViewportCommand::Visible(false)));
    assert!(cmds.contains(&ViewportCommand::CancelClose));
}

#[cfg(unix)]
#[test]
fn clicking_keep_running_button_hides_window() {
    let (_temp, mut app) = persistent_test_app();
    let ws = app.board.create_workspace("work");
    spawn_live_command_panel(&mut app, ws);
    let ctx = Context::default();

    app.close_main_window(&ctx);
    let _ = run_close_modal(&mut app, &ctx, Vec::new());
    let output = run_close_modal(&mut app, &ctx, Vec::new());

    let button_center = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) if text.galley.job.text == "Keep running in the background" => {
                Some(text.pos + text.galley.size() * 0.5)
            }
            _ => None,
        })
        .expect("Keep running in the background button text");

    // Hover and click the primary button with pointer events (no Enter key).
    let _ = run_close_modal(&mut app, &ctx, vec![Event::PointerMoved(button_center)]);
    let output = run_close_modal(
        &mut app,
        &ctx,
        vec![
            Event::PointerMoved(button_center),
            Event::PointerButton {
                pos: button_center,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
            Event::PointerButton {
                pos: button_center,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ],
    );

    assert!(
        app.keep_running.ask.is_none(),
        "clicking primary button must close modal"
    );
    assert!(app.keep_running.hidden, "clicking primary button must hide window");
    assert!(app.shutdown_progress.is_none());
    let cmds = viewport_commands(&output);
    assert!(cmds.contains(&ViewportCommand::Visible(false)));
    assert!(cmds.contains(&ViewportCommand::CancelClose));
}

#[cfg(unix)]
#[test]
fn escape_cancels_close_dialog_without_persisting_remembered_choice() {
    let (_temp, mut app) = persistent_test_app();
    let ws = app.board.create_workspace("work");
    spawn_live_command_panel(&mut app, ws);
    let ctx = Context::default();

    app.close_main_window(&ctx);
    app.keep_running.ask.as_mut().expect("ask").remember = true;

    let _ = run_close_modal(&mut app, &ctx, Vec::new());
    let _ = run_close_modal(&mut app, &ctx, key_event(Key::Escape));

    assert!(app.keep_running.ask.is_none());
    assert!(!app.keep_running.hidden);
    assert!(app.shutdown_progress.is_none());
    assert_eq!(app.template_config.features.when_window_closes, WindowCloseSetting::Ask);
}

#[cfg(unix)]
#[test]
fn remember_choice_persists_keep_running_and_quit() {
    let (_temp, mut app) = persistent_test_app();
    let ws = app.board.create_workspace("work");
    spawn_live_command_panel(&mut app, ws);
    let ctx = Context::default();

    app.close_main_window(&ctx);
    app.keep_running.ask.as_mut().expect("ask").remember = true;
    app.answer_close_ask(&ctx, CloseAnswer::KeepRunning);
    app.wait_for_settings_io();

    assert!(app.keep_running.hidden);
    assert_eq!(
        app.template_config.features.when_window_closes,
        WindowCloseSetting::KeepRunning
    );

    // Show again and test remembering Quit.
    app.show_main_window(&ctx);
    assert!(!app.keep_running.hidden);
    app.template_config.features.when_window_closes = WindowCloseSetting::Ask;
    app.close_main_window(&ctx);
    app.keep_running.ask.as_mut().expect("ask").remember = true;
    app.answer_close_ask(&ctx, CloseAnswer::Quit);
    app.wait_for_settings_io();

    assert!(app.shutdown_progress.is_some());
    assert_eq!(
        app.template_config.features.when_window_closes,
        WindowCloseSetting::Quit
    );
}

#[cfg(unix)]
#[test]
fn window_without_session_lease_never_hides_and_enter_does_not_quit() {
    let (_temp, mut app) = test_app();
    assert!(!app.holds_session_lease());
    app.template_config.features.when_window_closes = WindowCloseSetting::KeepRunning;
    let ws = app.board.create_workspace("ephemeral");
    spawn_live_command_panel(&mut app, ws);
    let ctx = Context::default();

    // Even with KeepRunning configured, a window without a lease asks instead of hiding.
    app.close_main_window(&ctx);
    assert!(!app.keep_running.hidden);
    assert!(app.keep_running.ask.is_some());

    // Prime Modal area layout on frame 1; shapes paint from frame 2 onward.
    let _ = run_close_modal(&mut app, &ctx, Vec::new());
    let output = run_close_modal(&mut app, &ctx, Vec::new());
    let texts = rendered_texts(&output);
    assert!(
        !texts.iter().any(|text| text == "Keep running in the background"),
        "ephemeral window must not offer hide: {texts:?}"
    );
    assert!(
        !texts.iter().any(|text| text == "Remember this choice"),
        "ephemeral window must not offer remember: {texts:?}"
    );
    assert!(texts.iter().any(|text| text == "End them and quit"), "{texts:?}");

    // Enter must never destroy running programs when hide is unavailable.
    let _ = run_close_modal(&mut app, &ctx, key_event(Key::Enter));
    assert!(app.keep_running.ask.is_some());
    assert!(app.shutdown_progress.is_none());
}

#[cfg(unix)]
#[test]
fn menu_quit_asks_when_programs_run_and_enter_never_quits() {
    let (_temp, mut app) = persistent_test_app();
    let ws = app.board.create_workspace("work");
    spawn_live_command_panel(&mut app, ws);
    let ctx = Context::default();

    app.request_quit();
    assert!(app.keep_running.ask.as_ref().is_some_and(|ask| ask.from_menu));

    // Prime Modal area layout on frame 1; shapes paint from frame 2 onward.
    let _ = run_close_modal(&mut app, &ctx, Vec::new());
    let output = run_close_modal(&mut app, &ctx, Vec::new());
    let texts = rendered_texts(&output);
    assert!(texts.iter().any(|text| text == "End 1 program and quit?"), "{texts:?}");
    assert!(texts.iter().any(|text| text == "Quit"), "{texts:?}");
    assert!(!texts.iter().any(|text| text == "Keep running in the background"));

    let _ = run_close_modal(&mut app, &ctx, key_event(Key::Enter));
    assert!(app.keep_running.ask.is_some(), "Enter must not quit");
    assert!(app.shutdown_progress.is_none());

    app.answer_close_ask(&ctx, CloseAnswer::Quit);
    assert!(app.shutdown_progress.is_some());
}

#[cfg(target_os = "linux")]
#[test]
fn wayland_cannot_hide_and_closes_directly() {
    let (_temp, mut app) = persistent_test_app();
    app.observed_keyboard_inputs.set_wayland_backend(true);
    let ws = app.board.create_workspace("work");
    spawn_live_command_panel(&mut app, ws);
    let ctx = Context::default();

    assert!(!app.can_hide_main_window());
    app.close_main_window(&ctx);
    assert!(app.keep_running.ask.is_none());
    assert!(!app.keep_running.hidden);
    assert!(app.shutdown_progress.is_some());
}

#[cfg(unix)]
#[test]
fn hidden_window_answers_wake_request_and_reveals_itself() {
    let (_temp, mut app) = persistent_test_app();
    let home_root = app.session_store.home().root().to_path_buf();
    let ctx = Context::default();

    app.hide_main_window(&ctx);
    assert!(app.is_hidden_keep_running());

    let home_for_caller = home_root.clone();
    let caller = std::thread::spawn(move || {
        horizon_core::window_wake::ask_window_with(&home_for_caller, Duration::from_secs(2))
    });

    // Wait for caller to write the request, then let the worker claim and answer it.
    let mut revealed = false;
    for _ in 0..100 {
        let pending = horizon_core::window_wake::has_pending(&home_root, horizon_core::window_wake::now_millis());
        app.poll_window_wake(&ctx, pending);
        if !app.is_hidden_keep_running() {
            revealed = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }

    let answer = caller.join().expect("caller thread").expect("wake result");
    assert!(revealed, "hidden window must unhide on wake request");
    assert_eq!(answer, Some(horizon_core::window_wake::Answer::Shown));
}

#[cfg(unix)]
#[test]
fn quit_mode_visible_window_refuses_wake_with_keep_running_off() {
    let (_temp, mut app) = persistent_test_app();
    app.template_config.features.when_window_closes = WindowCloseSetting::Quit;
    let home_root = app.session_store.home().root().to_path_buf();
    let ctx = Context::default();

    let home_for_caller = home_root.clone();
    let caller = std::thread::spawn(move || {
        horizon_core::window_wake::ask_window_with(&home_for_caller, Duration::from_secs(2))
    });

    for _ in 0..100 {
        let pending = horizon_core::window_wake::has_pending(&home_root, horizon_core::window_wake::now_millis());
        app.poll_window_wake(&ctx, pending);
        if caller.is_finished() {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }

    let answer = caller.join().expect("caller thread").expect("wake result");
    assert_eq!(
        answer,
        Some(horizon_core::window_wake::Answer::Refused {
            reason: horizon_core::window_wake::KEEP_RUNNING_OFF.to_owned(),
        })
    );
}

#[test]
fn close_workspace_panels_asks_over_window_and_skips_empty_workspace() {
    let (_temp, mut app) = persistent_test_app();
    let empty = app.board.create_workspace("Empty");
    app.request_close_workspace_panels(empty);
    assert!(app.pending_close_workspace_panels.is_none());

    let occupied = app.board.create_workspace("Occupied");
    let panel = device_panel(&mut app, occupied);
    app.request_close_workspace_panels(occupied);
    assert_eq!(app.pending_close_workspace_panels, Some(occupied));
    assert!(app.host_dialog_open());

    let ctx = Context::default();
    let _ = ctx
        .run_ui(raw_input([1200.0, 800.0], None), |ui| {
            app.show_close_workspace_panels_ask(ui.ctx());
        })
        .discard_textures();
    let output = ctx
        .run_ui(raw_input([1200.0, 800.0], None), |ui| {
            app.show_close_workspace_panels_ask(ui.ctx());
        })
        .discard_textures();
    let texts = rendered_texts(&output);
    assert!(
        texts.iter().any(|text| text == "Close 1 panel in Occupied?"),
        "{texts:?}"
    );
    assert!(texts.iter().any(|text| text == "Close all panels"), "{texts:?}");

    // Escape cancels without closing the panel.
    let mut esc_input = raw_input([1200.0, 800.0], None);
    esc_input.events = key_event(Key::Escape);
    let _ = ctx
        .run_ui(esc_input, |ui| app.show_close_workspace_panels_ask(ui.ctx()))
        .discard_textures();
    assert!(app.pending_close_workspace_panels.is_none());
    assert!(app.board.panel(panel).is_some());
}

#[test]
fn settings_disables_keep_running_without_session_lease_and_preserves_stored_value() {
    let (_temp, mut app) = test_app();
    assert!(!app.can_hide_main_window());
    app.template_config.features.when_window_closes = WindowCloseSetting::KeepRunning;
    app.toggle_settings();

    let ctx = Context::default();
    let output = ctx
        .run_ui(raw_input([1200.0, 800.0], None), |ui| app.render_settings(ui))
        .discard_textures();
    let texts = rendered_texts(&output);
    assert!(
        texts.iter().any(|text| text == "When the window is closed"),
        "{texts:?}"
    );
    assert!(
        texts.iter().any(|text| text.contains("cannot keep running hidden")),
        "disabled helper note must show when window cannot hide: {texts:?}"
    );
    assert_eq!(
        app.template_config.features.when_window_closes,
        WindowCloseSetting::KeepRunning,
        "stored preference must not be overwritten"
    );
}
