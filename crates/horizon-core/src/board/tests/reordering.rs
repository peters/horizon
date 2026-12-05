use crate::layout::TILE_GAP;
use crate::{CanvasViewState, RuntimeState, WindowConfig};

use super::super::*;
use super::editor_panel_options;

fn arranged_board(layout: WorkspaceLayout, count: usize) -> (Board, WorkspaceId, Vec<PanelId>) {
    let mut board = Board::new();
    let workspace_id = board.create_workspace("arranged");
    let panel_ids = (0..count)
        .map(|index| {
            board
                .create_panel(editor_panel_options(), workspace_id)
                .unwrap_or_else(|error| panic!("panel {} should spawn: {error}", index + 1))
        })
        .collect();
    board.arrange_workspace(workspace_id, layout);
    (board, workspace_id, panel_ids)
}

#[test]
fn collision_target_uses_the_dragged_panel_center_for_every_layout() {
    for layout in WorkspaceLayout::ALL {
        let (board, _, panel_ids) = arranged_board(layout, 4);
        let source = panel_ids[0];
        let target = panel_ids[3];
        let target_position = board.panel(target).expect("target panel").layout.position;

        assert_eq!(
            board.arranged_panel_collision_target(source, target_position),
            Some(target),
            "{layout:?} should detect the slot under the dragged panel center"
        );
        assert_eq!(
            board.arranged_panel_collision_target(source, [100_000.0, 100_000.0]),
            None,
            "{layout:?} should ignore empty canvas"
        );
    }
}

#[test]
fn collision_target_ignores_the_gap_and_far_edge() {
    let (board, _, panel_ids) = arranged_board(WorkspaceLayout::Columns, 2);
    let source = board.panel(panel_ids[0]).expect("source panel");
    let target = board.panel(panel_ids[1]).expect("target panel");
    let source_size = source.layout.size;
    let target_position = target.layout.position;

    let gap_center_x = target_position[0] - TILE_GAP * 0.5;
    let gap_position = [gap_center_x - source_size[0] * 0.5, target_position[1]];
    assert_eq!(board.arranged_panel_collision_target(source.id, gap_position), None);

    let far_edge_position = [
        target_position[0] + target.layout.size[0] - source_size[0] * 0.5,
        target_position[1],
    ];
    assert_eq!(
        board.arranged_panel_collision_target(source.id, far_edge_position),
        None
    );
}

#[test]
fn swapping_arranged_panels_preserves_layout_focus_size_and_slots() {
    for layout in WorkspaceLayout::ALL {
        let (mut board, workspace_id, panel_ids) = arranged_board(layout, 4);
        let source = panel_ids[0];
        let target = panel_ids[3];
        assert!(board.resize_panel(source, [610.0, 390.0]));
        board.focus(source);

        let source_slot = board.panel(source).expect("source panel").layout.position;
        let target_slot = board.panel(target).expect("target panel").layout.position;

        assert!(board.swap_arranged_panels(source, target));

        let workspace = board.workspace(workspace_id).expect("workspace");
        assert_eq!(workspace.layout, Some(layout));
        assert_eq!(workspace.panels, [target, panel_ids[1], panel_ids[2], source]);
        assert_eq!(board.focused, Some(source));
        assert!(vec2_eq(
            board.panel(source).expect("source panel").layout.position,
            target_slot
        ));
        assert!(vec2_eq(
            board.panel(target).expect("target panel").layout.position,
            source_slot
        ));
        for panel_id in panel_ids {
            assert!(vec2_eq(
                board.panel(panel_id).expect("panel").layout.size,
                [610.0, 390.0]
            ));
        }
    }
}

#[test]
fn only_visible_siblings_in_an_arranged_workspace_can_swap() {
    let (mut board, workspace_id, panel_ids) = arranged_board(WorkspaceLayout::Grid, 3);
    let source = panel_ids[0];
    let hidden = panel_ids[1];
    let original_order = board.workspace(workspace_id).expect("workspace").panels.clone();
    assert!(board.set_panel_visible(hidden, false));

    assert_ne!(
        board.arranged_panel_collision_target(source, board.panel(hidden).expect("hidden panel").layout.position),
        Some(hidden)
    );
    assert!(!board.swap_arranged_panels(source, hidden));

    let other_workspace = board.create_workspace("other");
    let other = board
        .create_panel(editor_panel_options(), other_workspace)
        .expect("other panel should spawn");
    assert!(!board.swap_arranged_panels(source, other));

    assert!(board.clear_workspace_layout(workspace_id));
    assert!(!board.swap_arranged_panels(source, panel_ids[2]));
    assert_eq!(board.workspace(workspace_id).expect("workspace").panels, original_order);
}

#[test]
fn sequential_grid_collisions_move_the_dragged_panel_through_slots() {
    let (mut board, workspace_id, panel_ids) = arranged_board(WorkspaceLayout::Grid, 4);
    let source = panel_ids[0];

    for target in [panel_ids[1], panel_ids[3]] {
        let target_position = board.panel(target).expect("target panel").layout.position;
        assert_eq!(
            board.arranged_panel_collision_target(source, target_position),
            Some(target)
        );
        assert!(board.swap_arranged_panels(source, target));
    }

    assert_eq!(
        board.workspace(workspace_id).expect("workspace").panels,
        [panel_ids[1], panel_ids[3], panel_ids[2], source]
    );
    assert_eq!(
        board.workspace(workspace_id).expect("workspace").layout,
        Some(WorkspaceLayout::Grid)
    );
}

#[test]
fn swapped_slot_order_survives_runtime_state_round_trip() {
    let (mut board, _, panel_ids) = arranged_board(WorkspaceLayout::Rows, 3);
    assert!(board.swap_arranged_panels(panel_ids[0], panel_ids[2]));

    let expected_local_ids = board.workspaces[0]
        .panels
        .iter()
        .map(|panel_id| board.panel(*panel_id).expect("panel").local_id.clone())
        .collect::<Vec<_>>();
    let state = RuntimeState::from_board(&board, WindowConfig::default(), CanvasViewState::default());
    let saved_local_ids = state.workspaces[0]
        .panels
        .iter()
        .map(|panel| panel.local_id.clone())
        .collect::<Vec<_>>();
    assert_eq!(saved_local_ids, expected_local_ids);

    let restored = Board::from_runtime_state(&state).expect("runtime state should restore");
    let restored_local_ids = restored.workspaces[0]
        .panels
        .iter()
        .map(|panel_id| restored.panel(*panel_id).expect("panel").local_id.clone())
        .collect::<Vec<_>>();
    assert_eq!(restored_local_ids, expected_local_ids);
    assert_eq!(restored.workspaces[0].layout, Some(WorkspaceLayout::Rows));
}

#[test]
fn remote_move_panel_inside_arranged_workspace_swaps_slots_and_keeps_preset() {
    let (mut board, workspace_id, panel_ids) = arranged_board(WorkspaceLayout::Rows, 3);
    let target_pos = board.panel(panel_ids[2]).expect("target").layout.position;

    assert!(board.apply_remote_move_panel(panel_ids[0], None, Some(target_pos), None));
    assert_eq!(board.workspace_layout_value(workspace_id), Some(WorkspaceLayout::Rows));
    assert_eq!(
        board.workspace(workspace_id).expect("ws").panels,
        [panel_ids[1], panel_ids[2], panel_ids[0]]
    );

    // Dropping on empty space does not clear the preset.
    assert!(board.apply_remote_move_panel(panel_ids[0], None, Some([50_000.0, 50_000.0]), None));
    assert_eq!(board.workspace_layout_value(workspace_id), Some(WorkspaceLayout::Rows));
}

#[test]
fn remote_multi_slot_move_matches_local_drag_order() {
    for layout in [WorkspaceLayout::Rows, WorkspaceLayout::Columns] {
        // Forward two-slot drag: [A, B, C] -> drag A across B onto C -> [B, C, A].
        let (mut local_board, local_ws, local_ids) = arranged_board(layout, 3);
        let middle_pos = local_board.panel(local_ids[1]).expect("B").layout.position;
        let last_pos = local_board.panel(local_ids[2]).expect("C").layout.position;
        assert!(local_board.reorder_arranged_slot(local_ids[0], middle_pos));
        assert!(local_board.reorder_arranged_slot(local_ids[0], last_pos));
        let local_order: Vec<usize> = local_board
            .workspace(local_ws)
            .expect("local ws")
            .panels
            .iter()
            .map(|id| local_ids.iter().position(|orig| orig == id).expect("index"))
            .collect();

        let (mut remote_board, remote_ws, remote_ids) = arranged_board(layout, 3);
        let remote_last_pos = remote_board.panel(remote_ids[2]).expect("C").layout.position;
        assert!(remote_board.apply_remote_move_panel(remote_ids[0], None, Some(remote_last_pos), None));
        let remote_order: Vec<usize> = remote_board
            .workspace(remote_ws)
            .expect("remote ws")
            .panels
            .iter()
            .map(|id| remote_ids.iter().position(|orig| orig == id).expect("index"))
            .collect();

        assert_eq!(
            remote_order, local_order,
            "{layout:?} forward two-slot drag must match local drag"
        );
        assert_eq!(remote_order, vec![1, 2, 0]);
        assert_eq!(remote_board.workspace_layout_value(remote_ws), Some(layout));

        // Backward two-slot drag: [A, B, C] -> drag C across B onto A -> [C, A, B].
        let (mut local_back, local_back_ws, local_back_ids) = arranged_board(layout, 3);
        let mid_back_pos = local_back.panel(local_back_ids[1]).expect("B").layout.position;
        let first_back_pos = local_back.panel(local_back_ids[0]).expect("A").layout.position;
        assert!(local_back.reorder_arranged_slot(local_back_ids[2], mid_back_pos));
        assert!(local_back.reorder_arranged_slot(local_back_ids[2], first_back_pos));
        let local_back_order: Vec<usize> = local_back
            .workspace(local_back_ws)
            .expect("local ws")
            .panels
            .iter()
            .map(|id| local_back_ids.iter().position(|orig| orig == id).expect("index"))
            .collect();

        let (mut remote_back, remote_back_ws, remote_back_ids) = arranged_board(layout, 3);
        let remote_first_pos = remote_back.panel(remote_back_ids[0]).expect("A").layout.position;
        assert!(remote_back.apply_remote_move_panel(remote_back_ids[2], None, Some(remote_first_pos), None));
        let remote_back_order: Vec<usize> = remote_back
            .workspace(remote_back_ws)
            .expect("remote ws")
            .panels
            .iter()
            .map(|id| remote_back_ids.iter().position(|orig| orig == id).expect("index"))
            .collect();

        assert_eq!(
            remote_back_order, local_back_order,
            "{layout:?} backward two-slot drag must match local drag"
        );
        assert_eq!(remote_back_order, vec![2, 0, 1]);
        assert_eq!(remote_back.workspace_layout_value(remote_back_ws), Some(layout));
    }
}

#[test]
fn remote_move_panel_into_arranged_workspace_and_with_size_keeps_preset() {
    let (mut board, arranged_ws, arranged_panels) = arranged_board(WorkspaceLayout::Columns, 2);
    let other_ws = board.create_workspace("Other");
    let moved = board
        .create_panel(
            PanelOptions {
                name: Some("Moved".into()),
                ..PanelOptions::default()
            },
            other_ws,
        )
        .expect("moved panel");

    // Reassign into arranged workspace keeps Columns preset.
    assert!(board.apply_remote_move_panel(moved, Some(arranged_ws), Some([0.0, 0.0]), None));
    assert_eq!(board.panel_workspace_id(moved), Some(arranged_ws));
    assert_eq!(
        board.workspace_layout_value(arranged_ws),
        Some(WorkspaceLayout::Columns)
    );

    // Resize inside arranged workspace resizes all slots per preset rules and keeps preset.
    let target_size = [760.0, 520.0];
    assert!(board.apply_remote_move_panel(moved, None, None, Some(target_size)));
    assert_eq!(
        board.workspace_layout_value(arranged_ws),
        Some(WorkspaceLayout::Columns)
    );
    for pid in [arranged_panels[0], arranged_panels[1], moved] {
        assert_eq!(board.panel(pid).expect("panel").layout.size, target_size);
    }
}

#[test]
fn remote_move_panel_in_default_workspace_moves_freely() {
    let (mut board, workspace_id, panel_ids) = arranged_board(WorkspaceLayout::Grid, 2);
    assert!(board.set_workspace_layout_preset(workspace_id, None));
    assert_eq!(board.workspace_layout_value(workspace_id), None);

    let free_pos = [910.0, 420.0];
    let free_size = [700.0, 460.0];
    assert!(board.apply_remote_move_panel(panel_ids[0], None, Some(free_pos), Some(free_size)));
    assert_eq!(board.workspace_layout_value(workspace_id), None);
    let panel = board.panel(panel_ids[0]).expect("panel");
    assert_eq!(panel.layout.position, free_pos);
    assert_eq!(panel.layout.size, free_size);
}
