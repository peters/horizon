use horizon_core::{CanvasViewState, Config, RuntimeState, StartupDecision, WindowConfig};

use super::super::HorizonApp;
use super::super::session_manager::{SessionSwitchShutdownState, session_switch_shutdown_state};
use super::super::test_support::{
    TestWindow, drawn_texts, editor_workspace_state, raw_input, run_app_frame_with_input,
    test_app_with_config_and_startup,
};

fn runtime_with_staggered_workspaces(prefix: &str) -> RuntimeState {
    RuntimeState {
        workspaces: vec![
            editor_workspace_state(&format!("{prefix}-left"), [100.0, 300.0]),
            editor_workspace_state(&format!("{prefix}-right"), [800.0, 700.0]),
        ],
        ..RuntimeState::default()
    }
}

#[test]
fn session_switch_timeout_detaches_terminals_but_never_bypasses_browser_cleanup() {
    assert_eq!(
        session_switch_shutdown_state(false, true, true),
        SessionSwitchShutdownState::Complete
    );
    assert_eq!(
        session_switch_shutdown_state(false, false, true),
        SessionSwitchShutdownState::AbortForBrowser
    );
    assert_eq!(
        session_switch_shutdown_state(false, false, false),
        SessionSwitchShutdownState::Waiting
    );
    assert_eq!(
        session_switch_shutdown_state(true, true, false),
        SessionSwitchShutdownState::Complete
    );
}

#[test]
fn persistent_session_switch_waits_for_viewport_before_finalizing_target() {
    let mut config = Config::default();
    config.features.organize_workspaces_on_session_load = true;
    let (temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(runtime_with_staggered_workspaces("old")),
        },
    );
    let old_session = app
        .session_store
        .create_session_from_runtime(runtime_with_staggered_workspaces("old"))
        .expect("old persistent session");
    app.activate_persistent_session(&old_session);
    app.root_viewport_stabilizer = None;
    let target = app
        .session_store
        .create_session_from_runtime(runtime_with_staggered_workspaces("target"))
        .expect("target persistent session");
    let target_before = std::fs::read(&target.runtime_state_path).expect("target runtime before switch");

    app.activate_runtime_session(&ctx, &target);
    let _ = run_app_frame_with_input(&ctx, &mut app, raw_input([900.0, 700.0], None));

    assert!(app.root_viewport_stabilizer.is_some());
    assert!(app.startup_workspace_organization_pending);
    assert_eq!(
        std::fs::read(&target.runtime_state_path).expect("target runtime while pending"),
        target_before
    );

    app.root_viewport_stabilizer = None;
    let _ = run_app_frame_with_input(&ctx, &mut app, raw_input([1400.0, 900.0], None));
    let left = app
        .board
        .workspace_id_by_local_id("target-left")
        .and_then(|id| app.board.workspace(id))
        .expect("target left");
    let right = app
        .board
        .workspace_id_by_local_id("target-right")
        .and_then(|id| app.board.workspace(id))
        .expect("target right");
    assert!((left.position[1] - right.position[1]).abs() <= 0.01);
    if app.runtime_dirty_since.is_some() {
        app.runtime_dirty_since = Some(
            std::time::Instant::now()
                .checked_sub(std::time::Duration::from_secs(1))
                .expect("test clock supports a one-second lookback"),
        );
        app.flush_runtime_if_dirty();
    }
    crate::app::test_support::wait_for_session_saves(&app);
    let saved_target = RuntimeState::load(&target.runtime_state_path)
        .expect("load target runtime after switch")
        .expect("target runtime exists after switch");
    let saved_left = saved_target
        .workspaces
        .iter()
        .find(|workspace| workspace.local_id == "target-left")
        .expect("saved target left");
    let saved_right = saved_target
        .workspaces
        .iter()
        .find(|workspace| workspace.local_id == "target-right")
        .expect("saved target right");
    let saved_left_y = saved_left.position.expect("saved target left position")[1];
    let saved_right_y = saved_right.position.expect("saved target right position")[1];
    assert!((saved_left_y - saved_right_y).abs() <= 0.01);
    assert!(temp.path().join(".horizon").exists());
}

/// The view of the target session is kept as it was saved while the window
/// settles. The window that the target session saved is not taken: a switch
/// inside one window keeps the size and the place of that window.
#[test]
fn the_saved_view_of_the_target_is_protected_and_the_window_stays_during_session_switch() {
    let config = crate::app::test_support::fixture_config();
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(runtime_with_staggered_workspaces("old")),
        },
    );
    app.root_viewport_stabilizer = None;
    let mut target_runtime = runtime_with_staggered_workspaces("target");
    target_runtime.canvas_view = Some(CanvasViewState::new([240.0, -90.0], 1.25));
    target_runtime.window = Some(WindowConfig {
        width: 1800.0,
        height: 1100.0,
        x: Some(120.0),
        y: Some(80.0),
    });
    let target = app
        .session_store
        .create_session_from_runtime(target_runtime)
        .expect("target persistent session");
    let target_before = std::fs::read(&target.runtime_state_path).expect("target runtime before switch");

    let geometry = |window: &WindowConfig| (window.width, window.height, window.x, window.y);
    let window = geometry(&app.window_config);

    app.activate_runtime_session(&ctx, &target);
    let _ = run_app_frame_with_input(&ctx, &mut app, raw_input([900.0, 700.0], None));

    assert!(app.root_viewport_stabilizer.is_some());
    assert!(!app.startup_workspace_organization_pending);
    assert!(app.initial_pan_done);
    assert_eq!(
        geometry(&app.window_config),
        window,
        "the switch keeps the window of before it"
    );
    assert_eq!(
        std::fs::read(&target.runtime_state_path).expect("target runtime while pending"),
        target_before
    );

    let _ = run_app_frame_with_input(&ctx, &mut app, raw_input([1800.0, 1100.0], Some([10.0, 20.0])));
    assert!(app.root_viewport_stabilizer.is_some());
    assert_eq!(
        geometry(&app.window_config),
        window,
        "a frame of a window that still settles changes nothing"
    );
    assert_eq!(
        std::fs::read(&target.runtime_state_path).expect("target runtime while stale position is observed"),
        target_before
    );
}

#[cfg(target_os = "linux")]
#[test]
fn session_switch_cancels_native_input_before_panel_ids_are_reused() {
    #[derive(Debug)]
    struct File(std::path::PathBuf);
    impl egui::DroppedFile for File {
        fn path(&self) -> &std::path::Path {
            &self.0
        }
        fn bytes(&self) -> Result<Vec<u8>, String> {
            Ok(b"synthetic stale drop".to_vec())
        }
    }
    let config = crate::app::test_support::fixture_config();
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(runtime_with_staggered_workspaces("old")),
        },
    );
    app.root_viewport_stabilizer = None;
    let target = app
        .session_store
        .create_session_from_runtime(runtime_with_staggered_workspaces("target"))
        .expect("target session");
    let input = app.observed_keyboard_inputs.clone();
    input.native_context(&ctx);

    input.native_window_seen(10);
    input.native_focus(10, true);
    input.native_recipient_publisher()(egui::ViewportId::ROOT, 1.0, Some(horizon_core::PanelId(1)), false);
    let queued = input.native_paste_request(10).expect("queued request");
    let pending = input.native_paste_request(10).expect("pending request");
    input.native_paste(queued, vec![std::path::PathBuf::from("/tmp/old.txt")]);
    let token = input
        .native_drop_position(10, [10.0, 20.0], vec![std::path::PathBuf::from("/tmp/old.txt")])
        .expect("admitted drop");
    let files: Vec<egui::DroppedFileHandle> = vec![std::sync::Arc::new(File(token))];
    ctx.input_mut(|input| input.raw.dropped_files = files.clone());
    app.begin_session_switch(&target);
    assert!(ctx.input(|input| input.raw.dropped_files.is_empty()));
    assert!(
        input
            .take_native_drop_position(egui::ViewportId::ROOT, &files)
            .is_none()
    );
    input.native_paste(pending, vec![std::path::PathBuf::from("/tmp/late.png")]);
    assert!(input.take_native_pastes().is_empty());
    assert!(input.native_paste_request(10).is_none());
    let _ = app.poll_session_switch(&ctx);
    input.set_wayland_backend(true);
    ctx.input_mut(|input| input.raw.dropped_files = files);
    let panels = app.board.panels.len();
    app.handle_root_file_drop(&ctx);
    assert_eq!(
        app.board.panels.len(),
        panels,
        "stale raw drop opened a file on the replacement board"
    );
    input.native_paste(pending, vec![std::path::PathBuf::from("/tmp/later.png")]);
    assert!(input.take_native_pastes().is_empty());
}

#[test]
fn session_switch_closes_the_details_drawer_before_panel_ids_are_reused() {
    let config = crate::app::test_support::fixture_config();
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(runtime_with_staggered_workspaces("old")),
        },
    );
    app.root_viewport_stabilizer = None;
    let target = app
        .session_store
        .create_session_from_runtime(runtime_with_staggered_workspaces("target"))
        .expect("target session");
    app.details_drawer.panel = Some(horizon_core::PanelId(1));
    app.details_drawer.copied_until = Some(f64::MAX);

    app.begin_session_switch(&target);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while app.details_drawer.panel.is_some() && std::time::Instant::now() < deadline {
        let _ = app.poll_session_switch(&ctx);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    assert!(
        app.details_drawer.panel.is_none(),
        "the drawer of the old session stayed open for a reused panel id"
    );
    assert!(app.details_drawer.copied_until.is_none());
}

fn click_events(pos: egui::Pos2, pressed: bool) -> Vec<egui::Event> {
    vec![
        egui::Event::PointerMoved(pos),
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        },
    ]
}

fn session_manager_frame(
    ctx: &egui::Context,
    app: &mut HorizonApp,
    events: Vec<egui::Event>,
    probe: Option<egui::Pos2>,
) -> Option<egui::LayerId> {
    use crate::test_egui::DiscardTextures;

    let mut input = raw_input([1400.0, 900.0], None);
    input.events = events;
    let mut top_layer = None;
    let mut frame = eframe::Frame::_new_kittest();
    let _ = ctx
        .run_ui(input, |ui| {
            eframe::App::ui(app, ui, &mut frame);
            top_layer = probe.and_then(|pos| ui.ctx().layer_id_at(pos));
        })
        .discard_textures();
    top_layer
}

#[test]
fn the_session_card_stays_above_the_backdrop_after_a_backdrop_dismissal() {
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &crate::app::test_support::fixture_config(),
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    ctx.all_styles_mut(|style| style.animation_time = 0.0);

    app.toggle_session_manager();
    let opened_at = std::time::Instant::now()
        .checked_sub(std::time::Duration::from_secs(1))
        .expect("the process started more than a second ago");
    app.session_manager.as_mut().expect("the manager is open").opened_at = opened_at;
    session_manager_frame(&ctx, &mut app, Vec::new(), None);
    session_manager_frame(&ctx, &mut app, Vec::new(), None);

    let outside = egui::Pos2::new(8.0, 880.0);
    let mut click = click_events(outside, true);
    click.extend(click_events(outside, false));
    session_manager_frame(&ctx, &mut app, click, None);
    assert!(app.session_manager.is_none(), "a backdrop click closes the manager");
    // Frames pass before the manager opens again, so egui sees both areas as new and
    // raises both: a stable sort then keeps the order that the backdrop click left.
    session_manager_frame(&ctx, &mut app, Vec::new(), None);
    session_manager_frame(&ctx, &mut app, Vec::new(), None);

    app.toggle_session_manager();
    session_manager_frame(&ctx, &mut app, Vec::new(), None);
    let centre = egui::Pos2::new(700.0, 450.0);
    let layer = session_manager_frame(&ctx, &mut app, Vec::new(), Some(centre));
    assert_eq!(
        layer.expect("a layer under the card").id,
        egui::Id::unique("session_manager_modal"),
        "the reopened card must sit above the backdrop"
    );
}

fn geometry_commands(output: &egui::FullOutput) -> Vec<egui::ViewportCommand> {
    output
        .viewport_output
        .values()
        .flat_map(|viewport| viewport.commands.iter())
        .filter(|command| {
            matches!(
                command,
                egui::ViewportCommand::InnerSize(_) | egui::ViewportCommand::OuterPosition(_)
            )
        })
        .cloned()
        .collect()
}

#[test]
fn a_new_session_of_the_sessions_overlay_keeps_the_size_of_the_window() {
    const SIZE: [f32; 2] = [1100.0, 700.0];
    let mut window = TestWindow::new(SIZE, vec![editor_workspace_state("old", [40.0, 40.0])]);
    let settings = window.app.template_config.window.clone();
    assert!(
        (settings.width - SIZE[0]).abs() > 100.0 && (settings.height - SIZE[1]).abs() > 100.0,
        "the window of the test is not the window of the settings: {settings:?}"
    );
    assert!(
        (window.app.window_config.width - SIZE[0]).abs() <= 1.0,
        "the frames before the switch read the size of the window: {:?}",
        window.app.window_config
    );

    window.app.toggle_session_manager();
    for _ in 0..3 {
        let _ = window.frame(Vec::new());
    }
    let drawn = drawn_texts(&window.frame(Vec::new()));
    let button = drawn
        .iter()
        .find(|entry| entry.text == "Open New Session")
        .unwrap_or_else(|| panic!("the overlay draws its button: {drawn:?}"))
        .rect
        .center();
    let press = |pressed| egui::Event::PointerButton {
        pos: button,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };

    let mut commands = Vec::new();
    let mut events = vec![
        vec![egui::Event::PointerMoved(button)],
        vec![press(true)],
        vec![press(false)],
    ];
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while window.app.board.workspace_id_by_local_id("old").is_some() || window.app.session_manager.is_some() {
        assert!(
            std::time::Instant::now() < deadline,
            "the new session replaces the board of the old one"
        );
        let output = window.frame(if events.is_empty() {
            Vec::new()
        } else {
            events.remove(0)
        });
        commands.extend(geometry_commands(&output));
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    window.app.root_viewport_stabilizer = None;
    for _ in 0..3 {
        commands.extend(geometry_commands(&window.frame(Vec::new())));
    }

    assert!(
        commands.is_empty(),
        "a switch inside one window sends the window no size and no place: {commands:?}"
    );
    let kept = &window.app.window_config;
    assert!(
        (kept.width - SIZE[0]).abs() <= 1.0 && (kept.height - SIZE[1]).abs() <= 1.0,
        "the new session keeps the size of the window that shows it: {kept:?}"
    );
}
