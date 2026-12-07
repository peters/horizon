use egui::{Context, Pos2, Vec2};
use horizon_core::{
    BoardViewsState, CanvasViewState, Config, RuntimeState, StartupDecision, WindowConfig, WorkspaceState,
};

use crate::app::HorizonApp;
use crate::app::test_support::{
    editor_workspace_state, raw_input, run_app_frame_with_input, test_app_with_config_and_startup,
};

const SIZE: [f32; 2] = [1400.0, 900.0];

fn start(
    workspaces: Vec<WorkspaceState>,
    saved: Option<(CanvasViewState, BoardViewsState)>,
    organize: bool,
) -> (tempfile::TempDir, Context, HorizonApp) {
    let mut config = Config::default();
    config.features.organize_workspaces_on_session_load = organize;
    let (canvas_view, board_views) = saved.map_or_else(Default::default, |(view, views)| (Some(view), views));
    let (temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState {
                window: Some(WindowConfig {
                    width: SIZE[0],
                    height: SIZE[1],
                    x: None,
                    y: None,
                }),
                canvas_view,
                board_views,
                workspaces,
                ..RuntimeState::default()
            }),
        },
    );
    app.theme_applied = true;
    (temp, ctx, app)
}

fn frame(ctx: &Context, app: &mut HorizonApp) {
    app.root_viewport_stabilizer = None;
    let _ = run_app_frame_with_input(ctx, app, raw_input(SIZE, None));
}

fn view_center(ctx: &Context, app: &HorizonApp) -> Pos2 {
    let canvas_rect = app.canvas_rect(ctx);
    app.screen_to_canvas(canvas_rect, canvas_rect.center())
}

fn frame_of(app: &HorizonApp, local_id: &str) -> (Pos2, Vec2) {
    let workspace_id = app.board.workspace_id_by_local_id(local_id).expect("workspace");
    app.workspace_focus_frame(workspace_id).expect("workspace frame")
}

/// Puts `point` at the centre of the view, as a pan of the person does, and
/// gives the view that a save of that frame keeps.
fn look_at(ctx: &Context, app: &mut HorizonApp, point: Pos2) -> (CanvasViewState, BoardViewsState) {
    let canvas_rect = app.canvas_rect(ctx);
    let center = canvas_rect.center();
    app.canvas_view.align_canvas_point_to_screen(
        [canvas_rect.min.x, canvas_rect.min.y],
        [point.x, point.y],
        [center.x, center.y],
    );
    app.mark_runtime_dirty();
    frame(ctx, app);
    (app.canvas_view, app.board_views_for_save())
}

fn assert_near(actual: Pos2, expected: Pos2) {
    assert!((actual - expected).length() < 0.5, "{actual:?} is not {expected:?}");
}

#[test]
fn local_board_opens_on_the_saved_view_after_its_workspace_moved() {
    let (_temp, ctx, mut app) = start(
        vec![
            editor_workspace_state("near", [0.0, 0.0]),
            editor_workspace_state("far", [6000.0, 3000.0]),
        ],
        None,
        false,
    );
    frame(&ctx, &mut app);
    let saved = look_at(&ctx, &mut app, Pos2::new(6300.0, 3200.0));
    let local = saved.1.local.as_ref().expect("local view");
    assert_eq!(local.anchor.as_deref(), Some("far"));

    let (_temp, ctx, mut app) = start(
        vec![
            editor_workspace_state("near", [0.0, 0.0]),
            editor_workspace_state("far", [9000.0, -2000.0]),
        ],
        Some(saved),
        false,
    );
    frame(&ctx, &mut app);

    assert_near(view_center(&ctx, &app), Pos2::new(9300.0, -1800.0));
}

#[test]
fn local_board_without_the_saved_workspace_opens_on_its_nearest_neighbour() {
    let (_temp, ctx, mut app) = start(
        vec![
            editor_workspace_state("near", [0.0, 0.0]),
            editor_workspace_state("mid", [2500.0, 0.0]),
            editor_workspace_state("far", [6000.0, 3000.0]),
        ],
        None,
        false,
    );
    frame(&ctx, &mut app);
    let saved = look_at(&ctx, &mut app, Pos2::new(6300.0, 3200.0));

    let (_temp, ctx, mut app) = start(
        vec![
            editor_workspace_state("near", [0.0, 0.0]),
            editor_workspace_state("mid", [2500.0, 0.0]),
        ],
        Some(saved),
        false,
    );
    frame(&ctx, &mut app);

    let (pos, size) = frame_of(&app, "mid");
    assert_near(view_center(&ctx, &app), pos + size * 0.5);
    let active = app.board.active_workspace.and_then(|id| app.board.workspace(id));
    assert_eq!(
        active.map(|workspace| workspace.name.as_str()),
        Some("mid"),
        "the selection goes to the workspace in view"
    );
}

#[test]
fn startup_tidy_keeps_the_saved_view_on_its_workspace() {
    let workspaces = |right: [f32; 2]| {
        vec![
            editor_workspace_state("left", [100.0, 300.0]),
            editor_workspace_state("right", right),
        ]
    };
    let (_temp, ctx, mut app) = start(workspaces([700.0, 500.0]), None, true);
    frame(&ctx, &mut app);
    let offset = Vec2::new(150.0, 100.0);
    let target = frame_of(&app, "right").0 + offset;
    let saved = look_at(&ctx, &mut app, target);

    // The session file has `right` at another place, and the tidy moves it back into the row.
    let (_temp, ctx, mut app) = start(workspaces([3000.0, 900.0]), Some(saved), true);
    frame(&ctx, &mut app);

    assert!(!app.startup_workspace_organization_pending);
    assert_near(view_center(&ctx, &app), frame_of(&app, "right").0 + offset);
}

#[test]
fn a_pan_before_the_local_board_is_ready_keeps_the_view_of_the_person() {
    let workspaces = || {
        vec![
            editor_workspace_state("near", [0.0, 0.0]),
            editor_workspace_state("far", [6000.0, 3000.0]),
        ]
    };
    let (_temp, ctx, mut app) = start(workspaces(), None, false);
    frame(&ctx, &mut app);
    let saved = look_at(&ctx, &mut app, Pos2::new(6300.0, 3200.0));

    let (_temp, ctx, mut app) = start(workspaces(), Some(saved), false);
    let panned = CanvasViewState::new([-40.0, 25.0], 0.5);
    app.canvas_view = panned;
    frame(&ctx, &mut app);

    assert_eq!(app.canvas_view, panned);
}

#[test]
fn an_empty_local_board_keeps_the_saved_place() {
    let (_temp, ctx, mut app) = start(vec![editor_workspace_state("far", [6000.0, 3000.0])], None, false);
    frame(&ctx, &mut app);
    let saved = look_at(&ctx, &mut app, Pos2::new(6300.0, 3200.0));

    let (_temp, ctx, mut app) = start(Vec::new(), Some(saved.clone()), false);
    frame(&ctx, &mut app);
    app.mark_runtime_dirty();
    frame(&ctx, &mut app);

    assert_eq!(app.board_views_for_save().local, saved.1.local);
}
