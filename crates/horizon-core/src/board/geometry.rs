use std::collections::HashMap;

use crate::layout::WS_INNER_PAD;
use crate::workspace::WorkspaceId;

use super::{Board, PANEL_CHROME_PAD, PANEL_CHROME_TITLEBAR};

/// Occupied panel rectangle used by workspace collision. The layout size is
/// the outer panel rectangle, with the panel head inside it. This rectangle
/// adds a fixed margin around it, so that panels do not touch.
#[must_use]
fn panel_visual_rect(position: [f32; 2], size: [f32; 2]) -> [f32; 4] {
    [
        position[0],
        position[1],
        position[0] + size[0] + 2.0 * PANEL_CHROME_PAD,
        position[1] + size[1] + PANEL_CHROME_TITLEBAR + 2.0 * PANEL_CHROME_PAD,
    ]
}

pub(super) fn panel_bounds(
    origin: [f32; 2],
    panels: impl Iterator<Item = crate::PanelLayout>,
) -> Option<([f32; 2], [f32; 2])> {
    // Anchor the frame at the workspace when panels are dragged away from it.
    let mut min = [origin[0] + WS_INNER_PAD, origin[1] + WS_INNER_PAD];
    let mut max = [f32::MIN; 2];
    let mut any = false;
    for panel in panels {
        any = true;
        let rect = panel_visual_rect(panel.position, panel.size);
        min = [min[0].min(rect[0]), min[1].min(rect[1])];
        max = [max[0].max(rect[2]), max[1].max(rect[3])];
    }
    any.then_some((min, max))
}

pub(super) fn frame_from_bounds(origin: [f32; 2], bounds: Option<([f32; 2], [f32; 2])>) -> [f32; 4] {
    use crate::layout::{WS_EMPTY_FRAME_SIZE, WS_FRAME_PAD, WS_FRAME_TOP_EXTRA};
    if let Some((min, max)) = bounds {
        [
            min[0] - WS_FRAME_PAD,
            min[1] - WS_FRAME_PAD - WS_FRAME_TOP_EXTRA,
            max[0] + WS_FRAME_PAD,
            max[1] + WS_FRAME_PAD,
        ]
    } else {
        [
            origin[0],
            origin[1],
            origin[0] + WS_EMPTY_FRAME_SIZE[0],
            origin[1] + WS_EMPTY_FRAME_SIZE[1],
        ]
    }
}

impl Board {
    /// Computes the bounding rectangle of the visible panels in a workspace
    /// and any attached cloud overview.
    /// Returns `(min, max)` in canvas coordinates, or `None` when the
    /// workspace does not exist or has neither visible panels nor an
    /// attached cloud.
    #[must_use]
    pub fn workspace_bounds(&self, id: WorkspaceId) -> Option<([f32; 2], [f32; 2])> {
        let workspace = self.workspace(id)?;
        panel_bounds(
            workspace.position,
            self.panels
                .iter()
                .filter(|panel| panel.workspace_id == id && panel.visible)
                .map(|panel| panel.layout),
        )
    }

    /// Bounds that neighbouring workspaces must clear.
    pub(super) fn workspace_collision_bounds(&self, id: WorkspaceId) -> Option<([f32; 2], [f32; 2])> {
        self.workspace_bounds(id)
    }

    /// Computes bounds for every workspace that has a visible panel.
    #[must_use]
    pub fn workspace_bounds_map(&self) -> HashMap<WorkspaceId, ([f32; 2], [f32; 2])> {
        let workspace_origins: HashMap<_, _> = self
            .workspaces
            .iter()
            .map(|workspace| (workspace.id, workspace.position))
            .collect();
        let mut bounds = HashMap::with_capacity(workspace_origins.len());

        for panel in &self.panels {
            if !panel.visible {
                continue;
            }
            let Some(origin) = workspace_origins.get(&panel.workspace_id).copied() else {
                continue;
            };
            let entry = bounds.entry(panel.workspace_id).or_insert_with(|| {
                (
                    [origin[0] + WS_INNER_PAD, origin[1] + WS_INNER_PAD],
                    [f32::MIN, f32::MIN],
                )
            });
            let rect = panel_visual_rect(panel.layout.position, panel.layout.size);
            entry.0[0] = entry.0[0].min(rect[0]);
            entry.0[1] = entry.0[1].min(rect[1]);
            entry.1[0] = entry.1[0].max(rect[2]);
            entry.1[1] = entry.1[1].max(rect[3]);
        }

        bounds
    }
}
