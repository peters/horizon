use super::super::*;
use super::editor_panel_options;
use crate::panel::PanelLayout;

fn rects_overlap(a: &PanelLayout, b: &PanelLayout) -> bool {
    a.position[0] < b.position[0] + b.size[0]
        && b.position[0] < a.position[0] + a.size[0]
        && a.position[1] < b.position[1] + b.size[1]
        && b.position[1] < a.position[1] + a.size[1]
}

fn spawn_panels(board: &mut Board, workspace: WorkspaceId, count: usize) -> Vec<PanelId> {
    (0..count)
        .map(|_| {
            board
                .create_panel(editor_panel_options(), workspace)
                .expect("panel should spawn")
        })
        .collect()
}

#[test]
fn tidy_arranges_a_hand_placed_workspace_as_a_grid() {
    let mut board = Board::new();
    let workspace = board.create_workspace("hand");
    let panels = spawn_panels(&mut board, workspace, 3);
    assert!(board.clear_workspace_layout(workspace) || board.workspace_layout_value(workspace).is_none());
    for (panel, offset) in panels.iter().zip([0.0, 30.0, 60.0]) {
        board.panel_mut(*panel).expect("panel").layout.position = [offset, offset];
    }

    let tidy = board.tidy_workspaces(&[workspace], &[workspace]);

    assert!(tidy.changed);
    assert_eq!(board.workspace_layout_value(workspace), Some(WorkspaceLayout::Grid));
    for (index, first) in panels.iter().enumerate() {
        for second in &panels[index + 1..] {
            let first = &board.panel(*first).expect("first").layout;
            let second = &board.panel(*second).expect("second").layout;
            assert!(!rects_overlap(first, second), "tidy must leave no overlap");
        }
    }
}

#[test]
fn tidy_puts_a_drifted_panel_back_into_the_workspace_preset() {
    let mut board = Board::new();
    let workspace = board.create_workspace("rows");
    let panels = spawn_panels(&mut board, workspace, 2);
    board.arrange_workspace(workspace, WorkspaceLayout::Rows);
    let arranged = board.panel(panels[1]).expect("panel").layout.position;
    board.panel_mut(panels[1]).expect("panel").layout.position = [arranged[0] + 900.0, arranged[1] + 700.0];

    let tidy = board.tidy_workspaces(&[workspace], &[workspace]);

    assert!(tidy.changed);
    assert_eq!(board.workspace_layout_value(workspace), Some(WorkspaceLayout::Rows));
    assert_eq!(board.panel(panels[1]).expect("panel").layout.position, arranged);
}

#[test]
fn tidy_aligns_the_workspaces_and_a_second_pass_changes_nothing() {
    let mut board = Board::new();
    let first = board.create_workspace("first");
    let second = board.create_workspace("second");
    spawn_panels(&mut board, first, 2);
    spawn_panels(&mut board, second, 1);
    board.move_workspace(second, [5_000.0, 3_000.0]);

    let tidy = board.tidy_workspaces(&[first, second], &[first, second]);

    assert!(tidy.changed);
    assert_eq!(
        tidy.alignment.map(|alignment| alignment.leftmost_workspace),
        Some(first)
    );
    let first_frame = board.workspace_frame_rect(first).expect("first frame");
    let second_frame = board.workspace_frame_rect(second).expect("second frame");
    assert!(
        (first_frame[1] - second_frame[1]).abs() < 0.01,
        "the row shares one top edge"
    );
    assert!(
        second_frame[0] > first_frame[2],
        "the second workspace is right of the first"
    );

    let again = board.tidy_workspaces(&[first, second], &[first, second]);
    assert!(!again.changed, "a tidy board stays as it is");
}

#[test]
fn tidy_leaves_a_workspace_outside_the_arrange_list_unchanged_inside() {
    let mut board = Board::new();
    let local = board.create_workspace("local");
    let mirror = board.create_workspace("mirror");
    spawn_panels(&mut board, local, 1);
    let mirror_panels = spawn_panels(&mut board, mirror, 2);
    assert!(board.clear_workspace_layout(mirror) || board.workspace_layout_value(mirror).is_none());
    board.panel_mut(mirror_panels[1]).expect("panel").layout.position = [40.0, 40.0];
    let mirror_frame = board.workspace_frame_rect(mirror).expect("mirror frame");
    let offsets: Vec<[f32; 2]> = mirror_panels
        .iter()
        .map(|panel| {
            let position = board.panel(*panel).expect("panel").layout.position;
            [position[0] - mirror_frame[0], position[1] - mirror_frame[1]]
        })
        .collect();

    let _ = board.tidy_workspaces(&[local], &[local, mirror]);

    assert_eq!(board.workspace_layout_value(mirror), None);
    let moved_frame = board.workspace_frame_rect(mirror).expect("mirror frame");
    for (panel, offset) in mirror_panels.iter().zip(offsets) {
        let position = board.panel(*panel).expect("panel").layout.position;
        let now = [position[0] - moved_frame[0], position[1] - moved_frame[1]];
        assert!((now[0] - offset[0]).abs() < 0.01 && (now[1] - offset[1]).abs() < 0.01);
    }
}

#[test]
fn tidy_does_not_move_a_workspace_outside_both_lists() {
    let mut board = Board::new();
    let first = board.create_workspace("first");
    let second = board.create_workspace("second");
    let detached = board.create_workspace("detached");
    spawn_panels(&mut board, first, 4);
    spawn_panels(&mut board, second, 1);
    spawn_panels(&mut board, detached, 1);
    let detached_before = board.workspace(detached).expect("detached").position;

    let _ = board.tidy_workspaces(&[first, second], &[first, second]);

    assert_eq!(board.workspace(detached).expect("detached").position, detached_before);
}

#[test]
fn tidy_with_non_finite_geometry_changes_nothing() {
    let mut board = Board::new();
    let first = board.create_workspace("first");
    let second = board.create_workspace("second");
    spawn_panels(&mut board, first, 2);
    let broken = spawn_panels(&mut board, second, 1);
    board.panel_mut(broken[0]).expect("panel").layout.position[0] = f32::NAN;
    let first_panels: Vec<[f32; 2]> = board
        .panels
        .iter()
        .filter(|panel| panel.workspace_id == first)
        .map(|panel| panel.layout.position)
        .collect();

    let tidy = board.tidy_workspaces(&[first, second], &[first, second]);

    assert_eq!(
        tidy,
        WorkspaceTidy {
            alignment: None,
            changed: false
        }
    );
    let after: Vec<[f32; 2]> = board
        .panels
        .iter()
        .filter(|panel| panel.workspace_id == first)
        .map(|panel| panel.layout.position)
        .collect();
    assert_eq!(after, first_panels);
}

#[test]
fn projected_tidy_matches_the_home_for_manual_presets_and_empty_frames() {
    let mut board = Board::new();
    let empty = board.create_workspace_at("anchor", [-400.0, 500.0]);
    let mut ids = vec![empty];
    for (i, preset) in [
        None,
        Some(WorkspaceLayout::Rows),
        Some(WorkspaceLayout::Columns),
        Some(WorkspaceLayout::Grid),
    ]
    .into_iter()
    .enumerate()
    {
        let ws = board.create_workspace_at("workspace", [7400.0, -900.0]);
        ids.push(ws);
        let panels = spawn_panels(&mut board, ws, i + 2);
        if let Some(preset) = preset {
            board.arrange_workspace(ws, preset);
        } else {
            board.clear_workspace_layout(ws);
        }
        let panel = board.panel_mut(panels[1]).expect("second panel");
        panel.layout.position = [8600.0, 640.0];
        panel.layout.size = [777.0, 389.0];
    }
    let snapshot = |board: &Board| {
        ids.iter()
            .map(|&id| {
                let ws = board.workspace(id).expect("workspace");
                WorkspaceTidyGeometry {
                    origin: ws.position,
                    preset: ws.layout,
                    panels: ws
                        .panels
                        .iter()
                        .map(|&pid| board.panel(pid).expect("panel").layout)
                        .collect(),
                }
            })
            .collect::<Vec<_>>()
    };
    let planned = plan_workspace_tidy_row(&snapshot(&board)).expect("finite row");
    assert!(!planned[0].arrange);
    assert!(planned[1..].iter().all(|p| p.arrange));
    board.tidy_workspaces(&ids, &ids);
    for (&id, planned) in ids.iter().zip(planned) {
        assert_eq!(planned.origin, board.workspace(id).expect("workspace").position);
        assert_eq!(planned.frame, board.workspace_frame_rect(id).expect("frame"));
    }
    let second = plan_workspace_tidy_row(&snapshot(&board)).expect("tidied row");
    assert!(second.iter().all(|p| !p.arrange));
}
