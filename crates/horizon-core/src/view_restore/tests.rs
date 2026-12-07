use super::{
    BoardViewsState, MAX_SAVED_HOME_VIEWS, MAX_SAVED_WORKSPACE_FRAMES, PendingViewRestore, SavedBoardView, ViewRestore,
    ViewRestorePlan, WorkspaceFrame, plan_view_restore,
};
use crate::view::{CanvasViewState, MAX_CANVAS_ZOOM};

const VIEWPORT: [f32; 2] = [1000.0, 600.0];

fn frame(id: &str, name: &str, x: f32, y: f32) -> WorkspaceFrame {
    WorkspaceFrame {
        id: id.to_string(),
        name: name.to_string(),
        min: [x, y],
        max: [x + 800.0, y + 500.0],
    }
}

/// Three workspaces in a row, with the view on the middle of the second one.
fn saved_on_second() -> SavedBoardView {
    let frames = vec![
        frame("a", "alpha", 0.0, 0.0),
        frame("b", "beta", 5000.0, 0.0),
        frame("c", "gamma", 10000.0, 0.0),
    ];
    let view = CanvasViewState::new([500.0 - 5400.0, 300.0 - 250.0], 1.0);
    SavedBoardView::capture(view, VIEWPORT, frames, Some("panel-1".to_string()))
}

fn shown_view(plan: ViewRestorePlan) -> CanvasViewState {
    match plan.restore {
        ViewRestore::View(view) => view,
        ViewRestore::Keep => panic!("the plan keeps the view"),
    }
}

fn center_of(view: CanvasViewState) -> [f32; 2] {
    view.screen_to_canvas([0.0, 0.0], [VIEWPORT[0] * 0.5, VIEWPORT[1] * 0.5])
}

fn assert_close(actual: [f32; 2], expected: [f32; 2]) {
    assert!(
        (actual[0] - expected[0]).abs() < 0.01 && (actual[1] - expected[1]).abs() < 0.01,
        "{actual:?} is not {expected:?}"
    );
}

#[test]
fn capture_records_the_centre_and_the_nearest_workspace() {
    let saved = saved_on_second();

    assert_close(saved.center, [5400.0, 250.0]);
    assert_eq!(saved.anchor.as_deref(), Some("b"));
    assert_eq!(saved.focused_panel.as_deref(), Some("panel-1"));
}

#[test]
fn anchor_present_at_the_same_place_gives_the_saved_view() {
    let saved = saved_on_second();

    let plan = plan_view_restore(&saved, &saved.workspaces, VIEWPORT, None);

    assert_eq!(plan.workspace, Some(1));
    let view = shown_view(plan);
    assert_close(view.pan_offset, saved.view.pan_offset);
    assert!((view.zoom - saved.view.zoom).abs() < f32::EPSILON);
}

#[test]
fn anchor_that_moved_takes_the_view_with_it() {
    let saved = saved_on_second();
    let live = vec![
        frame("a", "alpha", 0.0, 0.0),
        frame("c", "gamma", 900.0, 0.0),
        frame("b", "beta", 1800.0, 40.0),
    ];

    let plan = plan_view_restore(&saved, &live, VIEWPORT, None);

    assert_eq!(plan.workspace, Some(2));
    assert_close(center_of(shown_view(plan)), [2200.0, 290.0]);
}

#[test]
fn anchor_with_a_new_id_is_found_by_its_name() {
    let saved = saved_on_second();
    let live = vec![
        frame("a2", "alpha", 0.0, 0.0),
        frame("b2", "beta", 3000.0, 0.0),
        frame("c2", "gamma", 6000.0, 0.0),
    ];

    let plan = plan_view_restore(&saved, &live, VIEWPORT, None);

    assert_eq!(plan.workspace, Some(1));
    assert_close(center_of(shown_view(plan)), [3400.0, 250.0]);
}

#[test]
fn a_name_that_two_live_workspaces_share_finds_no_workspace() {
    let saved = saved_on_second();
    let live = vec![frame("x", "beta", 0.0, 0.0), frame("y", "beta", 3000.0, 0.0)];

    let plan = plan_view_restore(&saved, &live, VIEWPORT, None);

    // No saved workspace survives, so the nearest live one is fitted.
    assert_eq!(plan.workspace, Some(1));
}

#[test]
fn anchor_gone_uses_the_surviving_neighbour_nearest_the_saved_centre() {
    let mut saved = saved_on_second();
    // Move the saved centre toward `gamma`, so that `gamma` is the nearer neighbour.
    saved.center = [5800.0, 250.0];
    let live = vec![frame("a", "alpha", 0.0, 0.0), frame("c", "gamma", 900.0, 0.0)];

    let plan = plan_view_restore(&saved, &live, VIEWPORT, None);

    assert_eq!(plan.workspace, Some(1));
    // The offset from `gamma` (-4200) points at nothing, so `gamma` is fitted.
    let view = shown_view(plan);
    assert_close(center_of(view), [1300.0, 250.0]);
    assert!(view.zoom <= 1.0);
}

#[test]
fn anchor_gone_keeps_the_offset_when_the_neighbour_still_shows_there() {
    let frames = vec![frame("a", "alpha", 0.0, 0.0), frame("b", "beta", 900.0, 0.0)];
    // The centre is in `beta`, near its left edge and thus near `alpha`.
    let view = CanvasViewState::new([500.0 - 950.0, 300.0 - 250.0], 1.0);
    let saved = SavedBoardView::capture(view, VIEWPORT, frames, None);
    assert_eq!(saved.anchor.as_deref(), Some("b"));
    let live = vec![frame("a", "alpha", 2000.0, 100.0)];

    let plan = plan_view_restore(&saved, &live, VIEWPORT, None);

    assert_eq!(plan.workspace, Some(0));
    assert_close(center_of(shown_view(plan)), [2950.0, 350.0]);
}

#[test]
fn all_saved_workspaces_gone_fits_the_live_workspace_nearest_the_saved_centre() {
    let saved = saved_on_second();
    let live = vec![frame("x", "one", -3000.0, 0.0), frame("y", "two", 4000.0, 2000.0)];

    let plan = plan_view_restore(&saved, &live, VIEWPORT, Some(0));

    assert_eq!(plan.workspace, Some(1));
    assert_close(center_of(shown_view(plan)), [4400.0, 2250.0]);
}

#[test]
fn an_unknown_centre_fits_the_active_workspace_and_then_all_workspaces() {
    let mut saved = saved_on_second();
    saved.center = [f32::NAN, 0.0];
    let live = vec![frame("x", "one", 0.0, 0.0), frame("y", "two", 2000.0, 0.0)];

    let active = plan_view_restore(&saved, &live, VIEWPORT, Some(1));
    assert_eq!(active.workspace, Some(1));
    assert_close(center_of(shown_view(active)), [2400.0, 250.0]);

    let all = plan_view_restore(&saved, &live, VIEWPORT, None);
    assert_eq!(all.workspace, None);
    let view = shown_view(all);
    assert_close(center_of(view), [1400.0, 250.0]);
    assert!(view.zoom < 0.4, "the view holds both workspaces: {}", view.zoom);
}

#[test]
fn an_empty_board_keeps_the_view() {
    let plan = plan_view_restore(&saved_on_second(), &[], VIEWPORT, None);

    assert_eq!(plan.restore, ViewRestore::Keep);
    assert_eq!(plan.workspace, None);
}

#[test]
fn a_view_that_shows_no_workspace_fits_its_anchor() {
    let frames = vec![frame("a", "alpha", 0.0, 0.0)];
    // The person left the view on an empty area far from the only workspace.
    let view = CanvasViewState::new([-20000.0, -20000.0], 1.0);
    let saved = SavedBoardView::capture(view, VIEWPORT, frames.clone(), None);

    let plan = plan_view_restore(&saved, &frames, VIEWPORT, None);

    assert_eq!(plan.workspace, Some(0));
    assert_close(center_of(shown_view(plan)), [400.0, 250.0]);
}

#[test]
fn the_zoom_stays_in_the_normal_limits() {
    let mut saved = saved_on_second();
    saved.view.zoom = 900.0;

    let view = shown_view(plan_view_restore(&saved, &saved.workspaces, VIEWPORT, None));

    assert!((view.zoom - MAX_CANVAS_ZOOM).abs() < f32::EPSILON);
}

#[test]
fn a_late_board_still_gets_the_saved_view() {
    let saved = saved_on_second();
    let shown = CanvasViewState::default();
    let pending = PendingViewRestore::new(saved.clone(), shown);

    // The board has no workspace yet: the window waits and keeps its view.
    let waiting = pending.resolve(shown, &[], VIEWPORT, None);
    assert_eq!(waiting.map(|plan| plan.restore), Some(ViewRestore::Keep));

    let plan = pending.resolve(shown, &saved.workspaces, VIEWPORT, None);
    assert_eq!(plan.and_then(|plan| plan.workspace), Some(1));
}

#[test]
fn a_pan_or_zoom_before_the_board_cancels_the_restore() {
    let saved = saved_on_second();
    let shown = CanvasViewState::default();
    let pending = PendingViewRestore::new(saved.clone(), shown);

    let panned = CanvasViewState::new([12.0, 0.0], 1.0);
    let zoomed = CanvasViewState::new([0.0, 0.0], 1.5);

    assert_eq!(pending.resolve(panned, &saved.workspaces, VIEWPORT, None), None);
    assert_eq!(pending.resolve(zoomed, &saved.workspaces, VIEWPORT, None), None);
}

#[test]
fn an_empty_board_does_not_replace_a_saved_view_with_workspaces() {
    let mut views = BoardViewsState::default();
    let empty = SavedBoardView::capture(CanvasViewState::default(), VIEWPORT, Vec::new(), None);

    views.record_local(empty.clone());
    assert_eq!(views.local.as_ref(), Some(&empty));
    views.record_local(saved_on_second());
    views.record_local(empty.clone());
    assert_eq!(views.local, Some(saved_on_second()));

    views.record_home("home-1", saved_on_second());
    views.record_home("home-1", empty);
    assert_eq!(views.home("home-1"), Some(&saved_on_second()));
}

#[test]
fn the_saved_homes_and_frames_have_a_limit() {
    let mut views = BoardViewsState::default();
    for index in 0..MAX_SAVED_HOME_VIEWS + 3 {
        views.record_home(&format!("home-{index}"), saved_on_second());
    }
    assert_eq!(views.homes.len(), MAX_SAVED_HOME_VIEWS);
    assert_eq!(views.homes[0].node_id, format!("home-{}", MAX_SAVED_HOME_VIEWS + 2));
    assert!(views.home("home-0").is_none());

    let count = u16::try_from(MAX_SAVED_WORKSPACE_FRAMES + 10).expect("the count fits");
    let frames = (0..count)
        .map(|index| frame(&format!("w{index}"), "w", f32::from(index) * 1000.0, 0.0))
        .collect();
    let saved = SavedBoardView::capture(CanvasViewState::default(), VIEWPORT, frames, None);
    assert_eq!(saved.workspaces.len(), MAX_SAVED_WORKSPACE_FRAMES);
    assert_eq!(saved.anchor.as_deref(), Some("w0"));
}

#[test]
fn the_views_survive_a_round_trip_and_an_old_file_has_none() {
    let mut views = BoardViewsState::default();
    views.record_local(saved_on_second());
    views.record_home("home-1", saved_on_second());

    let json = serde_json::to_string(&views).expect("serialize");
    assert_eq!(serde_json::from_str::<BoardViewsState>(&json).expect("parse"), views);
    assert!(serde_json::from_str::<BoardViewsState>("{}").expect("parse").is_empty());
}
