use egui::{Context, Pos2, Vec2, ViewportId};
use horizon_core::{PanelId, WorkspaceId};

use crate::app::HorizonApp;

use super::super::PanelUiOutcome;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::app) struct ArrangedPanelDrag {
    panel_id: PanelId,
    workspace_id: WorkspaceId,
    viewport_id: ViewportId,
    preview_position: Pos2,
}

impl ArrangedPanelDrag {
    fn new(panel_id: PanelId, workspace_id: WorkspaceId, viewport_id: ViewportId, preview_position: Pos2) -> Self {
        Self {
            panel_id,
            workspace_id,
            viewport_id,
            preview_position,
        }
    }

    fn matches(self, panel_id: PanelId, workspace_id: WorkspaceId, viewport_id: ViewportId) -> bool {
        self.panel_id == panel_id && self.workspace_id == workspace_id && self.viewport_id == viewport_id
    }

    fn preview_for(self, panel_id: PanelId, workspace_id: WorkspaceId) -> Option<Pos2> {
        (self.panel_id == panel_id && self.workspace_id == workspace_id).then_some(self.preview_position)
    }

    fn belongs_to(self, panel_id: PanelId, workspace_id: WorkspaceId) -> bool {
        self.panel_id == panel_id && self.workspace_id == workspace_id
    }

    fn advance(&mut self, delta: Vec2) -> Pos2 {
        self.preview_position += delta;
        self.preview_position
    }
}

impl HorizonApp {
    pub(in crate::app::panels) fn clear_inactive_arranged_panel_drag(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
    ) -> Option<Pos2> {
        let drag = self.arranged_panel_drag?;
        if drag.panel_id != panel_id {
            return None;
        }
        let same_viewport = drag.viewport_id == ctx.viewport_id();
        if !same_viewport || !ctx.input(|input| input.pointer.primary_down()) {
            self.arranged_panel_drag = None;
            ctx.request_repaint();
            return same_viewport.then_some(drag.preview_position);
        }
        None
    }

    pub(in crate::app) fn arranged_panel_position(
        &self,
        panel_id: PanelId,
        workspace_id: WorkspaceId,
        fallback: Pos2,
    ) -> Pos2 {
        let Some(preview_position) = self
            .arranged_panel_drag
            .and_then(|drag| drag.preview_for(panel_id, workspace_id))
        else {
            return fallback;
        };

        if self.panel_is_arranged(panel_id, workspace_id) {
            preview_position
        } else {
            fallback
        }
    }

    pub(in crate::app::panels) fn panel_is_arranged(&self, panel_id: PanelId, workspace_id: WorkspaceId) -> bool {
        if !self
            .board
            .panel(panel_id)
            .is_some_and(|panel| panel.workspace_id == workspace_id)
        {
            return false;
        }
        self.board
            .workspace(workspace_id)
            .is_some_and(|workspace| workspace.layout.is_some())
    }

    fn reorder_arranged_panel(&mut self, panel_id: PanelId, position: [f32; 2]) -> bool {
        self.board.reorder_arranged_slot(panel_id, position)
    }

    pub(super) fn apply_panel_drag(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        workspace_id: WorkspaceId,
        canvas_position: Pos2,
        outcome: &PanelUiOutcome,
    ) -> Option<[f32; 2]> {
        let viewport_id = ctx.viewport_id();
        let arranged = self.panel_is_arranged(panel_id, workspace_id);
        let active_drag_matches = self
            .arranged_panel_drag
            .is_some_and(|drag| drag.matches(panel_id, workspace_id, viewport_id));
        let drag_belongs_to_panel = self
            .arranged_panel_drag
            .is_some_and(|drag| drag.belongs_to(panel_id, workspace_id));

        if drag_belongs_to_panel && !active_drag_matches {
            self.arranged_panel_drag = None;
            ctx.request_repaint();
        }

        if self.canvas_pan_input_claimed {
            if drag_belongs_to_panel {
                self.arranged_panel_drag = None;
                ctx.request_repaint();
            }
            return None;
        }

        if !arranged {
            if drag_belongs_to_panel {
                self.arranged_panel_drag = None;
                ctx.request_repaint();
            }
            if outcome.drag.delta != Vec2::ZERO {
                let new_position = canvas_position + outcome.drag.delta;
                let _ = self.board.move_panel(panel_id, [new_position.x, new_position.y]);
                self.mark_runtime_dirty();
            }
            return None;
        }

        if outcome.drag.started || (outcome.drag.delta != Vec2::ZERO && !active_drag_matches) {
            let canonical_position = self.board.panel(panel_id).map_or(canvas_position, |panel| {
                Pos2::new(panel.layout.position[0], panel.layout.position[1])
            });
            self.arranged_panel_drag = Some(ArrangedPanelDrag::new(
                panel_id,
                workspace_id,
                viewport_id,
                canonical_position,
            ));
        }

        let is_mirror = self.sync.is_mirror_panel(panel_id);
        if outcome.drag.delta != Vec2::ZERO {
            // Egui reports the transformed Area's drag delta in canvas space,
            // so applying it directly stays correct at every zoom level.
            let preview_position = self
                .arranged_panel_drag
                .as_mut()
                .filter(|drag| drag.matches(panel_id, workspace_id, viewport_id))
                .map(|drag| drag.advance(outcome.drag.delta));
            if let Some(preview_position) = preview_position {
                if !is_mirror {
                    let position = [preview_position.x, preview_position.y];
                    if self.reorder_arranged_panel(panel_id, position) {
                        self.mark_runtime_dirty();
                    }
                }
                ctx.request_repaint();
            }
        }

        if outcome.drag.stopped
            && let Some(drag) = self
                .arranged_panel_drag
                .filter(|drag| drag.matches(panel_id, workspace_id, viewport_id))
        {
            self.arranged_panel_drag = None;
            ctx.request_repaint();
            return Some([drag.preview_position.x, drag.preview_position.y]);
        }

        None
    }
}

#[cfg(test)]
mod tests {
    use horizon_core::{Board, PanelKind, PanelOptions, WorkspaceLayout};

    use super::super::super::PanelDragOutcome;
    use crate::app::test_support::test_app;

    use super::*;

    fn editor_panel_options() -> PanelOptions {
        PanelOptions {
            kind: PanelKind::Device,
            command: Some("127.0.0.1:5900".to_string()),
            ..PanelOptions::default()
        }
    }

    #[test]
    fn arranged_drag_tracks_only_its_panel_workspace_and_viewport() {
        let panel_id = PanelId(7);
        let workspace_id = WorkspaceId(11);
        let mut drag = ArrangedPanelDrag::new(panel_id, workspace_id, ViewportId::ROOT, Pos2::new(120.0, 80.0));

        assert_eq!(drag.preview_for(panel_id, workspace_id), Some(Pos2::new(120.0, 80.0)));
        assert_eq!(drag.preview_for(PanelId(8), workspace_id), None);
        assert_eq!(drag.preview_for(panel_id, WorkspaceId(12)), None);
        assert!(drag.matches(panel_id, workspace_id, ViewportId::ROOT));
        assert!(!drag.matches(panel_id, workspace_id, ViewportId::from_hash_of("detached")));

        assert_eq!(drag.advance(Vec2::new(24.0, -16.0)), Pos2::new(144.0, 64.0));
    }

    #[test]
    fn stale_viewport_or_pointer_release_clears_only_the_source_panel_drag() {
        let (_temp, mut app) = test_app();
        let panel_id = PanelId(7);
        let workspace_id = WorkspaceId(11);
        let root_ctx = Context::default();
        app.arranged_panel_drag = Some(ArrangedPanelDrag::new(
            panel_id,
            workspace_id,
            ViewportId::from_hash_of("detached"),
            Pos2::ZERO,
        ));

        app.clear_inactive_arranged_panel_drag(&root_ctx, panel_id);
        assert!(app.arranged_panel_drag.is_none());

        app.arranged_panel_drag = Some(ArrangedPanelDrag::new(
            panel_id,
            workspace_id,
            ViewportId::ROOT,
            Pos2::ZERO,
        ));
        app.clear_inactive_arranged_panel_drag(&root_ctx, PanelId(8));
        assert!(app.arranged_panel_drag.is_some());

        app.clear_inactive_arranged_panel_drag(&root_ctx, panel_id);
        assert!(app.arranged_panel_drag.is_none());
    }

    #[test]
    fn arranged_drag_swaps_slots_without_clearing_the_layout() {
        let (_temp, mut app) = test_app();
        app.board = Board::new();
        let workspace_id = app.board.create_workspace("grid");
        let source = app
            .board
            .create_panel(editor_panel_options(), workspace_id)
            .expect("source panel should spawn");
        let target = app
            .board
            .create_panel(editor_panel_options(), workspace_id)
            .expect("target panel should spawn");
        app.board.arrange_workspace(workspace_id, WorkspaceLayout::Grid);
        let source_position = app.board.panel(source).expect("source panel").layout.position;
        let target_position = app.board.panel(target).expect("target panel").layout.position;
        let outcome = PanelUiOutcome {
            drag: PanelDragOutcome {
                started: true,
                delta: Vec2::new(
                    target_position[0] - source_position[0],
                    target_position[1] - source_position[1],
                ),
                ..PanelDragOutcome::default()
            },
            ..PanelUiOutcome::default()
        };

        app.apply_panel_drag(
            &Context::default(),
            source,
            workspace_id,
            Pos2::new(source_position[0], source_position[1]),
            &outcome,
        );

        let workspace = app.board.workspace(workspace_id).expect("workspace");
        assert_eq!(workspace.layout, Some(WorkspaceLayout::Grid));
        assert_eq!(workspace.panels, [target, source]);
        assert!(app.arranged_panel_drag.is_some());

        app.apply_panel_drag(
            &Context::default(),
            source,
            workspace_id,
            Pos2::new(target_position[0], target_position[1]),
            &PanelUiOutcome {
                drag: PanelDragOutcome {
                    stopped: true,
                    ..PanelDragOutcome::default()
                },
                ..PanelUiOutcome::default()
            },
        );
        assert!(app.arranged_panel_drag.is_none());
    }

    #[test]
    fn default_layout_drag_keeps_freeform_movement() {
        let (_temp, mut app) = test_app();
        app.board = Board::new();
        let workspace_id = app.board.create_workspace("freeform");
        let panel_id = app
            .board
            .create_panel(editor_panel_options(), workspace_id)
            .expect("panel should spawn");
        assert!(app.board.clear_workspace_layout(workspace_id));
        let original = app.board.panel(panel_id).expect("panel").layout.position;

        app.apply_panel_drag(
            &Context::default(),
            panel_id,
            workspace_id,
            Pos2::new(original[0], original[1]),
            &PanelUiOutcome {
                drag: PanelDragOutcome {
                    started: true,
                    delta: Vec2::new(30.0, 20.0),
                    ..PanelDragOutcome::default()
                },
                ..PanelUiOutcome::default()
            },
        );

        assert_eq!(app.board.workspace(workspace_id).expect("workspace").layout, None);
        let moved = app.board.panel(panel_id).expect("panel").layout.position;
        assert!(
            (moved[0] - original[0] - 30.0).abs() <= f32::EPSILON
                && (moved[1] - original[1] - 20.0).abs() <= f32::EPSILON,
            "expected the panel to move by [30, 20], got {moved:?} from {original:?}"
        );
        assert!(app.arranged_panel_drag.is_none());
    }

    struct HomeAwayRowsFixture {
        _home_tmp: tempfile::TempDir,
        home_app: HorizonApp,
        home_ws: WorkspaceId,
        home_panels: Vec<PanelId>,
        _away_tmp: tempfile::TempDir,
        away_app: HorizonApp,
        mirror_ws: WorkspaceId,
    }

    fn setup_home_and_away_rows_mirror() -> HomeAwayRowsFixture {
        use std::sync::Arc;

        use horizon_core::sync::{
            SyncBoardSummary, SyncDeviceRole, SyncNodeSummary, SyncPanelKind, SyncPanelSummary, SyncSubscriber,
            SyncSubscriberAuth, SyncSubscriberConfig, SyncWorkspaceLayoutPreset, SyncWorkspaceSummary,
        };

        let (home_tmp, mut home_app) = test_app();
        home_app.board = Board::new();
        let home_ws = home_app.board.create_workspace("Work");
        let home_ws_local = home_app.board.workspace(home_ws).expect("ws").local_id.clone();
        let home_panels: Vec<PanelId> = (0..3)
            .map(|_| {
                home_app
                    .board
                    .create_panel(editor_panel_options(), home_ws)
                    .expect("home panel")
            })
            .collect();
        home_app.board.arrange_workspace(home_ws, WorkspaceLayout::Rows);

        let panel_summaries: Vec<SyncPanelSummary> = home_panels
            .iter()
            .enumerate()
            .map(|(i, pid)| {
                let p = home_app.board.panel(*pid).expect("home panel");
                SyncPanelSummary {
                    node_id: "home-node".into(),
                    panel_id: p.local_id.clone(),
                    workspace_id: home_ws_local.clone(),
                    name: format!("P{i}"),
                    kind: SyncPanelKind::Shell as i32,
                    rows: 24,
                    cols: 80,
                    position_x: p.layout.position[0],
                    position_y: p.layout.position[1],
                    width: p.layout.size[0],
                    height: p.layout.size[1],
                    ..Default::default()
                }
            })
            .collect();
        let summary = SyncBoardSummary {
            store_id: "store-1".into(),
            board_rev: 1,
            nodes: vec![SyncNodeSummary {
                node_id: "home-node".into(),
                display_name: "Home".into(),
                online: true,
                ..Default::default()
            }],
            workspaces: vec![SyncWorkspaceSummary {
                node_id: "home-node".into(),
                workspace_id: home_ws_local,
                name: "Work".into(),
                layout: SyncWorkspaceLayoutPreset::Rows as i32,
                ..Default::default()
            }],
            panels: panel_summaries,
            ..Default::default()
        };

        let (away_tmp, mut away_app) = test_app();
        let sub_cfg = SyncSubscriberConfig::new(
            "ws://127.0.0.1:9/sync",
            SyncSubscriberAuth::bearer("tok_0123456789abcdef0123456789abcdef"),
            away_tmp.path().join("away-multi-slot.db"),
            "away-1",
            "Away",
            SyncDeviceRole::Full,
        );
        away_app
            .sync
            .set_test_subscriber(SyncSubscriber::start(sub_cfg).expect("sub"));
        let wake: horizon_core::OutputWake = Arc::new(|_| {});
        assert!(
            away_app
                .sync
                .reconcile(&away_app.template_config, &summary, &mut away_app.board, &wake)
        );
        let mirror_ws = away_app
            .board
            .workspaces
            .iter()
            .find(|ws| ws.name == "Work")
            .expect("mirror ws")
            .id;

        HomeAwayRowsFixture {
            _home_tmp: home_tmp,
            home_app,
            home_ws,
            home_panels,
            _away_tmp: away_tmp,
            away_app,
            mirror_ws,
        }
    }

    fn local_two_slot_rows_drag_order() -> Vec<usize> {
        let mut board = Board::new();
        let ws = board.create_workspace("Local");
        let panels: Vec<PanelId> = (0..3)
            .map(|_| board.create_panel(editor_panel_options(), ws).expect("local panel"))
            .collect();
        board.arrange_workspace(ws, WorkspaceLayout::Rows);
        let middle_pos = board.panel(panels[1]).expect("B").layout.position;
        let last_pos = board.panel(panels[2]).expect("C").layout.position;
        assert!(board.reorder_arranged_slot(panels[0], middle_pos));
        assert!(board.reorder_arranged_slot(panels[0], last_pos));
        board
            .workspace(ws)
            .expect("local ws")
            .panels
            .iter()
            .map(|id| panels.iter().position(|orig| orig == id).expect("index"))
            .collect()
    }

    #[test]
    fn away_arranged_multi_slot_drag_is_preview_only_and_matches_local_drag_on_home() {
        use horizon_core::sync::{SyncBoardAction, SyncBoardActionKind, SyncInputOutcome, SyncMovePanelAction};

        let ctx = Context::default();
        let mut fixture = setup_home_and_away_rows_mirror();
        let expected_indices = local_two_slot_rows_drag_order();
        assert_eq!(expected_indices, vec![1, 2, 0]);

        let mirror_panels = fixture
            .away_app
            .board
            .workspace(fixture.mirror_ws)
            .expect("ws")
            .panels
            .clone();
        assert_eq!(mirror_panels.len(), 3);
        let mirror_pos = |title: &str| {
            let id = mirror_panels
                .iter()
                .copied()
                .find(|pid| fixture.away_app.board.panel(*pid).is_some_and(|p| p.title == title))
                .expect("mirror panel by title");
            (id, fixture.away_app.board.panel(id).expect("panel").layout.position)
        };
        let (mirror_a, pos_a) = mirror_pos("P0");
        let (_, pos_b) = mirror_pos("P1");
        let (_, pos_c) = mirror_pos("P2");
        let origin_a = Pos2::new(pos_a[0], pos_a[1]);

        // Frame 1 & 2: drag A over B then onto C — mirror order must NOT mutate locally.
        for (started, delta) in [
            (true, Vec2::new(pos_b[0] - pos_a[0], pos_b[1] - pos_a[1])),
            (false, Vec2::new(pos_c[0] - pos_b[0], pos_c[1] - pos_b[1])),
        ] {
            let outcome = PanelUiOutcome {
                drag: PanelDragOutcome {
                    started,
                    delta,
                    ..PanelDragOutcome::default()
                },
                ..PanelUiOutcome::default()
            };
            assert!(
                fixture
                    .away_app
                    .apply_panel_drag(&ctx, mirror_a, fixture.mirror_ws, origin_a, &outcome)
                    .is_none()
            );
            assert_eq!(
                fixture.away_app.board.workspace(fixture.mirror_ws).expect("ws").panels,
                mirror_panels
            );
        }

        // Frame 3: pointer release clears arranged_panel_drag before apply_panel_outcome,
        // returning the final preview drop position over C.
        let released = fixture
            .away_app
            .clear_inactive_arranged_panel_drag(&ctx, mirror_a)
            .expect("release frame must preserve arranged mirror preview position");
        let stop = PanelUiOutcome {
            drag: PanelDragOutcome {
                stopped: true,
                ..PanelDragOutcome::default()
            },
            ..PanelUiOutcome::default()
        };
        let drop_pos = fixture
            .away_app
            .apply_panel_drag(&ctx, mirror_a, fixture.mirror_ws, origin_a, &stop)
            .unwrap_or([released.x, released.y]);
        assert!(fixture.away_app.arranged_panel_drag.is_none());
        assert!((drop_pos[0] - pos_c[0]).abs() <= 0.01 && (drop_pos[1] - pos_c[1]).abs() <= 0.01);

        // Home executes MovePanel with that drop position and matches the local drag order.
        let home_a_local = fixture
            .home_app
            .board
            .panel(fixture.home_panels[0])
            .expect("home A")
            .local_id
            .clone();
        let action = SyncBoardAction {
            action: Some(SyncBoardActionKind::MovePanel(SyncMovePanelAction {
                panel_id: home_a_local,
                target_workspace_id: String::new(),
                position_x: drop_pos[0],
                position_y: drop_pos[1],
                width: 0.0,
                height: 0.0,
            })),
        };
        let (outcome, _) = fixture.home_app.execute_inbound_board_action(&ctx, "away-1", action);
        assert_eq!(outcome, SyncInputOutcome::Delivered);
        assert_eq!(
            fixture.home_app.board.workspace_layout_value(fixture.home_ws),
            Some(WorkspaceLayout::Rows)
        );
        let home_indices: Vec<usize> = fixture
            .home_app
            .board
            .workspace(fixture.home_ws)
            .expect("home ws")
            .panels
            .iter()
            .map(|id| fixture.home_panels.iter().position(|orig| orig == id).expect("index"))
            .collect();
        assert_eq!(home_indices, expected_indices);
    }
}
