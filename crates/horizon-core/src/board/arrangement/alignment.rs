use crate::layout::WORKSPACE_GAP;
use crate::workspace::WorkspaceId;

use super::super::Board;

const ALIGNMENT_POSITION_ABSOLUTE_TOLERANCE: f32 = 0.01;
// At large canvas coordinates the relative term covers roughly two f32 ULPs,
// preventing a recomputed row from producing a second persistence-only pass.
const ALIGNMENT_POSITION_RELATIVE_TOLERANCE: f32 = 2.0 * f32::EPSILON;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkspaceAlignment {
    pub leftmost_workspace: WorkspaceId,
    pub positions_changed: bool,
}

pub(super) fn alignment_positions_match(left: f32, right: f32) -> bool {
    if !left.is_finite() || !right.is_finite() {
        return false;
    }

    let magnitude = left.abs().max(right.abs()).max(1.0);
    let tolerance = ALIGNMENT_POSITION_ABSOLUTE_TOLERANCE.max(ALIGNMENT_POSITION_RELATIVE_TOLERANCE * magnitude);
    (left - right).abs() <= tolerance
}

pub(super) struct RowTranslation {
    pub(super) delta: [f32; 2],
    pub(super) moved: bool,
}

#[derive(Default)]
pub(super) struct RowCursor {
    next: Option<[f32; 2]>,
}

impl RowCursor {
    pub(super) fn next_translation(&mut self, frame: [f32; 4]) -> Option<RowTranslation> {
        let [x, top] = self.next.unwrap_or([frame[0], frame[1]]);
        let width = frame[2] - frame[0];
        let delta = [x - frame[0], top - frame[1]];
        let next_x = x + width + WORKSPACE_GAP;
        if !width.is_finite() || !next_x.is_finite() || !delta.iter().all(|v| v.is_finite()) {
            return None;
        }
        self.next = Some([next_x, top]);
        let moved = !alignment_positions_match(x, frame[0]) || !alignment_positions_match(top, frame[1]);
        Some(RowTranslation {
            delta: if moved { delta } else { [0.0; 2] },
            moved,
        })
    }
}

fn translated_position_is_finite(position: [f32; 2], delta: [f32; 2]) -> bool {
    [position[0] + delta[0], position[1] + delta[1]]
        .iter()
        .all(|component| component.is_finite())
}

fn translated_workspace_frame_is_finite(
    board: &Board,
    workspace_id: WorkspaceId,
    frame: [f32; 4],
    delta: [f32; 2],
) -> bool {
    board
        .workspace(workspace_id)
        .is_some_and(|workspace| translated_position_is_finite(workspace.position, delta))
        && [
            frame[0] + delta[0],
            frame[1] + delta[1],
            frame[2] + delta[0],
            frame[3] + delta[1],
        ]
        .iter()
        .all(|component| component.is_finite())
}

impl Board {
    /// Align the selected workspaces side by side in a horizontal row,
    /// preserving the caller-provided order, with consistent vertical
    /// alignment and [`WORKSPACE_GAP`] spacing between frames. The first
    /// workspace stays put and becomes the left end of the row. Returns the
    /// alignment anchor and whether any positions changed, or `None` when
    /// fewer than two selected workspaces exist or their geometry is invalid.
    /// Whether the workspace and each of its panels have a finite position and
    /// a finite, positive size. A missing workspace is not valid.
    pub(in crate::board) fn workspace_geometry_is_valid(&self, workspace_id: WorkspaceId) -> bool {
        let Some(workspace) = self.workspace(workspace_id) else {
            return false;
        };
        workspace.position.iter().all(|component| component.is_finite())
            && self
                .panels
                .iter()
                .filter(|panel| panel.workspace_id == workspace_id)
                .all(|panel| {
                    panel.layout.position.iter().all(|component| component.is_finite())
                        && panel
                            .layout
                            .size
                            .iter()
                            .all(|component| component.is_finite() && *component > 0.0)
                })
    }

    pub fn align_workspaces_horizontally(&mut self, workspace_ids: &[WorkspaceId]) -> Option<WorkspaceAlignment> {
        if workspace_ids.len() < 2 {
            return None;
        }

        let entries: Vec<(WorkspaceId, [f32; 4])> = workspace_ids
            .iter()
            .filter_map(|workspace_id| Some((*workspace_id, self.workspace_frame_rect(*workspace_id)?)))
            .collect();

        if entries.len() < 2 {
            return None;
        }

        let invalid_workspace = entries.iter().find_map(|(workspace_id, frame)| {
            (!self.workspace_geometry_is_valid(*workspace_id) || !frame.iter().all(|component| component.is_finite()))
                .then_some(*workspace_id)
        });
        if let Some(workspace_id) = invalid_workspace {
            tracing::warn!(
                workspace_id = workspace_id.0,
                "workspace alignment skipped because geometry is invalid"
            );
            return None;
        }

        let leftmost_workspace = entries[0].0;
        let mut row = RowCursor::default();
        let mut translations = Vec::with_capacity(entries.len());

        for (workspace_id, frame) in &entries {
            let RowTranslation { delta, moved } = row.next_translation(*frame)?;
            if moved {
                if !translated_workspace_frame_is_finite(self, *workspace_id, *frame, delta) {
                    tracing::warn!(
                        workspace_id = workspace_id.0,
                        "workspace alignment skipped because translated geometry would be non-finite"
                    );
                    return None;
                }
                translations.push((*workspace_id, delta));
            }
        }

        let positions_changed = translations.into_iter().fold(false, |changed, (workspace_id, delta)| {
            self.translate_workspace(workspace_id, delta) || changed
        });

        Some(WorkspaceAlignment {
            leftmost_workspace,
            positions_changed,
        })
    }
}
