//! Terminal grid fit on a headless home.
//!
//! A window fits each terminal grid to its panel in the terminal widget every frame. A headless
//! home draws no frame, so a panel that an away device or a workspace layout resizes keeps its old
//! grid unless this tick fits it.

use crate::app::HorizonApp;
use crate::app::panels::panel_body_size_for_panel_size;
use crate::terminal_widget::initial_viewport_for_available_space;

impl HorizonApp {
    /// Fit the grid of each local terminal to its panel size. Returns whether a grid changed.
    pub(super) fn fit_headless_terminal_grids(&mut self) -> bool {
        let mut changed = false;
        for panel in &mut self.board.panels {
            if self.sync.has_active_home_fit_lease(panel.id) {
                continue;
            }
            let body_size = panel_body_size_for_panel_size(panel.layout.size.into());
            let viewport = initial_viewport_for_available_space(body_size);
            let Some(terminal) = panel.terminal_mut().filter(|t| !t.is_synced_mirror()) else {
                continue;
            };
            if (terminal.rows(), terminal.cols()) == (viewport.rows, viewport.cols) {
                continue;
            }
            terminal.resize_immediately(viewport.rows, viewport.cols, viewport.cell_width, viewport.cell_height);
            changed = true;
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use horizon_core::{PanelOptions, Terminal};

    use super::*;
    use crate::app::test_support::test_app;

    fn grid(app: &HorizonApp, id: horizon_core::PanelId) -> (u16, u16) {
        app.board
            .panel(id)
            .and_then(horizon_core::Panel::terminal)
            .map_or((0, 0), |terminal: &Terminal| (terminal.rows(), terminal.cols()))
    }

    #[test]
    fn a_resized_panel_gets_the_grid_of_its_new_size() {
        let (_temp, mut app) = test_app();
        let ws = app.board.create_workspace("Work");
        let id = app.board.create_panel(PanelOptions::default(), ws).expect("panel");
        assert!(app.board.resize_panel(id, [980.0, 490.0]));
        let _ = app.fit_headless_terminal_grids();
        let wide = grid(&app, id);

        assert!(app.board.resize_panel(id, [520.0, 300.0]));
        assert!(app.fit_headless_terminal_grids());
        let narrow = grid(&app, id);
        let expected = initial_viewport_for_available_space(panel_body_size_for_panel_size(
            app.board.panel(id).expect("panel").layout.size.into(),
        ));
        assert_eq!(narrow, (expected.rows, expected.cols));
        assert!(narrow.0 < wide.0 && narrow.1 < wide.1, "{narrow:?} < {wide:?}");
        assert!(!app.fit_headless_terminal_grids(), "an unchanged size keeps the grid");
        app.board.shutdown_terminal_panels();
    }

    #[test]
    fn a_size_from_an_away_device_resizes_the_home_grid() {
        use horizon_core::sync::{SyncBoardAction, SyncBoardActionKind, SyncInputOutcome, SyncMovePanelAction};

        let (_temp, mut app) = test_app();
        let ws = app.board.create_workspace("Work");
        let id = app.board.create_panel(PanelOptions::default(), ws).expect("panel");
        let _ = app.fit_headless_terminal_grids();
        let before = grid(&app, id);
        let panel = app.board.panel(id).expect("panel");
        let (local_id, position) = (panel.local_id.clone(), panel.layout.position);
        let action = SyncBoardAction {
            action: Some(SyncBoardActionKind::MovePanel(SyncMovePanelAction {
                panel_id: local_id,
                target_workspace_id: String::new(),
                position_x: position[0],
                position_y: position[1],
                width: 1_200.0,
                height: 700.0,
            })),
        };
        let (outcome, detail) = app.execute_inbound_board_action(&egui::Context::default(), "away", action);
        assert_eq!(outcome, SyncInputOutcome::Delivered, "{detail}");
        assert_eq!(app.board.panel(id).expect("panel").layout.size, [1_200.0, 700.0]);
        assert!(app.fit_headless_terminal_grids());
        let after = grid(&app, id);
        assert!(after.0 > before.0 && after.1 > before.1, "{after:?} > {before:?}");
        app.board.shutdown_terminal_panels();
    }
}
