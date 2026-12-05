//! Creating an empty workspace from the sidebar.
use egui::Context;

use super::super::HorizonApp;

impl HorizonApp {
    /// Creates an empty workspace at `canvas_pos` or where new workspaces go.
    pub(in crate::app) fn create_new_workspace(&mut self, ctx: &Context, canvas_pos: Option<[f32; 2]>) {
        if self.try_open_home_workspace_picker(ctx) {
            return;
        }
        let name = format!("Workspace {}", self.board.workspaces.len() + 1);
        match canvas_pos {
            Some(position) => {
                let _ = self.create_workspace_at_visible(ctx, &name, position);
            }
            None => {
                let _ = self.create_workspace_visible(ctx, &name);
            }
        }
        self.mark_runtime_dirty();
    }
}
