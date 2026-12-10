use crate::layout::{WORKSPACE_GAP, WS_COLLISION_GAP};

use super::super::arrangement::{DEFAULT_WORKSPACE_POSITION, rects_overlap};
use super::super::*;
use super::editor_panel_options;

#[test]
fn separating_overlapping_workspace_preserves_existing_freeform_layout() {
    let mut board = Board::new();
    let left = board.create_workspace_at("left", [0.0, 40.0]);
    let reattached = board.create_workspace_at("reattached", [500.0, 40.0]);
    let right = board.create_workspace_at("right", [900.0, 280.0]);

    for workspace_id in [left, reattached, right] {
        board
            .create_panel(editor_panel_options(), workspace_id)
            .expect("panel should spawn");
    }

    let left_frame = board.workspace_frame_rect(left).expect("left frame");
    let reattached_frame = board.workspace_frame_rect(reattached).expect("reattached frame");
    assert!(board.translate_workspace(
        reattached,
        [
            left_frame[0] + 5.0 - reattached_frame[0],
            left_frame[1] + 5.0 - reattached_frame[1],
        ],
    ));
    assert!(rects_overlap(
        board.workspace_frame_rect(reattached).expect("overlapping frame"),
        left_frame,
    ));
    let right_frame = board.workspace_frame_rect(right).expect("right frame");
    assert!(board.translate_workspace(
        right,
        [
            left_frame[0] + 10.0 - right_frame[0],
            left_frame[1] + 10.0 - right_frame[1],
        ],
    ));
    let left_before = board.workspace(left).expect("left workspace").position;
    let right_before = board.workspace(right).expect("right workspace").position;
    assert!(rects_overlap(
        left_frame,
        board.workspace_frame_rect(right).expect("overlapping existing frame"),
    ));

    assert!(board.separate_workspace_from_overlaps_in_scope(reattached, &[left, reattached, right]));

    let reattached_frame = board.workspace_frame_rect(reattached).expect("reattached frame");
    let right_frame = board.workspace_frame_rect(right).expect("right frame");
    assert_eq!(
        board
            .workspace(left)
            .expect("left workspace")
            .position
            .map(f32::to_bits),
        left_before.map(f32::to_bits)
    );
    assert_eq!(
        board
            .workspace(right)
            .expect("right workspace")
            .position
            .map(f32::to_bits),
        right_before.map(f32::to_bits)
    );
    assert!(!rects_overlap(reattached_frame, left_frame));
    assert!(!rects_overlap(reattached_frame, right_frame));
    assert!((reattached_frame[0] - (right_frame[2] + WS_COLLISION_GAP)).abs() <= f32::EPSILON);
    assert!(!board.separate_workspace_from_overlaps_in_scope(reattached, &[left, reattached, right]));
}

#[test]
fn next_workspace_position_uses_visual_frames_not_stale_origin() {
    let mut board = Board::new();
    let ws1 = board.create_workspace("WS-01");
    let _panel = board
        .create_panel(editor_panel_options(), ws1)
        .expect("panel should spawn");
    // Simulate a workspace whose origin drifted far to the right of its panel.
    board.workspace_mut(ws1).expect("ws1").position = [50_000.0, 40.0];
    let frame = board.workspace_frame_rect(ws1).expect("ws1 frame");
    let expected_x = frame[2] + WORKSPACE_GAP;

    let ws2 = board.create_workspace("WS-02");
    let ws2_pos = board.workspace(ws2).expect("ws2").position;

    assert!(
        (ws2_pos[0] - expected_x).abs() <= f32::EPSILON,
        "new workspace should sit right after visual frame ({expected_x}), got {}",
        ws2_pos[0]
    );
    assert!(
        ws2_pos[0] < 1_000.0,
        "stale origin must not push new workspace far right"
    );
}

#[test]
fn next_workspace_position_in_scope_ignores_out_of_scope_workspaces() {
    let mut board = Board::new();
    let foreign = board.create_workspace_at("Foreign", [40_000.0, 40.0]);
    let local = board.create_workspace_at("Local", [0.0, 40.0]);
    let pos = board.next_workspace_position_in_scope(&[local]);
    assert!(
        pos[0] < 1_000.0,
        "in-scope placement must ignore out-of-scope workspace {:?}, got {pos:?}",
        board.workspace(foreign).expect("foreign").position
    );
    assert_eq!(board.next_workspace_position_in_scope(&[]), DEFAULT_WORKSPACE_POSITION);
}

#[test]
fn next_workspace_position_in_scope_places_after_negative_x_workspaces() {
    let mut board = Board::new();
    let mut workspace_ids = Vec::with_capacity(20);
    for i in 0u16..20 {
        let x = -240_000.0 + f32::from(i) * 1_500.0;
        let name = format!("WS-{:02}", i + 1);
        let ws = board.create_workspace_at(&name, [x, 1_269.0]);
        board
            .create_panel(editor_panel_options(), ws)
            .expect("panel should spawn");
        workspace_ids.push(ws);
    }

    let rightmost_id = *workspace_ids.last().expect("20 workspaces");
    let rightmost_frame = board.workspace_frame_rect(rightmost_id).expect("rightmost frame");
    let next_pos = board.next_workspace_position_in_scope(&workspace_ids);

    assert!(
        next_pos[0] < 0.0,
        "negative-x board must not clamp new workspace to 0, got {next_pos:?}"
    );
    assert!(
        ((next_pos[0] - rightmost_frame[2]) - WORKSPACE_GAP).abs() <= f32::EPSILON,
        "distance to rightmost frame must be WORKSPACE_GAP ({WORKSPACE_GAP}), got {}",
        next_pos[0] - rightmost_frame[2]
    );
    assert!(
        (next_pos[1] - 1_269.0).abs() <= f32::EPSILON,
        "new workspace should join the rightmost workspace row (1269.0), got {}",
        next_pos[1]
    );
}

#[test]
fn next_workspace_position_in_scope_handles_mixed_negative_and_positive_workspaces() {
    let mut board = Board::new();
    let neg_far = board.create_workspace_at("NegFar", [-50_000.0, 900.0]);
    let neg_near = board.create_workspace_at("NegNear", [-10_000.0, 600.0]);
    let pos_right = board.create_workspace_at("PosRight", [2_500.0, 320.0]);
    for ws in [neg_far, neg_near, pos_right] {
        board
            .create_panel(editor_panel_options(), ws)
            .expect("panel should spawn");
    }

    let rightmost_frame = board.workspace_frame_rect(pos_right).expect("pos_right frame");
    let next_pos = board.next_workspace_position_in_scope(&[neg_far, neg_near, pos_right]);

    assert!(
        ((next_pos[0] - rightmost_frame[2]) - WORKSPACE_GAP).abs() <= f32::EPSILON,
        "expected rightmost frame + WORKSPACE_GAP, got {next_pos:?} vs frame {rightmost_frame:?}"
    );
    assert!(
        (next_pos[1] - 320.0).abs() <= f32::EPSILON,
        "expected y from rightmost positive workspace (320.0), got {}",
        next_pos[1]
    );
}

#[test]
fn next_workspace_position_in_scope_returns_default_for_empty_scope() {
    let board = Board::new();
    assert_eq!(board.next_workspace_position_in_scope(&[]), DEFAULT_WORKSPACE_POSITION);
}
