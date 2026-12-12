//! Terminal grid fit on a headless home.
//!
//! A window fits each terminal grid to its panel in the terminal widget every frame. A headless
//! home draws no frame, so a panel that an away device or a workspace layout resizes keeps its old
//! grid unless this tick fits it.

use horizon_core::TerminalGridSize;

use crate::app::HorizonApp;
use crate::app::panels::{PanelBodyInsets, panel_body_size_for_panel_size};
use crate::terminal_widget::{
    PanelPtyGridAction, PanelPtyResizeOrigin, apply_panel_pty_resize, initial_viewport_for_available_space,
    resolve_panel_pty_grid,
};

impl HorizonApp {
    /// Fit the grid of each local terminal to its panel size. Returns whether a grid changed.
    pub(in crate::app) fn fit_headless_terminal_grids(&mut self) -> bool {
        let pty_policy = self.conversation_pty_policy();
        let mut changed = false;
        for index in 0..self.board.panels.len() {
            let panel_id = self.board.panels[index].id;
            let resize_locked = self.sync.has_active_home_fit_lease(panel_id);
            let has_row2 = self.panel_has_row2(&self.board.panels[index]);
            let panel = &mut self.board.panels[index];
            if panel.terminal().is_none() {
                continue;
            }
            // A headless home draws no goal line and no prompt bar, so the grid keeps the full
            // panel body. Insets here would resize the agent's PTY each time a prompt starts.
            let body_size =
                panel_body_size_for_panel_size(panel.layout.size.into(), has_row2, PanelBodyInsets::ZERO, 1.0);
            let viewport = initial_viewport_for_available_space(body_size);
            let PanelPtyGridAction::Local(target) = resolve_panel_pty_grid(
                panel,
                TerminalGridSize::new(viewport.rows, viewport.cols),
                pty_policy,
                resize_locked,
            ) else {
                continue;
            };
            let (rows, cols) = horizon_core::bounded_terminal_grid(target.rows, target.cols);
            if panel.terminal().is_some_and(|t| (t.rows(), t.cols()) == (rows, cols)) {
                continue;
            }
            if apply_panel_pty_resize(
                panel,
                PanelPtyGridAction::Local(TerminalGridSize::new(rows, cols)),
                viewport.cell_width,
                viewport.cell_height,
                true,
                PanelPtyResizeOrigin::HeadlessFit,
            ) {
                changed = true;
            }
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
        let panel = app.board.panel(id).expect("panel");
        let expected = initial_viewport_for_available_space(panel_body_size_for_panel_size(
            panel.layout.size.into(),
            app.panel_has_row2(panel),
            crate::app::panels::PanelBodyInsets::ZERO,
            1.0,
        ));
        assert_eq!(narrow, (expected.rows, expected.cols));
        assert!(narrow.0 < wide.0 && narrow.1 < wide.1, "{narrow:?} < {wide:?}");
        assert!(!app.fit_headless_terminal_grids(), "an unchanged size keeps the grid");
        app.board.shutdown_terminal_panels();
    }

    fn move_from_away(app: &mut HorizonApp, id: horizon_core::PanelId, size: [f32; 2]) {
        use horizon_core::sync::{SyncBoardAction, SyncBoardActionKind, SyncInputOutcome, SyncMovePanelAction};

        let panel = app.board.panel(id).expect("panel");
        let (local_id, position) = (panel.local_id.clone(), panel.layout.position);
        let action = SyncBoardAction {
            action: Some(SyncBoardActionKind::MovePanel(SyncMovePanelAction {
                panel_id: local_id,
                target_workspace_id: String::new(),
                position_x: position[0],
                position_y: position[1],
                width: size[0],
                height: size[1],
            })),
        };
        let (outcome, detail) = app.execute_inbound_board_action(&egui::Context::default(), "away", action);
        assert_eq!(outcome, SyncInputOutcome::Delivered, "{detail}");
    }

    #[test]
    fn a_size_from_an_away_device_resizes_the_home_grid() {
        let (_temp, mut app) = test_app();
        let ws = app.board.create_workspace("Work");
        let id = app.board.create_panel(PanelOptions::default(), ws).expect("panel");
        let _ = app.fit_headless_terminal_grids();
        let before = grid(&app, id);
        move_from_away(&mut app, id, [1_200.0, 700.0]);
        assert_eq!(app.board.panel(id).expect("panel").layout.size, [1_200.0, 700.0]);
        assert!(app.fit_headless_terminal_grids());
        let after = grid(&app, id);
        assert!(after.0 > before.0 && after.1 > before.1, "{after:?} > {before:?}");
        app.board.shutdown_terminal_panels();
    }

    #[test]
    fn a_huge_size_from_an_away_device_keeps_the_grid_within_the_sync_limits() {
        let (_temp, mut app) = test_app();
        let ws = app.board.create_workspace("Work");
        let id = app.board.create_panel(PanelOptions::default(), ws).expect("panel");
        move_from_away(&mut app, id, [1.0e6, 1.0e6]);
        assert!(app.fit_headless_terminal_grids());
        assert_eq!(grid(&app, id), horizon_core::bounded_terminal_grid(u16::MAX, u16::MAX));
        assert!(!app.fit_headless_terminal_grids(), "a bounded grid stays as it is");
        app.board.shutdown_terminal_panels();
    }

    #[test]
    fn window_and_headless_compute_identical_body_size_with_and_without_tabs() {
        use egui::{Pos2, Rect, Vec2};
        use horizon_core::PanelKind;

        let (_temp, mut app) = test_app();
        app.template_config.features.conversation_view = true;
        let ws = app.board.create_workspace("Work");

        let shell_id = app.board.create_panel(PanelOptions::default(), ws).expect("shell");
        let agent_id = app.board.create_panel(PanelOptions::default(), ws).expect("agent");
        app.board.panel_mut(agent_id).expect("agent").kind = PanelKind::Claude;

        let canvas = Rect::from_min_size(Pos2::ZERO, Vec2::new(3000.0, 1200.0));
        for (id, expect_row2) in [(shell_id, false), (agent_id, true)] {
            let _ = app.board.resize_panel(id, [1040.0, 700.0]);
            let panel = app.board.panel(id).expect("panel");
            assert_eq!(panel.layout.size, [1040.0, 700.0]);
            assert_eq!(app.panel_has_row2(panel), expect_row2);
            let window_body = app
                .panel_screen_geometry(panel, canvas)
                .and_then(|g| g.terminal_body_screen_rect)
                .expect("window terminal body")
                .size();
            let headless_body = panel_body_size_for_panel_size(
                panel.layout.size.into(),
                app.panel_has_row2(panel),
                PanelBodyInsets::ZERO,
                1.0,
            );
            assert!(
                (window_body - headless_body).length() <= 0.01,
                "window ({window_body:?}) and headless ({headless_body:?}) body sizes must agree (has_row2={expect_row2})"
            );
        }

        let _ = app.fit_headless_terminal_grids();
        let shell_grid = grid(&app, shell_id);
        let agent_grid = grid(&app, agent_id);
        assert!(
            agent_grid.0 < shell_grid.0,
            "two-row head panel ({agent_grid:?}) must have fewer terminal rows than one-row head ({shell_grid:?})"
        );
        app.board.shutdown_terminal_panels();
    }

    fn panel_size_for_headless_body(has_row2: bool, target_cols: u16, target_rows: u16) -> [f32; 2] {
        let mut width = (f32::from(target_cols) * 7.8) + 40.0;
        let mut height = (f32::from(target_rows) * 16.9) + 100.0;
        for _ in 0..64 {
            let body = panel_body_size_for_panel_size([width, height].into(), has_row2, PanelBodyInsets::ZERO, 1.0);
            let vp = initial_viewport_for_available_space(body);
            if vp.cols == target_cols && vp.rows == target_rows {
                return [width, height];
            }
            if vp.cols < target_cols {
                width += f32::from(vp.cell_width);
            } else if vp.cols > target_cols {
                width -= f32::from(vp.cell_width) * 0.5;
            }
            if vp.rows < target_rows {
                height += f32::from(vp.cell_height);
            } else if vp.rows > target_rows {
                height -= f32::from(vp.cell_height) * 0.5;
            }
        }
        panic!("could not find headless panel size for {target_cols}x{target_rows}");
    }

    #[test]
    fn sync_headless_fit_keeps_conversation_floor_by_default_and_follows_panel_when_opted_out() {
        use horizon_core::{ConversationPtyWidthMode, PanelKind, PanelView};

        let (_temp, mut app) = test_app();
        assert!(app.template_config.features.conversation_view);
        assert_eq!(
            app.template_config.features.conversation_pty_width,
            ConversationPtyWidthMode::Fixed
        );
        let ws = app.board.create_workspace("Work");
        let id = app.board.create_panel(PanelOptions::default(), ws).expect("panel");
        {
            let panel = app.board.panel_mut(id).expect("panel");
            panel.kind = PanelKind::Claude;
            let _ = panel.set_view(PanelView::Conversation);
        }

        let has_row2 = app.panel_has_row2(app.board.panel(id).expect("panel"));
        let narrow_size = panel_size_for_headless_body(has_row2, 62, 16);
        let narrow_vp = initial_viewport_for_available_space(panel_body_size_for_panel_size(
            narrow_size.into(),
            has_row2,
            PanelBodyInsets::ZERO,
            1.0,
        ));
        assert_eq!((narrow_vp.cols, narrow_vp.rows), (62, 16));

        move_from_away(&mut app, id, narrow_size);
        let _ = app.fit_headless_terminal_grids();
        assert_eq!(grid(&app, id), (30, 120));
        assert!(!app.fit_headless_terminal_grids(), "floor grid stays stable");

        move_from_away(&mut app, id, [1.0e6, 1.0e6]);
        assert!(app.fit_headless_terminal_grids());
        assert_eq!(grid(&app, id), horizon_core::bounded_terminal_grid(u16::MAX, u16::MAX));

        move_from_away(&mut app, id, narrow_size);
        assert!(app.fit_headless_terminal_grids());
        assert_eq!(grid(&app, id), (30, 120));

        app.template_config.features.conversation_pty_width = ConversationPtyWidthMode::FollowPanel;
        assert!(app.fit_headless_terminal_grids());
        assert_eq!(grid(&app, id), (16, 62));

        app.board.shutdown_terminal_panels();
    }
}
