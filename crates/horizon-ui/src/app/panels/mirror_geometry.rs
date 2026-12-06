//! Away-side drag and resize of a mirror panel that belongs to a home.

use std::time::Instant;

use egui::Vec2;
use horizon_core::{PanelId, WorkspaceId};

use super::PanelUiOutcome;
use crate::app::HorizonApp;

impl HorizonApp {
    /// Keep the local layout of a mirror panel while the pointer drags or resizes it, and send the
    /// released position or size to the home. `drop_position` is where a released drag ends.
    pub(super) fn sync_mirror_panel_geometry(
        &mut self,
        panel_id: PanelId,
        workspace_id: WorkspaceId,
        outcome: &PanelUiOutcome,
        drop_position: Option<[f32; 2]>,
    ) {
        if !self.sync.is_mirror_panel(panel_id) {
            return;
        }
        let now = Instant::now();
        // An arranged drag only previews the drop, so the local layout does not change.
        let arranged = self.panel_is_arranged(panel_id, workspace_id);
        if !arranged && (outcome.drag.started || outcome.drag.delta != Vec2::ZERO) {
            self.sync.note_geometry_gesture(&[panel_id], now);
        }
        if outcome.drag.stopped
            && let Some(position) = drop_position
        {
            if !arranged {
                self.sync.release_geometry_gesture(&[panel_id], now);
            }
            let _ = self.try_remote_move_panel(panel_id, None, position, [0.0, 0.0]);
        }

        // A resize in an arranged workspace lays out every panel of that workspace again.
        let resized = if arranged {
            self.board
                .workspace(workspace_id)
                .map_or_else(|| vec![panel_id], |workspace| workspace.panels.clone())
        } else {
            vec![panel_id]
        };
        if outcome.resize_delta != Vec2::ZERO {
            self.sync.note_geometry_gesture(&resized, now);
        }
        if outcome.commit_terminal_resize
            && let Some((position, size)) = self.board.panel(panel_id).map(|p| (p.layout.position, p.layout.size))
        {
            self.sync.release_geometry_gesture(&resized, now);
            let _ = self.try_remote_move_panel(panel_id, None, position, size);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use horizon_core::sync::{
        SyncBoardSummary, SyncDeviceRole, SyncNodeSummary, SyncPanelKind, SyncPanelSummary, SyncSubscriber,
        SyncSubscriberAuth, SyncSubscriberConfig, SyncWorkspaceSummary,
    };

    use super::*;
    use crate::app::panels::PanelDragOutcome;
    use crate::app::test_support::test_app;

    const HOME_POSITION: [f32; 2] = [20.0, 60.0];
    const HOME_SIZE: [f32; 2] = [900.0, 420.0];

    fn summary(rev: u64, position: [f32; 2], size: [f32; 2]) -> SyncBoardSummary {
        SyncBoardSummary {
            store_id: "store-geometry".into(),
            board_rev: rev,
            nodes: vec![SyncNodeSummary {
                node_id: "home-node".into(),
                display_name: "Home".into(),
                online: true,
                ..Default::default()
            }],
            workspaces: vec![SyncWorkspaceSummary {
                node_id: "home-node".into(),
                workspace_id: "ws-free".into(),
                name: "Free".into(),
                ..Default::default()
            }],
            panels: vec![SyncPanelSummary {
                node_id: "home-node".into(),
                workspace_id: "ws-free".into(),
                panel_id: "p-agent".into(),
                name: "agent".into(),
                kind: SyncPanelKind::Shell as i32,
                rows: 24,
                cols: 80,
                position_x: position[0],
                position_y: position[1],
                width: size[0],
                height: size[1],
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn away_with_mirror() -> (tempfile::TempDir, HorizonApp, PanelId, WorkspaceId) {
        let (tmp, mut app) = test_app();
        let cfg = SyncSubscriberConfig::new(
            "ws://127.0.0.1:9/sync",
            SyncSubscriberAuth::bearer("tok_0123456789abcdef0123456789abcdef"),
            tmp.path().join("away-geometry.db"),
            "away-1",
            "Away",
            SyncDeviceRole::Full,
        );
        app.sync.set_test_subscriber(SyncSubscriber::start(cfg).expect("sub"));
        assert!(reconcile(&mut app, &summary(1, HOME_POSITION, HOME_SIZE)));
        let panel = app
            .board
            .panels
            .iter()
            .find(|p| p.title == "agent")
            .expect("mirror panel");
        let (id, workspace_id) = (panel.id, panel.workspace_id);
        (tmp, app, id, workspace_id)
    }

    fn reconcile(app: &mut HorizonApp, summary: &SyncBoardSummary) -> bool {
        let wake: horizon_core::OutputWake = Arc::new(|_| {});
        app.sync.reconcile(&app.template_config, summary, &mut app.board, &wake)
    }

    fn layout(app: &HorizonApp, id: PanelId) -> ([f32; 2], [f32; 2]) {
        let panel = app.board.panel(id).expect("panel");
        (panel.layout.position, panel.layout.size)
    }

    fn sent_actions(app: &HorizonApp) -> usize {
        app.sync.test_input_record_count()
    }

    #[test]
    fn a_dragged_mirror_panel_ignores_stale_home_layouts_until_the_home_confirms() {
        let (_tmp, mut app, id, ws) = away_with_mirror();
        let dragged = [300.0, 200.0];
        let moving = PanelUiOutcome {
            drag: PanelDragOutcome {
                started: true,
                delta: Vec2::new(280.0, 140.0),
                ..PanelDragOutcome::default()
            },
            ..PanelUiOutcome::default()
        };
        assert!(app.board.move_panel(id, dragged));
        app.sync_mirror_panel_geometry(id, ws, &moving, None);
        let _ = reconcile(&mut app, &summary(2, HOME_POSITION, HOME_SIZE));
        assert_eq!(
            layout(&app, id).0,
            dragged,
            "a summary during the drag must not move the panel back"
        );

        let released = PanelUiOutcome {
            drag: PanelDragOutcome {
                stopped: true,
                ..PanelDragOutcome::default()
            },
            ..PanelUiOutcome::default()
        };
        app.sync_mirror_panel_geometry(id, ws, &released, Some(dragged));
        assert_eq!(sent_actions(&app), 1, "the drop goes to the home");
        let _ = reconcile(&mut app, &summary(3, HOME_POSITION, HOME_SIZE));
        assert_eq!(
            layout(&app, id).0,
            dragged,
            "a summary sent before the drop must not move the panel back"
        );

        let _ = reconcile(&mut app, &summary(4, dragged, HOME_SIZE));
        let _ = reconcile(&mut app, &summary(5, [60.0, 180.0], HOME_SIZE));
        assert_eq!(
            layout(&app, id).0,
            [60.0, 180.0],
            "after the confirmation the home layout applies again"
        );
    }

    #[test]
    fn a_resized_mirror_panel_sends_its_size_and_keeps_it_until_the_home_confirms() {
        let (_tmp, mut app, id, ws) = away_with_mirror();
        let resized = [640.0, 360.0];
        let resizing = PanelUiOutcome {
            resize_delta: Vec2::new(resized[0] - HOME_SIZE[0], resized[1] - HOME_SIZE[1]),
            ..PanelUiOutcome::default()
        };
        assert!(app.board.resize_panel(id, resized));
        app.sync_mirror_panel_geometry(id, ws, &resizing, None);
        assert_eq!(sent_actions(&app), 0, "the size goes to the home only on release");

        let released = PanelUiOutcome {
            commit_terminal_resize: true,
            ..PanelUiOutcome::default()
        };
        app.sync_mirror_panel_geometry(id, ws, &released, None);
        assert_eq!(sent_actions(&app), 1);
        let _ = reconcile(&mut app, &summary(2, HOME_POSITION, HOME_SIZE));
        assert_eq!(layout(&app, id), (HOME_POSITION, resized));

        let _ = reconcile(&mut app, &summary(3, HOME_POSITION, resized));
        let _ = reconcile(&mut app, &summary(4, HOME_POSITION, [700.0, 500.0]));
        assert_eq!(layout(&app, id).1, [700.0, 500.0]);
    }
}
