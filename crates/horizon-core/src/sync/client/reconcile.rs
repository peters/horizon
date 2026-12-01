use std::collections::{HashMap, HashSet};
use std::sync::{Arc, mpsc};

use horizon_sync_protocol::{MAX_LABEL_CHARS, SyncAttention, SyncPanelSummary, SyncWorkspace, sanitize_label};

use super::{DecodedBrowserFrame, LocalTerminalRelay, SyncClient};
use crate::board::{Board, WorkspaceLayout};
use crate::browser::{BrowserPanelState, BrowserStatus};
use crate::panel::{Panel, PanelContent, PanelId, PanelKind, PanelOptions};
use crate::sync::browser_bridge::{register_synced_browser, unregister_synced_browser};
use crate::sync::{SyncTickOutcome, from_sync_panel_kind};
use crate::terminal::{PreparedSyncedGrid, Terminal};
use crate::workspace::WorkspaceId;

impl SyncClient {
    pub(super) fn reconcile_board_structure(
        &mut self,
        board: &mut Board,
        initial_grids: &HashMap<String, PreparedSyncedGrid>,
        swapped_grids: &mut HashMap<String, PreparedSyncedGrid>,
        initial_browsers: &HashMap<String, DecodedBrowserFrame>,
        outcome: &mut SyncTickOutcome,
    ) {
        let was_empty = board.workspaces.is_empty();
        self.prune_stale_board_items(board, outcome);

        let mut host_active_ws = None;
        let workspaces_snapshot = self.workspaces.clone();
        for (ws_index, sync_ws) in workspaces_snapshot.iter().enumerate() {
            let ws_id = Self::upsert_workspace(board, ws_index, sync_ws, outcome);
            if sync_ws.active {
                host_active_ws = Some(ws_id);
            }
            let has_explicit_positions = sync_ws.panels.iter().any(|p| vec2_nonzero(p.position));
            for sync_panel in &sync_ws.panels {
                self.upsert_panel(
                    board,
                    ws_id,
                    sync_panel,
                    initial_grids,
                    swapped_grids,
                    initial_browsers,
                    outcome,
                );
            }
            if !has_explicit_positions && !sync_ws.panels.is_empty() {
                board.arrange_workspace(ws_id, WorkspaceLayout::Grid);
            }
        }

        if was_empty || board.active_workspace.is_none() {
            board.active_workspace = host_active_ws.or_else(|| board.workspaces.first().map(|w| w.id));
            outcome.fit_workspace = board.active_workspace;
        }
    }

    fn prune_stale_board_items(&mut self, board: &mut Board, outcome: &mut SyncTickOutcome) {
        let desired_ws_ids: HashSet<&str> = self.workspaces.iter().map(|w| w.id.as_str()).collect();
        let desired_panel_ids: HashSet<&str> = self
            .workspaces
            .iter()
            .flat_map(|w| w.panels.iter().map(|p| p.id.as_str()))
            .collect();

        let stale_panels: Vec<PanelId> = board
            .panels
            .iter()
            .filter(|p| !desired_panel_ids.contains(p.local_id.as_str()))
            .map(|p| p.id)
            .collect();
        for pid in stale_panels {
            if let Some(p) = board.panel(pid) {
                unregister_synced_browser(&p.local_id);
            }
            let _ = board.close_panel_returning_teardown(pid);
            outcome.layout_changed = true;
        }
        self.terminal_inputs
            .retain(|r| desired_panel_ids.contains(r.panel_local_id.as_str()));

        let stale_ws: Vec<WorkspaceId> = board
            .workspaces
            .iter()
            .filter(|w| !desired_ws_ids.contains(w.local_id.as_str()))
            .map(|w| w.id)
            .collect();
        for ws_id in stale_ws {
            board.remove_workspace(ws_id);
            outcome.layout_changed = true;
        }
    }

    fn upsert_workspace(
        board: &mut Board,
        ws_index: usize,
        sync_ws: &SyncWorkspace,
        outcome: &mut SyncTickOutcome,
    ) -> WorkspaceId {
        let parsed_layout = parse_workspace_layout(sync_ws.layout.as_deref());
        let clean_name = sanitize_label(&sync_ws.name, MAX_LABEL_CHARS);
        let ws_name = if clean_name.is_empty() {
            "Workspace"
        } else {
            &clean_name
        };
        let fallback_x = f32::from(u16::try_from(ws_index).unwrap_or(u16::MAX)) * 1800.0;
        let resolved_pos = if vec2_nonzero(sync_ws.position) || ws_index == 0 {
            sync_ws.position
        } else {
            [fallback_x, 0.0]
        };

        if let Some(existing) = board.workspace_id_by_local_id(&sync_ws.id) {
            if let Some(ws) = board.workspace_mut(existing) {
                ws_name.clone_into(&mut ws.name);
                ws.color_idx = sync_ws.color_idx;
                if vec2_differs(ws.position, resolved_pos) {
                    ws.position = resolved_pos;
                    outcome.layout_changed = true;
                }
                ws.layout = parsed_layout;
            }
            return existing;
        }
        let created = board.create_workspace(ws_name);
        if let Some(ws) = board.workspace_mut(created) {
            ws.local_id.clone_from(&sync_ws.id);
            ws.color_idx = sync_ws.color_idx;
            ws.position = resolved_pos;
            ws.layout = parsed_layout;
        }
        outcome.layout_changed = true;
        created
    }

    #[allow(clippy::too_many_arguments)]
    fn upsert_panel(
        &mut self,
        board: &mut Board,
        ws_id: WorkspaceId,
        sync_panel: &SyncPanelSummary,
        initial_grids: &HashMap<String, PreparedSyncedGrid>,
        swapped_grids: &mut HashMap<String, PreparedSyncedGrid>,
        initial_browsers: &HashMap<String, DecodedBrowserFrame>,
        outcome: &mut SyncTickOutcome,
    ) {
        let resolved_size = [
            sync_panel.size[0].clamp(320.0, 8192.0),
            sync_panel.size[1].clamp(220.0, 8192.0),
        ];
        let clean_name = sanitize_label(&sync_panel.name, MAX_LABEL_CHARS);
        let clean_title = sanitize_label(&sync_panel.title, MAX_LABEL_CHARS);
        let panel_name = if clean_name.is_empty() { "Panel" } else { &clean_name };
        let exited = sync_panel.attention == SyncAttention::Exited;

        if let Some(existing) = board.panels.iter_mut().find(|p| p.local_id == sync_panel.id) {
            panel_name.clone_into(&mut existing.title);
            clean_title.clone_into(&mut existing.terminal_title);
            if vec2_nonzero(sync_panel.position) && vec2_differs(existing.layout.position, sync_panel.position) {
                existing.layout.position = sync_panel.position;
                outcome.layout_changed = true;
            }
            if vec2_differs(existing.layout.size, resolved_size) {
                existing.layout.size = resolved_size;
                outcome.layout_changed = true;
            }
            if let Some(term) = existing.terminal_mut() {
                term.set_synced_exited(exited);
            }
            if let Some(browser) = existing.browser_mut() {
                if let Some(url) = &sync_panel.browser_url {
                    browser.url = Some(url.clone());
                }
                browser.loading = sync_panel.browser_loading;
                browser.handoff_reason.clone_from(&sync_panel.handoff_reason);
            }
            return;
        }

        let kind = from_sync_panel_kind(sync_panel.kind);
        let created_res = if kind == PanelKind::Browser {
            self.spawn_synced_browser_panel(
                board,
                ws_id,
                sync_panel,
                panel_name,
                &clean_title,
                resolved_size,
                initial_browsers,
            )
        } else {
            swapped_grids.remove(&sync_panel.id);
            self.spawn_synced_terminal_panel(
                board,
                ws_id,
                kind,
                sync_panel,
                panel_name,
                &clean_title,
                resolved_size,
                exited,
                initial_grids,
            )
        };

        if let Ok(pid) = created_res {
            outcome.changed_panels.push(pid);
            outcome.layout_changed = true;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_synced_browser_panel(
        &self,
        board: &mut Board,
        ws_id: WorkspaceId,
        sync_panel: &SyncPanelSummary,
        panel_name: &str,
        clean_title: &str,
        resolved_size: [f32; 2],
        initial_browsers: &HashMap<String, DecodedBrowserFrame>,
    ) -> crate::error::Result<PanelId> {
        let mut browser = BrowserPanelState::inert();
        browser.panel_local_id.clone_from(&sync_panel.id);
        browser.status = BrowserStatus::Ready;
        browser.url.clone_from(&sync_panel.browser_url);
        clean_title.clone_into(&mut browser.title);
        browser.loading = sync_panel.browser_loading;
        browser.handoff_reason.clone_from(&sync_panel.handoff_reason);
        register_synced_browser(
            &sync_panel.id,
            self.browser_action_tx.clone(),
            Arc::clone(&self.writable),
        );
        if let Some(frame) = initial_browsers.get(&sync_panel.id) {
            let _ = browser
                .frame_slot
                .store_rgb(frame.width, frame.height, frame.rgb.clone());
        }
        let panel_pos = sync_panel.position;
        board.create_panel_with(PanelOptions::default(), ws_id, |id, workspace, _| {
            let mut p = Panel::from_content(
                id,
                workspace,
                PanelKind::Browser,
                PanelContent::Browser(Box::new(browser)),
            );
            p.local_id.clone_from(&sync_panel.id);
            panel_name.clone_into(&mut p.title);
            clean_title.clone_into(&mut p.terminal_title);
            p.layout.position = panel_pos;
            p.layout.size = resolved_size;
            Ok(p)
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_synced_terminal_panel(
        &mut self,
        board: &mut Board,
        ws_id: WorkspaceId,
        kind: PanelKind,
        sync_panel: &SyncPanelSummary,
        panel_name: &str,
        clean_title: &str,
        resolved_size: [f32; 2],
        exited: bool,
        initial_grids: &HashMap<String, PreparedSyncedGrid>,
    ) -> crate::error::Result<PanelId> {
        let (in_tx, in_rx) = mpsc::sync_channel::<Vec<u8>>(64);
        let grid = initial_grids.get(&sync_panel.id).cloned().unwrap_or_else(|| {
            PreparedSyncedGrid::build_from_sanitized(sync_panel.rows.max(24), sync_panel.cols.max(80), &[])
        });
        let term = Terminal::from_prepared_synced_grid(grid, exited, in_tx, Arc::clone(&self.writable));
        self.terminal_inputs.push(LocalTerminalRelay {
            panel_local_id: sync_panel.id.clone(),
            rx: in_rx,
        });
        let panel_pos = sync_panel.position;
        board.create_panel_with(PanelOptions::default(), ws_id, |id, workspace, _| {
            let mut p = Panel::from_content(id, workspace, kind, PanelContent::Terminal(term));
            p.local_id.clone_from(&sync_panel.id);
            panel_name.clone_into(&mut p.title);
            clean_title.clone_into(&mut p.terminal_title);
            p.layout.position = panel_pos;
            p.layout.size = resolved_size;
            Ok(p)
        })
    }
}

fn vec2_nonzero(v: [f32; 2]) -> bool {
    v[0].abs() > f32::EPSILON || v[1].abs() > f32::EPSILON
}

fn vec2_differs(a: [f32; 2], b: [f32; 2]) -> bool {
    (a[0] - b[0]).abs() > 0.5 || (a[1] - b[1]).abs() > 0.5
}

fn parse_workspace_layout(raw: Option<&str>) -> Option<WorkspaceLayout> {
    match raw {
        Some("Rows" | "rows") => Some(WorkspaceLayout::Rows),
        Some("Columns" | "columns") => Some(WorkspaceLayout::Columns),
        Some("Grid" | "grid") => Some(WorkspaceLayout::Grid),
        _ => None,
    }
}
