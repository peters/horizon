//! Sync v2 local board catalog planning, fingerprinting, and publication.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use horizon_core::sync::{SyncMachineSummary, SyncNodeCatalog, SyncPanelRegistration, SyncWorkspaceSummary};
use horizon_core::{Board, Config, Panel, PanelId, WORKSPACE_COLORS, Workspace, WorkspaceId};

use crate::app::HorizonApp;

fn f32_hash_bits(val: f32) -> u32 {
    if !val.is_finite() || val == 0.0 {
        0
    } else {
        val.to_bits()
    }
}

struct PlannedWorkspace {
    id: WorkspaceId,
    sort_order: u32,
    panels: Vec<(PanelId, u32)>,
}

fn ordered_publishable_panels<'a>(
    ws: &Workspace,
    board: &'a Board,
    by_id: &HashMap<PanelId, &'a Panel>,
) -> Vec<&'a Panel> {
    let mut seen = HashSet::with_capacity(ws.panels.len());
    let mut out = Vec::with_capacity(ws.panels.len());
    for pid in &ws.panels {
        if let Some(&panel) = by_id.get(pid)
            && panel.workspace_id == ws.id
            && seen.insert(*pid)
        {
            out.push(panel);
        }
    }
    for panel in board
        .panels
        .iter()
        .filter(|p| !p.transient && p.visible && p.workspace_id == ws.id && seen.insert(p.id))
    {
        out.push(panel);
    }
    out
}

impl HorizonApp {
    fn plan_sync_catalog(&self, machines: &[SyncMachineSummary]) -> (u64, Vec<PlannedWorkspace>) {
        let b = &self.board;
        let panel_by_id: HashMap<PanelId, &Panel> = b
            .panels
            .iter()
            .filter(|p| !p.transient && p.visible)
            .map(|p| (p.id, p))
            .collect();

        let mut planned = Vec::with_capacity(b.workspaces.len());
        let mut h = DefaultHasher::new();
        self.attention.version().hash(&mut h);
        self.machine_watch.snapshot.version.hash(&mut h);
        for mc in machines {
            (
                &mc.name,
                &mc.provider,
                &mc.size,
                &mc.place,
                &mc.price_per_hour,
                &mc.folder,
                &mc.status,
            )
                .hash(&mut h);
            for sess in &mc.sessions {
                (&sess.session, sess.attention, sess.agent_kind).hash(&mut h);
            }
        }

        for ws in &b.workspaces {
            let ws_panels = ordered_publishable_panels(ws, b, &panel_by_id);
            if ws.transient && ws_panels.is_empty() {
                continue;
            }
            let ws_sort = u32::try_from(planned.len()).unwrap_or(u32::MAX);
            (
                ws_sort,
                ws.id.0,
                &ws.local_id,
                &ws.name,
                &ws.cwd,
                ws.color_idx,
                f32_hash_bits(ws.position[0]),
                f32_hash_bits(ws.position[1]),
            )
                .hash(&mut h);

            let mut panel_slots = Vec::with_capacity(ws_panels.len());
            for (idx, p) in ws_panels.into_iter().enumerate() {
                let p_sort = u32::try_from(idx).unwrap_or(u32::MAX);
                let title = p.display_title();
                (
                    p_sort,
                    p.id.0,
                    &p.local_id,
                    p.workspace_id.0,
                    p.kind,
                    title.as_ref(),
                    p.child_exited(),
                    f32_hash_bits(p.layout.position[0]),
                    f32_hash_bits(p.layout.position[1]),
                    f32_hash_bits(p.layout.size[0]),
                    f32_hash_bits(p.layout.size[1]),
                )
                    .hash(&mut h);
                (p.is_starting(), p.launched_at_millis).hash(&mut h);
                let (att, since_ms) = self.panel_attention_and_since(p);
                let cause = self.attention.board().needs_you_cause(&p.local_id);
                (std::mem::discriminant(&att), since_ms, cause).hash(&mut h);
                if let Some(br) = p.browser() {
                    (
                        br.display_url(),
                        br.title.as_str(),
                        br.loading,
                        br.remote_host_target(),
                        br.remote_host_profile(),
                    )
                        .hash(&mut h);
                }
                panel_slots.push((p.id, p_sort));
            }
            planned.push(PlannedWorkspace {
                id: ws.id,
                sort_order: ws_sort,
                panels: panel_slots,
            });
        }
        (h.finish(), planned)
    }

    pub(in crate::app) fn next_sync_catalog(&mut self) -> Option<SyncNodeCatalog> {
        let machines = self.collect_sync_machines();
        let (fp, planned) = self.plan_sync_catalog(&machines);
        if self.sync.cursors.1 == Some(fp) {
            return None;
        }
        self.sync.cursors.1 = Some(fp);

        let mut workspaces = Vec::with_capacity(planned.len());
        let mut ws_local_ids = HashMap::with_capacity(planned.len());
        let mut att_by_id = HashMap::new();
        for plan in &planned {
            if let Some(ws) = self.board.workspace(plan.id) {
                let mut s = SyncWorkspaceSummary::default();
                (s.workspace_id, s.name) = (ws.local_id.clone(), ws.name.clone());
                s.cwd = ws.cwd.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
                s.color_idx = u32::try_from(ws.color_idx % WORKSPACE_COLORS.len()).unwrap_or(0);
                (s.position_x, s.position_y) = (ws.position[0], ws.position[1]);
                s.sort_order = plan.sort_order;
                ws_local_ids.insert(ws.id, ws.local_id.clone());
                workspaces.push(s);
            }
            for &(pid, _) in &plan.panels {
                if let Some(panel) = self.board.panel(pid) {
                    let (att, since_ms) = self.panel_attention_and_since(panel);
                    let cause = self.attention.board().needs_you_cause(&panel.local_id);
                    att_by_id.insert(pid, (att, since_ms, cause));
                }
            }
        }

        let panel_idx_map: HashMap<PanelId, usize> = self
            .board
            .panels
            .iter()
            .enumerate()
            .map(|(idx, panel)| (panel.id, idx))
            .collect();
        let total_panels: usize = planned.iter().map(|w| w.panels.len()).sum();
        let mut panels = Vec::with_capacity(total_panels);

        for plan in planned {
            let ws_id = ws_local_ids.get(&plan.id).map_or("default", String::as_str);
            for (pid, sort_order) in plan.panels {
                let Some(&idx) = panel_idx_map.get(&pid) else { continue };
                let p = &mut self.board.panels[idx];
                let title = p.display_title().into_owned();
                let (att, since_ms, cause) =
                    att_by_id
                        .get(&pid)
                        .copied()
                        .unwrap_or((horizon_core::Attention::Idle, 0, None));
                let exited = p.child_exited();
                let att_ms = u64::try_from(since_ms.max(0)).unwrap_or(0);
                let layout = p.layout;
                let mut reg = if let Some(br) = p.browser_mut() {
                    let meta = br.sync_browser_meta();
                    let handle = br.sync_handle();
                    SyncPanelRegistration::new_browser(&p.local_id, ws_id, &title, meta, handle)
                } else {
                    let kind = Config::to_sync_panel_kind(p.kind);
                    let th = p.terminal().map(horizon_core::Terminal::sync_handle);
                    let mut reg = SyncPanelRegistration::new(&p.local_id, ws_id, &title, kind, th);
                    if let Some(term) = p.terminal() {
                        reg.summary.rows = u32::from(term.rows());
                        reg.summary.cols = u32::from(term.cols());
                        reg.summary.scrollback_limit = u32::try_from(term.scrollback_limit()).unwrap_or(u32::MAX);
                        reg.summary.history_lines = term.history_size() as u64;
                    }
                    reg
                };
                reg.summary.attention = Config::to_sync_attention(exited, att) as i32;
                reg.summary.attention_updated_at_ms = att_ms;
                if !exited && att == horizon_core::Attention::NeedsYou && p.terminal().is_some() {
                    reg.active_prompt = Some(Config::sync_active_prompt_for_attention(&p.local_id, att_ms, cause));
                }
                reg.summary.sort_order = sort_order;
                (reg.summary.position_x, reg.summary.position_y) = (layout.position[0], layout.position[1]);
                (reg.summary.width, reg.summary.height) = (layout.size[0], layout.size[1]);
                panels.push(reg);
            }
        }

        Some(SyncNodeCatalog {
            workspaces,
            panels,
            machines,
        })
    }
}

impl super::SyncController {
    /// Forces the next sync tick to republish the node catalog (for example
    /// after an async panel start or restart swaps in a new `Terminal` handle).
    pub(in crate::app) fn invalidate_catalog(&mut self) {
        self.cursors.1 = None;
    }
}
