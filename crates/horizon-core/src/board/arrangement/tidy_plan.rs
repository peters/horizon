//! Plan a tidy from the owning board's geometry, including panels hidden on a viewer.

use crate::board::geometry::{frame_from_bounds, panel_bounds};
use crate::layout::WS_INNER_PAD;
use crate::{PanelLayout, WorkspaceLayout};

use super::alignment::{RowCursor, RowTranslation, alignment_positions_match};
use super::{arranged_panel_layout, layout_panel_size_from_content};

/// Panels in the owning workspace's preset order, in canvas coordinates.
pub struct WorkspaceTidyGeometry {
    pub origin: [f32; 2],
    pub preset: Option<WorkspaceLayout>,
    pub panels: Vec<PanelLayout>,
}

pub struct WorkspaceTidyPlacement {
    pub origin: [f32; 2],
    pub frame: [f32; 4],
    pub arrange: bool,
    pub moved: bool,
}

/// Size of a cell when selecting or reapplying a preset on this geometry.
pub(super) fn preset_cell_size(
    origin: [f32; 2],
    previous: Option<WorkspaceLayout>,
    selected: WorkspaceLayout,
    panels: &[PanelLayout],
) -> Option<[f32; 2]> {
    let first = panels.first()?;
    if previous == Some(selected) {
        return Some(first.size);
    }
    let mut min = [f32::MAX; 2];
    let mut max = [f32::MIN; 2];
    for panel in panels {
        for axis in 0..2 {
            min[axis] = min[axis].min(panel.position[axis]);
            max[axis] = max[axis].max(panel.position[axis] + panel.size[axis]);
        }
    }
    if previous.is_none() {
        min = [origin[0] + WS_INNER_PAD, origin[1] + WS_INNER_PAD];
    }
    let content = [(max[0] - min[0]).max(0.0), (max[1] - min[1]).max(0.0)];
    layout_panel_size_from_content(selected, panels.len(), Some(content))
}

impl WorkspaceTidyGeometry {
    fn arranged_frame(&self) -> Option<([f32; 4], bool)> {
        if !self.origin.iter().all(|p| p.is_finite())
            || self
                .panels
                .iter()
                .any(|p| !p.position.iter().all(|v| v.is_finite()) || !p.size.iter().all(|v| v.is_finite() && *v > 0.0))
        {
            return None;
        }
        let preset = self.preset.unwrap_or_default();
        let mut arrange = self.preset.is_none();
        let size = preset_cell_size(self.origin, self.preset, preset, &self.panels);
        let bounds = size.and_then(|size| {
            let panels = self.panels.iter().enumerate().map(|(index, current)| {
                let (position, size) = arranged_panel_layout(self.origin, preset, index, self.panels.len(), size);
                let planned = PanelLayout { position, size };
                arrange |= current
                    .position
                    .iter()
                    .chain(&current.size)
                    .zip(planned.position.iter().chain(&planned.size))
                    .any(|(&a, &b)| !alignment_positions_match(a, b));
                planned
            });
            panel_bounds(self.origin, panels)
        });
        let frame = frame_from_bounds(self.origin, bounds);
        frame.iter().all(|v| v.is_finite()).then_some((frame, arrange))
    }
}

/// Produce the absolute workspace origins and visual frames for a tidy in the given order.
#[must_use]
pub fn plan_workspace_tidy_row(workspaces: &[WorkspaceTidyGeometry]) -> Option<Vec<WorkspaceTidyPlacement>> {
    let mut row = RowCursor::default();
    workspaces
        .iter()
        .map(|workspace| {
            let (frame, arrange) = workspace.arranged_frame()?;
            let RowTranslation { delta: [dx, dy], moved } = row.next_translation(frame)?;
            let origin = [workspace.origin[0] + dx, workspace.origin[1] + dy];
            let frame = [frame[0] + dx, frame[1] + dy, frame[2] + dx, frame[3] + dy];
            origin
                .iter()
                .chain(&frame)
                .all(|v| v.is_finite())
                .then_some(WorkspaceTidyPlacement {
                    origin,
                    frame,
                    arrange,
                    moved,
                })
        })
        .collect()
}
