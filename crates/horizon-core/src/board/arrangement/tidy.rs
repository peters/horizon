use crate::board::WorkspaceLayout;
use crate::workspace::WorkspaceId;

use super::super::Board;
use super::WorkspaceAlignment;

/// What a tidy pass changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkspaceTidy {
    /// The row alignment, or `None` when fewer than two workspaces could align.
    pub alignment: Option<WorkspaceAlignment>,
    /// A panel, a workspace position or a workspace preset changed.
    pub changed: bool,
}

type GeometrySnapshot = (Vec<([f32; 2], [f32; 2])>, Vec<([f32; 2], Option<WorkspaceLayout>)>);

impl Board {
    /// Arrange the panels of each workspace in `arrange_ids` with its layout
    /// preset, or with the default preset when its panels were placed by hand,
    /// and then align the workspaces in `align_ids` side by side in that order.
    /// An arranged workspace keeps the preset, so new panels follow it.
    ///
    /// The pass changes nothing when a workspace in either list has geometry
    /// that is not finite, so one damaged workspace cannot move the others.
    pub fn tidy_workspaces(&mut self, arrange_ids: &[WorkspaceId], align_ids: &[WorkspaceId]) -> WorkspaceTidy {
        if let Some(workspace_id) = arrange_ids.iter().chain(align_ids).find(|workspace_id| {
            self.workspace(**workspace_id).is_some() && !self.workspace_geometry_is_valid(**workspace_id)
        }) {
            tracing::warn!(
                workspace_id = workspace_id.0,
                "workspace tidy skipped because geometry is invalid"
            );
            return WorkspaceTidy {
                alignment: None,
                changed: false,
            };
        }
        let before = self.tidy_geometry_snapshot();
        for &workspace_id in arrange_ids {
            if self.workspace(workspace_id).is_none() {
                continue;
            }
            let layout = self.workspace_layout_value(workspace_id).unwrap_or_default();
            // The row alignment below spaces the workspaces, so an arranged
            // frame does not push neighbors; a detached workspace stays put.
            self.apply_workspace_layout(workspace_id, layout);
        }
        let alignment = self.align_workspaces_horizontally(align_ids);
        WorkspaceTidy {
            alignment,
            changed: before != self.tidy_geometry_snapshot(),
        }
    }

    fn tidy_geometry_snapshot(&self) -> GeometrySnapshot {
        let panels = self
            .panels
            .iter()
            .map(|panel| (panel.layout.position, panel.layout.size))
            .collect();
        let workspaces = self
            .workspaces
            .iter()
            .map(|workspace| (workspace.position, self.workspace_layout_value(workspace.id)))
            .collect();
        (panels, workspaces)
    }
}
