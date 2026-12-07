//! Tidy a remote board with its existing sequenced arrange and move actions.

use std::collections::VecDeque;
use std::time::Instant;

use egui::{Context, Pos2, Vec2};
use horizon_core::sync::{
    MAX_COORDINATE_MAGNITUDE, MAX_PENDING_INPUTS_PER_DEVICE, SyncArrangeWorkspaceAction, SyncBoardAction,
    SyncBoardActionKind, SyncBoardSummary, SyncDeviceRole, SyncError, SyncInputOutcome, SyncInputRecord,
    SyncMoveWorkspaceAction, SyncSubscriber,
};
use horizon_core::{Config, PanelLayout, WorkspaceId, WorkspaceTidyGeometry, plan_workspace_tidy_row};

use super::super::{NOTICE_TTL, SyncController};
use crate::app::HorizonApp;

pub(in crate::app::sync) struct RemoteTidy {
    node: String,
    store: String,
    actions: VecDeque<SyncBoardActionKind>,
    in_flight: Vec<u64>,
}

struct TidyPlan {
    actions: VecDeque<SyncBoardActionKind>,
    focus: Option<[f32; 4]>,
}

fn plan(
    summary: &SyncBoardSummary,
    node: &str,
    workspaces: &[(WorkspaceId, &str)],
    active: Option<WorkspaceId>,
) -> Option<TidyPlan> {
    let mut geometry = Vec::with_capacity(workspaces.len());
    for &(_, remote_id) in workspaces {
        let ws = summary
            .workspaces
            .iter()
            .find(|ws| ws.node_id == node && ws.workspace_id == remote_id)?;
        let mut panels: Vec<_> = summary
            .panels
            .iter()
            .filter(|p| p.node_id == node && p.workspace_id == remote_id)
            .collect();
        panels.sort_unstable_by_key(|p| (p.sort_order, &p.panel_id));
        geometry.push(WorkspaceTidyGeometry {
            origin: [ws.position_x, ws.position_y],
            preset: Config::from_sync_workspace_layout(ws.layout)?,
            panels: panels
                .into_iter()
                .map(|p| PanelLayout {
                    position: [p.position_x, p.position_y],
                    size: [p.width, p.height],
                })
                .collect(),
        });
    }
    let placements = plan_workspace_tidy_row(&geometry)?;
    let mut actions = VecDeque::new();
    let mut moves = Vec::new();
    let mut focus = None;
    // Arranging a growing frame on the home can push its neighbors. Establish all
    // final absolute origins after those arranges, including the row's anchor.
    let arranging = placements.iter().any(|p| p.arrange);
    for ((&(id, remote_id), ws), placement) in workspaces.iter().zip(geometry).zip(placements) {
        if placement.origin.iter().any(|v| v.abs() > MAX_COORDINATE_MAGNITUDE) {
            return None;
        }
        if placement.arrange {
            actions.push_back(SyncBoardActionKind::ArrangeWorkspace(SyncArrangeWorkspaceAction {
                workspace_id: remote_id.into(),
                layout: Config::to_sync_workspace_layout(Some(ws.preset.unwrap_or_default())) as i32,
            }));
        }
        if workspaces.len() > 1 && (arranging || placement.moved) {
            moves.push(SyncBoardActionKind::MoveWorkspace(SyncMoveWorkspaceAction {
                workspace_id: remote_id.into(),
                position_x: placement.origin[0],
                position_y: placement.origin[1],
            }));
        }
        if Some(id) == active || focus.is_none() {
            focus = Some(placement.frame);
        }
    }
    actions.extend(moves);
    Some(TidyPlan { actions, focus })
}

impl HorizonApp {
    pub(in crate::app) fn tidy_remote_workspaces(&mut self, ctx: &Context, attached: &[WorkspaceId]) {
        let Some(node) = self.sync.board_mode.active_remote_node() else {
            return;
        };
        let Some(sub) = self.sync.pub_sub.1.as_ref() else {
            return;
        };
        if sub.role() != SyncDeviceRole::Full
            || self.template_config.sync.effective_device_role() != SyncDeviceRole::Full
        {
            self.sync.notice = Some((
                "Tidy Workspaces requires Full access to the home.".into(),
                Instant::now() + NOTICE_TTL,
            ));
            return;
        }
        if self.sync.remote_tidy.is_some() {
            return;
        }
        if !self.sync.home_node_reachable(node) {
            self.sync.notice = Some((
                "Connect to the home to tidy its workspaces.".into(),
                Instant::now() + NOTICE_TTL,
            ));
            return;
        }
        let Some(summary) = &self.sync.cached_summary else {
            return;
        };
        let selected: Vec<_> = attached
            .iter()
            .filter_map(|&id| {
                self.sync
                    .workspace_owner(id)
                    .filter(|(owner, _)| *owner == node)
                    .map(|(_, remote)| (id, remote))
            })
            .collect();
        let Some(plan) = plan(summary, node, &selected, self.board.active_workspace) else {
            self.sync.notice = Some((
                "The home’s workspace layout is unavailable or exceeds the sync canvas.".into(),
                Instant::now() + NOTICE_TTL,
            ));
            return;
        };
        if !plan.actions.is_empty() {
            let records = sub.input_records();
            self.sync.remote_tidy = Some(RemoteTidy {
                node: node.to_owned(),
                store: summary.store_id.clone(),
                actions: plan.actions,
                in_flight: Vec::new(),
            });
            self.sync.advance_remote_tidy(&records);
        }
        if let Some([left, top, right, bottom]) = plan.focus {
            self.frame_tidied_workspace(ctx, Pos2::new(left, top), Vec2::new(right - left, bottom - top));
        }
        ctx.request_repaint();
    }
}

impl SyncController {
    pub(in crate::app::sync) fn advance_remote_tidy(&mut self, records: &[SyncInputRecord]) {
        let Some(mut tidy) = self.remote_tidy.take() else {
            return;
        };
        let Some(sub) = &self.pub_sub.1 else { return };
        if !self.home_node_reachable(&tidy.node)
            || self.cached_summary.as_ref().is_none_or(|s| s.store_id != tidy.store)
            || sub.role() != SyncDeviceRole::Full
        {
            self.notice = Some((
                "Workspace tidy stopped after the home connection changed.".into(),
                Instant::now() + NOTICE_TTL,
            ));
            return;
        }
        if let Err(message) = tidy.advance(sub, records) {
            self.notice = Some((message, Instant::now() + NOTICE_TTL));
        } else if !tidy.actions.is_empty() || !tidy.in_flight.is_empty() {
            self.remote_tidy = Some(tidy);
        }
    }
}

impl RemoteTidy {
    fn advance(&mut self, sub: &SyncSubscriber, records: &[SyncInputRecord]) -> Result<(), String> {
        for seq in &self.in_flight {
            let record = records
                .iter()
                .find(|r| r.input_seq == *seq)
                .ok_or_else(|| "The home’s workspace tidy receipt is unavailable.".to_owned())?;
            match record.outcome {
                None => return Ok(()),
                Some(SyncInputOutcome::Delivered) => {}
                Some(_) => return Err(format!("The home stopped the workspace tidy ({}).", record.detail)),
            }
        }
        self.in_flight.clear();
        let available =
            MAX_PENDING_INPUTS_PER_DEVICE.saturating_sub(records.iter().filter(|r| r.outcome.is_none()).count());
        let arranging = matches!(self.actions.front(), Some(SyncBoardActionKind::ArrangeWorkspace(_)));
        for _ in 0..available {
            let Some(action) = self.actions.front() else { break };
            // Wait for the home to finish arranging before moving any workspace.
            if arranging && matches!(action, SyncBoardActionKind::MoveWorkspace(_)) {
                break;
            }
            match sub.send_board_action(
                &self.node,
                SyncBoardAction {
                    action: Some(action.clone()),
                },
            ) {
                Ok(seq) => {
                    self.actions.pop_front();
                    self.in_flight.push(seq);
                }
                Err(SyncError::OutboxFull) => break,
                Err(error) => return Err(format!("Horizon could not send the workspace tidy ({error}).")),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::sync::{SyncPanelSummary, SyncWorkspaceLayoutPreset, SyncWorkspaceSummary};

    fn workspace(id: &str, x: f32) -> SyncWorkspaceSummary {
        SyncWorkspaceSummary {
            node_id: "home".into(),
            workspace_id: id.into(),
            position_x: x,
            layout: SyncWorkspaceLayoutPreset::Grid as i32,
            ..Default::default()
        }
    }

    fn panel(id: &str, workspace: &str, slot: u32, x: f32) -> SyncPanelSummary {
        SyncPanelSummary {
            node_id: "home".into(),
            workspace_id: workspace.into(),
            panel_id: id.into(),
            sort_order: slot,
            position_x: x,
            position_y: 20.0,
            width: 520.0,
            height: 340.0,
            ..Default::default()
        }
    }

    #[test]
    fn sync_tidy_uses_all_published_slots_and_moves_only_selected_workspaces() {
        let summary = SyncBoardSummary {
            workspaces: vec![
                workspace("last", 6000.0),
                workspace("detached", 1800.0),
                workspace("first", 100.0),
            ],
            panels: vec![
                panel("possibly-hidden", "first", 1, 660.0),
                panel("visible", "first", 0, 120.0),
                panel("shell", "last", 0, 6020.0),
            ],
            ..Default::default()
        };
        let order = [(WorkspaceId(9), "first"), (WorkspaceId(2), "last")];
        let result = plan(&summary, "home", &order, Some(order[1].0)).expect("home layout");
        let actions: Vec<_> = result.actions.into_iter().collect();
        let [SyncBoardActionKind::MoveWorkspace(movement)] = &actions[..] else {
            panic!("only the second workspace should move")
        };
        assert_eq!(movement.workspace_id, "last");
        assert_eq!(movement.position_x, 1288.0);
        assert_eq!(movement.position_y, 0.0);
        assert_eq!(result.focus.expect("active frame")[0], movement.position_x + 4.0);
    }

    #[test]
    fn sync_tidy_arranges_before_sending_absolute_origins_and_rejects_an_unrepresentable_row() {
        let mut manual = workspace("manual", 0.0);
        manual.layout = SyncWorkspaceLayoutPreset::Default as i32;
        let mut summary = SyncBoardSummary {
            workspaces: vec![manual, workspace("empty", 2750.0)],
            ..Default::default()
        };
        let order = [(WorkspaceId(1), "manual"), (WorkspaceId(2), "empty")];
        let result = plan(&summary, "home", &order, None).expect("home layout");
        let actions: Vec<_> = result.actions.into_iter().collect();
        assert!(matches!(
            &actions[..],
            [
                SyncBoardActionKind::ArrangeWorkspace(_),
                SyncBoardActionKind::MoveWorkspace(_),
                SyncBoardActionKind::MoveWorkspace(_)
            ]
        ));
        summary.workspaces[0].position_x = MAX_COORDINATE_MAGNITUDE;
        assert!(plan(&summary, "home", &order, None).is_none());
        assert!(plan(&summary, "another-home", &order, None).is_none());
    }
}
