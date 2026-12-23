//! Fit-to-This-Device home resize leases (`SYNC-20`) and away-side toggle/release control.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use egui::{Context, Vec2};
use horizon_core::sync::{
    SyncBoardAction, SyncBoardActionKind, SyncDeviceRole, SyncFitPanelAction, SyncInputOutcome, SyncInputRecord,
    SyncSubscriber,
};
use horizon_core::{Board, Panel, PanelId};

use super::super::NOTICE_TTL;
use crate::app::HorizonApp;
use crate::app::panels::{PanelBodyInsets, panel_body_size_for_panel_size};
use crate::terminal_widget::viewport_for_available_space;

/// Duration after which an unrefreshed Fit-to-This-Device lease automatically restores
/// the home terminal's original grid dimensions.
pub(in crate::app::sync) const FIT_LEASE_TTL: Duration = Duration::from_secs(300);

/// Interval at which the away device renews an active Fit-to-This-Device lease so it
/// stays alive well before [`FIT_LEASE_TTL`] expires on the home workstation.
pub(in crate::app::sync) const FIT_LEASE_RENEW_INTERVAL: Duration = Duration::from_secs(60);

const DEFAULT_CELL_W: u16 = 8;
const DEFAULT_CELL_H: u16 = 17;

#[derive(Clone, Debug)]
pub(in crate::app::sync) struct HomeFitLease {
    pub original_rows: u16,
    pub original_cols: u16,
    pub leased_by_device_id: String,
    pub leased_at: Instant,
}

#[derive(Clone, Debug)]
pub(in crate::app::sync) struct AwayFitLease {
    pub node_id: String,
    pub remote_panel_id: String,
    pub rows: u16,
    pub cols: u16,
    pub last_refreshed_at: Instant,
    pub last_input_seq: u64,
}

#[cfg(test)]
impl crate::app::sync::SyncController {
    /// Keep the rows and columns of a terminal, as a remote fit does.
    pub(in crate::app) fn test_keep_terminal_size(&mut self, panel_id: PanelId, rows: u16, cols: u16) {
        self.home_fit_leases.insert(
            panel_id,
            HomeFitLease {
                original_rows: rows,
                original_cols: cols,
                leased_by_device_id: "test".into(),
                leased_at: Instant::now(),
            },
        );
    }
}

impl HorizonApp {
    pub(super) fn expire_home_fit_leases(&mut self, now: Instant) -> bool {
        let expired: Vec<PanelId> = self
            .sync
            .home_fit_leases
            .iter()
            .filter_map(|(&pid, lease)| {
                let gone = self.board.panel(pid).is_none();
                let timed_out = now.saturating_duration_since(lease.leased_at) >= FIT_LEASE_TTL;
                (gone || timed_out).then_some(pid)
            })
            .collect();
        let mut changed = false;
        for pid in expired {
            if let Some(lease) = self.sync.home_fit_leases.remove(&pid) {
                tracing::debug!(
                    panel_id = pid.0,
                    leased_by = %lease.leased_by_device_id,
                    original_rows = lease.original_rows,
                    original_cols = lease.original_cols,
                    "expired remote fit lease"
                );
                restore_terminal_dimensions(&mut self.board, pid, lease.original_rows, lease.original_cols);
                changed = true;
            }
        }
        changed
    }

    pub(super) fn exec_fit_panel(
        &mut self,
        device_id: &str,
        a: &SyncFitPanelAction,
        now: Instant,
    ) -> (SyncInputOutcome, String) {
        let Some(pid) = self.resolve_local_home_panel(&a.panel_id) else {
            return (SyncInputOutcome::TargetMissing, "panel not found".into());
        };
        let Some((cur_rows, cur_cols)) = self
            .board
            .panel(pid)
            .and_then(Panel::terminal)
            .map(|t| (t.rows(), t.cols()))
        else {
            return (SyncInputOutcome::TargetMissing, "panel is not a terminal".into());
        };
        if a.release {
            if self
                .sync
                .home_fit_leases
                .get(&pid)
                .is_some_and(|lease| lease.leased_by_device_id == device_id)
                && let Some(lease) = self.sync.home_fit_leases.remove(&pid)
            {
                tracing::debug!(
                    panel_id = pid.0,
                    leased_by = %lease.leased_by_device_id,
                    released_by = %device_id,
                    "released remote fit lease"
                );
                restore_terminal_dimensions(&mut self.board, pid, lease.original_rows, lease.original_cols);
            }
            return (SyncInputOutcome::Delivered, String::new());
        }
        let target_rows = u16::try_from(a.rows).unwrap_or(u16::MAX).max(1);
        let target_cols = u16::try_from(a.cols).unwrap_or(u16::MAX).max(2);
        let (original_rows, original_cols) = match self.sync.home_fit_leases.get(&pid) {
            Some(existing) if existing.leased_by_device_id != device_id => {
                if now.saturating_duration_since(existing.leased_at) < FIT_LEASE_TTL {
                    return (SyncInputOutcome::TargetMissing, "fitted by another device".into());
                }
                (existing.original_rows, existing.original_cols)
            }
            Some(existing) => (existing.original_rows, existing.original_cols),
            None => (cur_rows, cur_cols),
        };
        self.sync.home_fit_leases.insert(
            pid,
            HomeFitLease {
                original_rows,
                original_cols,
                leased_by_device_id: device_id.to_string(),
                leased_at: now,
            },
        );
        restore_terminal_dimensions(&mut self.board, pid, target_rows, target_cols);
        (SyncInputOutcome::Delivered, String::new())
    }

    /// Toggle Fit-to-This-Device on a terminal mirror panel (`SYNC-20`).
    pub(in crate::app) fn toggle_sync_panel_fit(&mut self, ctx: &Context, panel_id: PanelId) -> bool {
        if self.sync.away_fitted_panels.contains_key(&panel_id) {
            return self.release_sync_panel_fit(panel_id);
        }
        if self.template_config.sync.device_role() != SyncDeviceRole::Full {
            self.sync.notice = Some((
                "Fit to this device requires Full access role".into(),
                Instant::now() + NOTICE_TTL,
            ));
            return false;
        }
        let Some((node_id, remote_panel_id)) = self.sync.remote_panel_key(panel_id) else {
            return false;
        };
        let Some((panel_size, has_row2, insets)) =
            self.board.panel(panel_id).filter(|p| p.terminal().is_some()).map(|p| {
                (
                    Vec2::new(p.layout.size[0], p.layout.size[1]),
                    self.panel_has_row2(p),
                    self.panel_body_insets(p),
                )
            })
        else {
            return false;
        };
        let body_size = panel_body_size_for_panel_size(panel_size, has_row2, insets, 1.0);
        let viewport = viewport_for_available_space(ctx, body_size);
        let rows = viewport.rows.max(1);
        let cols = viewport.cols.max(2);
        let Some(input_seq) = self.send_sync_board_action_seq(
            &node_id,
            SyncBoardActionKind::FitPanel(SyncFitPanelAction {
                panel_id: remote_panel_id.clone(),
                rows: u32::from(rows),
                cols: u32::from(cols),
                release: false,
            }),
        ) else {
            return false;
        };
        self.sync.away_fitted_panels.insert(
            panel_id,
            AwayFitLease {
                node_id,
                remote_panel_id,
                rows,
                cols,
                last_refreshed_at: Instant::now(),
                last_input_seq: input_seq,
            },
        );
        true
    }

    /// Renew an active Fit-to-This-Device lease when a mirror panel's chrome insets
    /// (Goal line or prompt bar) change the terminal body height.
    pub(in crate::app) fn sync_away_fit_lease_for_insets(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        panel_size: Vec2,
        insets: PanelBodyInsets,
    ) {
        if !self.sync.is_away_panel_fitted(panel_id) {
            return;
        }
        let has_row2 = self
            .board
            .panel(panel_id)
            .is_some_and(|panel| self.panel_has_row2(panel));
        let body_size = panel_body_size_for_panel_size(panel_size, has_row2, insets, 1.0);
        let viewport = viewport_for_available_space(ctx, body_size);
        self.update_sync_panel_fit_if_active(panel_id, viewport.rows, viewport.cols);
    }

    /// Re-send updated dimensions when an already-fitted mirror panel is resized on the away device.
    pub(in crate::app) fn update_sync_panel_fit_if_active(&mut self, panel_id: PanelId, rows: u16, cols: u16) {
        let rows = rows.max(1);
        let cols = cols.max(2);
        let Some(prev) = self.sync.away_fitted_panels.get(&panel_id).cloned() else {
            return;
        };
        if prev.rows == rows && prev.cols == cols {
            return;
        }
        if let Some(input_seq) = self.send_sync_board_action_seq(
            &prev.node_id,
            SyncBoardActionKind::FitPanel(SyncFitPanelAction {
                panel_id: prev.remote_panel_id.clone(),
                rows: u32::from(rows),
                cols: u32::from(cols),
                release: false,
            }),
        ) {
            self.sync.away_fitted_panels.insert(
                panel_id,
                AwayFitLease {
                    node_id: prev.node_id,
                    remote_panel_id: prev.remote_panel_id,
                    rows,
                    cols,
                    last_refreshed_at: Instant::now(),
                    last_input_seq: input_seq,
                },
            );
        }
    }

    /// Clear any local **Fitted** state whose latest `FitPanel` command received a non-`Delivered`
    /// terminal status (such as `TargetMissing` when another device holds the lease).
    pub(in crate::app::sync) fn reconcile_away_fit_outcomes(&mut self, recs: &[SyncInputRecord]) -> bool {
        if self.sync.away_fitted_panels.is_empty() {
            return false;
        }
        let before = self.sync.away_fitted_panels.len();
        self.sync.away_fitted_panels.retain(|_, lease| {
            !recs.iter().any(|rec| {
                rec.input_seq == lease.last_input_seq && rec.outcome.is_some_and(|oc| oc != SyncInputOutcome::Delivered)
            })
        });
        self.sync.away_fitted_panels.len() != before
    }

    /// Renew active away fit leases every [`FIT_LEASE_RENEW_INTERVAL`] and drop any lease
    /// whose subscriber stopped, panel went offline, role is no longer `Full`, or send failed.
    pub(super) fn renew_away_fit_leases(&mut self, now: Instant) -> bool {
        if self.sync.away_fitted_panels.is_empty() {
            return false;
        }
        let due: Vec<(PanelId, AwayFitLease)> = self
            .sync
            .away_fitted_panels
            .iter()
            .filter(|(_, lease)| now.saturating_duration_since(lease.last_refreshed_at) >= FIT_LEASE_RENEW_INTERVAL)
            .map(|(&pid, lease)| (pid, lease.clone()))
            .collect();
        if due.is_empty() {
            return false;
        }
        let role_ok = self.template_config.sync.device_role() == SyncDeviceRole::Full;
        let sub_active = self.sync.pub_sub.1.is_some();
        let mut changed = false;
        for (panel_id, lease) in due {
            let panel_online = self.board.panel(panel_id).is_some()
                && self.sync.origins.get(&panel_id).is_some_and(|(_, _, online)| *online);
            if !role_ok || !sub_active || !panel_online {
                self.sync.away_fitted_panels.remove(&panel_id);
                changed = true;
                continue;
            }
            if let Some(input_seq) = self.send_sync_board_action_seq(
                &lease.node_id,
                SyncBoardActionKind::FitPanel(SyncFitPanelAction {
                    panel_id: lease.remote_panel_id.clone(),
                    rows: u32::from(lease.rows),
                    cols: u32::from(lease.cols),
                    release: false,
                }),
            ) {
                if let Some(active) = self.sync.away_fitted_panels.get_mut(&panel_id) {
                    active.last_refreshed_at = now;
                    active.last_input_seq = input_seq;
                }
            } else {
                self.sync.away_fitted_panels.remove(&panel_id);
                changed = true;
            }
        }
        changed
    }

    pub(in crate::app) fn release_sync_panel_fit(&mut self, panel_id: PanelId) -> bool {
        let Some(lease) = self.sync.away_fitted_panels.remove(&panel_id) else {
            return false;
        };
        self.send_sync_board_action(
            &lease.node_id,
            SyncBoardActionKind::FitPanel(SyncFitPanelAction {
                panel_id: lease.remote_panel_id,
                rows: 0,
                cols: 0,
                release: true,
            }),
        )
    }
}

pub(in crate::app::sync) fn release_away_fit_leases_with_sub(
    sub: Option<&SyncSubscriber>,
    leases: &mut HashMap<PanelId, AwayFitLease>,
) {
    let entries: Vec<_> = leases.drain().collect();
    let Some(sub) = sub else { return };
    for (_, lease) in entries {
        let _ = sub.send_board_action(
            &lease.node_id,
            SyncBoardAction {
                action: Some(SyncBoardActionKind::FitPanel(SyncFitPanelAction {
                    panel_id: lease.remote_panel_id,
                    rows: 0,
                    cols: 0,
                    release: true,
                })),
            },
        );
    }
}

fn restore_terminal_dimensions(board: &mut Board, pid: PanelId, rows: u16, cols: u16) {
    if let Some(panel) = board.panel_mut(pid) {
        panel.resize_immediately(rows.max(1), cols.max(2), DEFAULT_CELL_W, DEFAULT_CELL_H);
    }
}
