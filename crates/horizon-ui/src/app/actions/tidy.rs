use egui::Context;
use horizon_core::{WorkspaceAlignment, WorkspaceId};

use super::super::HorizonApp;
use super::attached_workspace_ids;

/// Which workspaces a tidy pass arranges.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) enum TidyScope {
    /// Local workspaces only: a session load does not change the layout of a home.
    Local,
    /// Local workspaces, and mirror workspaces through their home.
    LocalAndMirrors,
}

impl HorizonApp {
    /// Arrange every workspace in the main window with its layout preset (Grid
    /// for one whose panels were placed by hand) and align the workspaces in a
    /// row in sidebar order. A mirror workspace is arranged by its home, so the
    /// home and every device keep the same layout.
    pub(in crate::app) fn tidy_attached_workspaces(
        &mut self,
        ctx: &Context,
        scope: TidyScope,
    ) -> Option<WorkspaceAlignment> {
        let attached = attached_workspace_ids(&self.board, &self.detached_workspaces);
        let (mirrors, local): (Vec<WorkspaceId>, Vec<WorkspaceId>) = attached
            .iter()
            .copied()
            .partition(|workspace_id| self.sync.is_mirror_workspace(*workspace_id));
        if scope == TidyScope::LocalAndMirrors {
            for workspace_id in mirrors {
                let layout = self.board.workspace_layout_value(workspace_id).unwrap_or_default();
                let _ = self.try_remote_arrange_workspace(workspace_id, Some(layout));
            }
        }
        let tidy = self.board.tidy_workspaces(&local, &attached);
        if tidy.changed {
            self.mark_runtime_dirty();
        }
        if let Some(alignment) = tidy.alignment
            && let Some((min, max)) = self.board.workspace_bounds(alignment.leftmost_workspace)
        {
            self.focus_workspace_bounds(ctx, min, max, true);
        }
        ctx.request_repaint();
        tidy.alignment
    }
}
