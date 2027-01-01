//! Home-side execution of inbound [`SyncBoardAction`] commands, away-side dispatch,
//! non-secret machine catalog publishing, Fit-to-This-Device lease management, and the
//! away-side browser engine choice of a mirrored browser panel.

mod board;
mod browser_start;
mod desktops;
pub(in crate::app::sync) mod fit_lease;
mod machines;
mod mirror_engine;
mod model_switch;
mod workspace_tidy;
pub(in crate::app::sync) use workspace_tidy::RemoteTidy;
#[cfg(test)]
mod tests;

use std::time::Instant;

use egui::Context;
use horizon_core::sync::{
    SyncBoardAction, SyncBoardActionKind, SyncCreateWorkspaceAction, SyncInboundBoardAction, SyncInputOutcome,
    SyncRepoCloneWorkspaceRequest,
};
use horizon_core::{PanelId, WorkspaceId};

pub(in crate::app) use self::browser_start::HomeBrowserStart;
pub(super) use self::fit_lease::{AwayFitLease, HomeFitLease, release_away_fit_leases_with_sub};
pub(super) use self::model_switch::{ModelSwitchJob, ModelWaits, PendingAwayModelSwitch};
use super::NOTICE_TTL;
use crate::app::HorizonApp;
use crate::terminal_widget::stop_guard_now;

/// The answer to a device that asks for a panel kind or a program that this home does not know, for example an agent
/// that only an older version supports.
const UNSUPPORTED_PANEL_KIND: &str = "This home does not support this kind of panel.";

impl HorizonApp {
    /// Drain inbound board actions from the local publisher and maintain fit leases.
    pub(super) fn poll_inbound_board_actions(&mut self, ctx: &Context) -> bool {
        let now = Instant::now();
        let mut changed = self.expire_home_fit_leases(now);
        changed |= self.renew_away_fit_leases(now);
        changed |= self.advance_model_switches(ctx);
        changed |= self.poll_repo_clone_workspace_requests(ctx);
        let actions: Vec<SyncInboundBoardAction> = if let Some(home) = &self.sync.home_service {
            match home.try_lock() {
                Ok(svc) => {
                    if let Some(job) = svc.take_settings_call() {
                        self.handle_home_settings(job);
                        changed = true;
                    }
                    svc.take_board_actions()
                }
                Err(_) => Vec::new(),
            }
        } else {
            self.sync
                .pub_sub
                .0
                .as_ref()
                .map(horizon_core::sync::SyncPublisher::take_board_actions)
                .unwrap_or_default()
        };
        if actions.is_empty() {
            return changed;
        }
        for item in actions {
            let (outcome, detail) = if let Some(SyncBoardActionKind::CreatePanel(a)) = &item.action.action
                && a.kind == horizon_core::sync::SyncPanelKind::Browser as i32
            {
                let Some(result) = self.start_home_browser(ctx, &item.device_id, item.input_seq, a) else {
                    changed = true;
                    continue;
                };
                result
            } else if let Some(SyncBoardActionKind::SetAgentModel(a)) = &item.action.action {
                let Some(refusal) = self.start_model_switch(&item.device_id, item.input_seq, a) else {
                    changed |= self.advance_model_switches(ctx);
                    continue;
                };
                refusal
            } else {
                self.execute_inbound_board_action(ctx, &item.device_id, item.action)
            };
            changed |= self.complete_inbound_board_action(item.device_id, item.input_seq, outcome, detail);
        }
        if changed {
            ctx.request_repaint();
        }
        changed
    }

    /// Drain workspace creation requests from finished `repo-clone-v1` jobs and
    /// create each workspace through the same path as `CreateWorkspaceAction`.
    fn poll_repo_clone_workspace_requests(&mut self, ctx: &Context) -> bool {
        let requests: Vec<SyncRepoCloneWorkspaceRequest> = if let Some(home) = &self.sync.home_service {
            match home.try_lock() {
                Ok(svc) => svc.take_repo_clone_workspace_requests(),
                Err(_) => Vec::new(),
            }
        } else {
            self.sync
                .pub_sub
                .0
                .as_ref()
                .map(horizon_core::sync::SyncPublisher::take_repo_clone_workspace_requests)
                .unwrap_or_default()
        };
        if requests.is_empty() {
            return false;
        }
        for req in requests {
            let action = SyncCreateWorkspaceAction {
                name: req.workspace_name,
                color_idx: req.color_idx,
                cwd: req.cwd,
            };
            let ws_id = self.create_synced_workspace(ctx, &action);
            if let Some(home) = &self.sync.home_service {
                if let Ok(svc) = home.try_lock() {
                    svc.complete_repo_clone_workspace(req.request_id, ws_id.as_deref());
                }
            } else if let Some(publisher) = &self.sync.pub_sub.0 {
                publisher.complete_repo_clone_workspace(req.request_id, ws_id.as_deref());
            }
        }
        self.sync.cursors.1 = None;
        self.mark_runtime_dirty();
        ctx.request_repaint();
        true
    }

    /// Report the outcome of an inbound board action to the device that sent it. Returns whether it was delivered.
    fn complete_inbound_board_action(
        &mut self,
        device_id: String,
        input_seq: u64,
        outcome: SyncInputOutcome,
        detail: String,
    ) -> bool {
        if let Some(home) = self.sync.home_service.clone() {
            let completed = home
                .try_lock()
                .map(|svc| svc.complete_board_action(&device_id, input_seq, outcome, &detail))
                .is_ok();
            if !completed {
                self.sync
                    .dispatch_complete_home_board_action(home, device_id, input_seq, outcome, detail);
            }
        } else if let Some(publisher) = &self.sync.pub_sub.0 {
            publisher.complete_board_action(&device_id, input_seq, outcome, &detail);
        }
        if outcome == SyncInputOutcome::Delivered {
            self.sync.cursors.1 = None;
            self.mark_runtime_dirty();
            return true;
        }
        false
    }

    /// Execute one validated inbound [`SyncBoardAction`] on the home workstation's [`horizon_core::Board`].
    pub(in crate::app) fn execute_inbound_board_action(
        &mut self,
        ctx: &Context,
        device_id: &str,
        action: SyncBoardAction,
    ) -> (SyncInputOutcome, String) {
        let Some(kind) = action.action else {
            return (SyncInputOutcome::TargetMissing, "empty board action".into());
        };
        match kind {
            SyncBoardActionKind::CreatePanel(a) => self.exec_create_panel(ctx, &a),
            SyncBoardActionKind::CreateWorkspace(a) => self.exec_create_workspace(ctx, &a),
            SyncBoardActionKind::ClosePanel(a) => self.exec_close_panel(&a),
            SyncBoardActionKind::RenamePanel(a) => self.exec_rename_panel(&a),
            SyncBoardActionKind::MovePanel(a) => self.exec_move_panel(&a),
            SyncBoardActionKind::CloseWorkspace(a) => self.exec_close_workspace(&a),
            SyncBoardActionKind::RenameWorkspace(a) => self.exec_rename_workspace(&a),
            SyncBoardActionKind::MoveWorkspace(a) => self.exec_move_workspace(&a),
            SyncBoardActionKind::OpenMachinePanel(a) => self.exec_open_machine_panel(ctx, &a),
            SyncBoardActionKind::FitPanel(a) => self.exec_fit_panel(device_id, &a, Instant::now()),
            SyncBoardActionKind::ArrangeWorkspace(a) => self.exec_arrange_workspace(&a),
            SyncBoardActionKind::SetAgentModel(_) => (
                SyncInputOutcome::Refused,
                "a model change runs from the home action queue".into(),
            ),
            SyncBoardActionKind::SetBrowserEngine(a) => self.exec_set_browser_engine(&a),
            SyncBoardActionKind::RestartPanel(a) => self.exec_restart_panel(&a),
            SyncBoardActionKind::OpenDesktop(a) => self.exec_open_desktop(ctx, &a),
            SyncBoardActionKind::MessageQueue(a) => self.exec_message_queue(ctx, &a, stop_guard_now(ctx)),
        }
    }

    pub(super) fn resolve_local_home_workspace(&self, local_id: &str) -> Option<WorkspaceId> {
        let ws_id = self.board.workspace_id_by_local_id(local_id)?;
        (!self.sync.is_mirror_workspace(ws_id)).then_some(ws_id)
    }

    pub(in crate::app::sync) fn resolve_local_home_panel(&self, local_id: &str) -> Option<PanelId> {
        let pid = self.board.panel_id_by_local_id(local_id)?;
        self.board.panel(pid).is_some_and(|p| !p.transient).then_some(pid)
    }

    pub(in crate::app) fn send_sync_board_action(&mut self, node_id: &str, action: SyncBoardActionKind) -> bool {
        self.send_sync_board_action_seq(node_id, action).is_some()
    }

    pub(in crate::app) fn send_sync_board_action_seq(
        &mut self,
        node_id: &str,
        action: SyncBoardActionKind,
    ) -> Option<u64> {
        let sub = self.sync.pub_sub.1.as_ref()?;
        match sub.send_board_action(node_id, SyncBoardAction { action: Some(action) }) {
            Ok(seq) => Some(seq),
            Err(error) => {
                self.sync.notice = Some((format!("Sync action rejected: {error}"), Instant::now() + NOTICE_TTL));
                None
            }
        }
    }
}
