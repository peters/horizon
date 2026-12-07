//! Close a local empty workspace from the sidebar or its canvas menu.
use egui::{Button, Context, RichText, Ui};
use horizon_core::{Workspace, WorkspaceId};

use crate::{app::HorizonApp, theme};

pub(in crate::app) fn close_empty_workspace_menu_item(ui: &mut Ui, enabled: bool) -> bool {
    ui.add_enabled(
        enabled,
        Button::new(
            RichText::new("Close Empty Workspace")
                .size(12.0)
                .color(theme::FG_SOFT()),
        )
        .frame(false),
    )
    .on_disabled_hover_text("Only an empty local workspace with another local workspace on the board can close.")
    .clicked()
}

impl HorizonApp {
    pub(super) fn workspace_after_empty_close(&self, workspace: &Workspace) -> Option<WorkspaceId> {
        if workspace.transient || !workspace.panels.is_empty() || !self.board.can_remove_empty_workspace(workspace.id) {
            return None;
        }
        self.board
            .workspaces
            .iter()
            .find(|other| other.id != workspace.id && !other.transient)
            .map(|other| other.id)
    }

    pub(in crate::app) fn close_empty_workspace(&mut self, ctx: &Context, id: WorkspaceId) {
        let Some(next) = self
            .board
            .workspace(id)
            .and_then(|ws| self.workspace_after_empty_close(ws))
        else {
            return;
        };
        let was_active = self.board.active_workspace == Some(id);
        if self.board.remove_empty_workspace(id) {
            if was_active {
                if self.focus_workspace_window(ctx, next) {
                    self.board.focus_workspace(next);
                } else {
                    self.focus_workspace_visible(ctx, next, false);
                }
            }
            self.mark_runtime_dirty();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_support::test_app;
    use horizon_core::{PanelKind, PanelOptions};

    fn device_panel() -> PanelOptions {
        PanelOptions {
            kind: PanelKind::Device,
            command: Some("127.0.0.1:5900".into()),
            ..Default::default()
        }
    }

    #[test]
    fn empty_close_keeps_one_local_workspace_and_focuses_a_local_successor() {
        let (_temp, mut app) = test_app();
        let ctx = Context::default();
        let mirror = app.board.create_workspace("Home mirror");
        app.board.workspace_mut(mirror).unwrap().transient = true;
        let first = app.board.create_workspace("Local");
        app.board.focus_workspace(first);

        app.close_empty_workspace(&ctx, mirror);
        app.close_empty_workspace(&ctx, first);
        assert_eq!(app.board.workspaces.len(), 2);

        let next = app.board.create_workspace("Local with a panel");
        let panel = app.board.create_panel(device_panel(), next).unwrap();
        app.board.focus_workspace(first);
        app.close_empty_workspace(&ctx, first);
        assert!(app.board.workspace(first).is_none());
        assert!(app.board.workspace(mirror).is_some());
        assert_eq!(app.board.active_workspace, Some(next));
        assert_eq!(app.board.focused, Some(panel));
    }

    #[test]
    fn empty_close_rechecks_for_panels_at_click_time() {
        let (_temp, mut app) = test_app();
        let _keep = app.board.create_workspace("Keep");
        let target = app.board.create_workspace("Empty");
        assert!(
            app.workspace_layout_capabilities(app.board.workspace(target).unwrap())
                .can_remove_empty
        );
        let panel = app.board.create_panel(device_panel(), target).unwrap();
        app.board.panel_mut(panel).unwrap().visible = false;

        app.close_empty_workspace(&Context::default(), target);
        assert!(app.board.workspace(target).is_some());
        assert!(app.board.panel(panel).is_some());
    }
}
