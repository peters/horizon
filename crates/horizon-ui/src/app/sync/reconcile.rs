//! Sync v2 remote board, workspace, and panel mirror reconciliation.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use horizon_core::browser::BrowserPanelState;
use horizon_core::sync::{SyncBoardSummary, SyncPanelSummary, SyncWorkspaceSummary};
use horizon_core::{
    Board, Config, DEFAULT_PANEL_SIZE, DevicePanelState, OutputWake, PANEL_SCROLLBACK_LIMIT, Panel, PanelContent,
    PanelId, PanelKind, SyncPlaceholderState, WORKSPACE_COLORS, WorkspaceId, WorkspaceLayout,
};

use super::geometry_hold::PanelGeometry;
use super::{PanelKey, SYNC_PANEL_ID_BASE, SyncController};

fn vec2_close(left: [f32; 2], right: [f32; 2]) -> bool {
    (left[0] - right[0]).abs() <= f32::EPSILON && (left[1] - right[1]).abs() <= f32::EPSILON
}

fn has_explicit_panel_layout(ps: &SyncPanelSummary) -> bool {
    ps.position_x.is_finite()
        && ps.position_y.is_finite()
        && ps.width.is_finite()
        && ps.height.is_finite()
        && ps.width > 0.0
        && ps.height > 0.0
}

fn node_display_and_online<'a>(sum: &'a SyncBoardSummary, node_id: &'a str) -> (&'a str, bool) {
    let node = sum.nodes.iter().find(|n| n.node_id == node_id);
    let raw_dev = node.map_or("", |n| n.display_name.trim());
    let dev = if raw_dev.is_empty() { node_id } else { raw_dev };
    (dev, node.is_some_and(|n| n.online))
}

fn remote_workspace_display_name(raw_name: &str, dev: &str) -> String {
    let trimmed = raw_name.trim();
    if trimmed.is_empty() { dev.into() } else { trimmed.into() }
}

fn remove_workspace_force(board: &mut Board, id: WorkspaceId) {
    if !board.remove_empty_workspace(id) {
        board.workspaces.retain(|w| w.id != id);
        if board.active_workspace == Some(id) {
            board.active_workspace = board.workspaces.first().map(|w| w.id);
        }
    }
}

pub(super) fn prune_all_remote_workspaces(
    ws_map: &mut HashMap<PanelKey, WorkspaceId>,
    ws_owners: &mut HashMap<WorkspaceId, PanelKey>,
    board: &mut Board,
) -> bool {
    let mut changed = false;
    ws_map.retain(|_, &mut id| {
        ws_owners.remove(&id);
        if !board.workspace_holds_nothing(id) {
            if let Some(ws) = board.workspace_mut(id) {
                ws.transient = false;
            }
            return false;
        }
        remove_workspace_force(board, id);
        changed = true;
        false
    });
    ws_owners.clear();
    changed
}

fn prune_stale_remote_workspaces(
    ws_map: &mut HashMap<PanelKey, WorkspaceId>,
    ws_owners: &mut HashMap<WorkspaceId, PanelKey>,
    live_ws: &HashSet<PanelKey>,
    board: &mut Board,
) -> bool {
    let mut changed = false;
    ws_map.retain(|key, &mut id| {
        if live_ws.contains(key) {
            if board.workspace(id).is_some() {
                return true;
            }
            ws_owners.remove(&id);
            return false;
        }
        ws_owners.remove(&id);
        if board.workspace_holds_nothing(id) {
            remove_workspace_force(board, id);
            changed = true;
            return false;
        }
        if let Some(ws) = board.workspace_mut(id) {
            ws.transient = false;
            changed = true;
        }
        false
    });
    changed
}

fn reorder_remote_workspaces(board: &mut Board, desired_remote: &[WorkspaceId]) -> bool {
    if desired_remote.is_empty() {
        return false;
    }
    let remote_set: HashSet<WorkspaceId> = desired_remote.iter().copied().collect();
    let target_ids: Vec<WorkspaceId> = board
        .workspaces
        .iter()
        .map(|w| w.id)
        .filter(|id| !remote_set.contains(id))
        .chain(desired_remote.iter().copied())
        .collect();
    let matches_order = board.workspaces.len() == target_ids.len()
        && board
            .workspaces
            .iter()
            .zip(&target_ids)
            .all(|(ws, target)| ws.id == *target);
    if matches_order {
        return false;
    }
    let mut by_id: HashMap<WorkspaceId, horizon_core::Workspace> =
        board.workspaces.drain(..).map(|w| (w.id, w)).collect();
    for id in target_ids {
        if let Some(ws) = by_id.remove(&id) {
            board.workspaces.push(ws);
        }
    }
    board.workspaces.extend(by_id.into_values());
    true
}

fn reorder_remote_panels(
    board: &mut Board,
    ws_id: WorkspaceId,
    desired_remote: &[PanelId],
    mirror_ids: &HashSet<PanelId>,
) -> bool {
    let Some(ws) = board.workspace_mut(ws_id) else {
        return false;
    };
    let target_ids: Vec<PanelId> = ws
        .panels
        .iter()
        .copied()
        .filter(|id| !mirror_ids.contains(id))
        .chain(desired_remote.iter().copied())
        .collect();
    if ws.panels == target_ids {
        return false;
    }
    ws.panels = target_ids;
    true
}

fn apply_panel_layout(panel: &mut Panel, ps: &SyncPanelSummary, prev_remote_size: Option<[f32; 2]>) -> bool {
    if !has_explicit_panel_layout(ps) {
        return false;
    }
    let (pos, size) = ([ps.position_x, ps.position_y], [ps.width, ps.height]);
    let mut changed = false;
    if !vec2_close(panel.layout.position, pos) {
        panel.move_to(pos);
        changed = true;
    }
    let remote_size_changed = prev_remote_size.is_none_or(|prev| !vec2_close(prev, size));
    if remote_size_changed && !vec2_close(panel.layout.size, size) {
        panel.resize_layout(size);
        changed = true;
    }
    changed
}

fn sorted_remote_workspaces<'a>(sum: &'a SyncBoardSummary, local_nid: &str) -> Vec<&'a SyncWorkspaceSummary> {
    let mut list: Vec<&SyncWorkspaceSummary> = sum.workspaces.iter().filter(|ws| ws.node_id != local_nid).collect();
    list.sort_by(|a, b| {
        (a.node_id.as_str(), a.sort_order, a.workspace_id.as_str()).cmp(&(
            b.node_id.as_str(),
            b.sort_order,
            b.workspace_id.as_str(),
        ))
    });
    list
}

fn sorted_summary_panels(sum: &SyncBoardSummary) -> Vec<&SyncPanelSummary> {
    let mut list: Vec<&SyncPanelSummary> = sum.panels.iter().collect();
    list.sort_by(|a, b| {
        (
            a.node_id.as_str(),
            a.workspace_id.as_str(),
            a.sort_order,
            a.panel_id.as_str(),
        )
            .cmp(&(
                b.node_id.as_str(),
                b.workspace_id.as_str(),
                b.sort_order,
                b.panel_id.as_str(),
            ))
    });
    list
}

/// How reconcile treats the home layout of a mirror panel that already exists.
#[derive(Clone, Copy)]
struct PanelLayoutUpdate {
    prev_remote_size: Option<[f32; 2]>,
    /// The user drags or resizes the panel on this device, or the home has not confirmed it yet.
    keep_local: bool,
}

fn update_existing_panel(
    b: &mut Board,
    pid: PanelId,
    ws_id: WorkspaceId,
    target_name: &str,
    ps: &SyncPanelSummary,
    layout: PanelLayoutUpdate,
) -> bool {
    let mut changed = false;
    let old_ws = b.panel(pid).map(|p| p.workspace_id);
    if old_ws.is_some_and(|prev| prev != ws_id) {
        if let Some(prev) = old_ws
            && let Some(ws) = b.workspace_mut(prev)
        {
            ws.remove_panel(pid);
        }
        if let Some(panel) = b.panel_mut(pid) {
            panel.workspace_id = ws_id;
        }
        if let Some(ws) = b.workspace_mut(ws_id) {
            ws.add_panel(pid);
        }
        changed = true;
    }
    if let Some(panel) = b.panel_mut(pid) {
        if panel.title != target_name {
            let _ = panel.rename(target_name);
            changed = true;
        }
        if !layout.keep_local {
            changed |= apply_panel_layout(panel, ps, layout.prev_remote_size);
        }
    }
    changed
}

impl SyncController {
    pub(in crate::app) fn reconcile(
        &mut self,
        cfg: &Config,
        sum: &SyncBoardSummary,
        b: &mut Board,
        w: &OutputWake,
    ) -> bool {
        if self.pub_sub.1.is_none() {
            return false;
        }
        if !self.dismissed_hydrated
            && let Some(sub) = &self.pub_sub.1
        {
            self.dismissed.extend(sub.dismissed_panels());
            self.dismissed_hydrated = true;
        }
        for ((nid, _), &ws_id) in &self.ws_map {
            if let Some(ws) = b.workspace(ws_id) {
                self.board_mode.record_ws_position(nid, &ws.name, ws.position);
            }
        }
        let mut changed = self.reap_closed(b);
        let (local_nid, _, _) = cfg.sync.effective_identity();
        self.prune_stale_dismissed(sum);
        let prev_store = (!sum.store_id.is_empty())
            .then(|| self.cursors.3.replace(sum.store_id.clone()))
            .flatten();
        if prev_store.is_some_and(|old| old != sum.store_id) {
            self.clear_mirrors(b);
            self.dismissed.clear();
            changed = true;
        }

        let sorted_ws = sorted_remote_workspaces(sum, &local_nid);
        let incoming_ws_keys: HashSet<PanelKey> = sorted_ws
            .iter()
            .map(|rw| (rw.node_id.clone(), rw.workspace_id.clone()))
            .collect();
        let mut live_ws: HashSet<PanelKey> = HashSet::with_capacity(sorted_ws.len());
        let mut desired_ws_ids: Vec<WorkspaceId> = Vec::with_capacity(sorted_ws.len());
        for rw in sorted_ws {
            live_ws.insert((rw.node_id.clone(), rw.workspace_id.clone()));
            let (ws_id, ws_changed) = self.upsert_workspace(sum, rw, &incoming_ws_keys, b);
            desired_ws_ids.push(ws_id);
            changed |= ws_changed;
        }

        let mut live_panels = HashSet::new();
        let mut panels_by_ws: HashMap<WorkspaceId, Vec<PanelId>> = HashMap::new();
        for ps in sorted_summary_panels(sum) {
            let key = (ps.node_id.clone(), ps.panel_id.clone());
            if ps.node_id == local_nid || self.dismissed.contains(&key) {
                continue;
            }
            let ws_key = (ps.node_id.clone(), ps.workspace_id.clone());
            let (ws_id, ws_added) = self.resolve_remote_workspace(sum, ws_key, b, &mut live_ws, &mut desired_ws_ids);
            changed |= ws_added;
            live_panels.insert(key.clone());
            changed |= self.upsert_panel(sum, ps, ws_id, b, w);
            if let Some(&(pid, _, _)) = self.panels.get(&key)
                && b.panel(pid).is_some()
            {
                panels_by_ws.entry(ws_id).or_default().push(pid);
            }
        }

        let mut removed_ids = Vec::new();
        let origins = &mut self.origins;
        let away_fit = &mut self.away_fitted_panels;
        let remote_sizes = &mut self.remote_panel_sizes;
        let sub_opt = self.pub_sub.1.as_ref();
        self.panels.retain(|k, &mut (pid, _, _)| {
            live_panels.contains(k) || {
                if let Some(sub) = sub_opt
                    && let Some(mirror) = b
                        .panel(pid)
                        .and_then(Panel::device)
                        .and_then(DevicePanelState::sync_mirror)
                {
                    sub.unregister_device_mirror(&k.0, &k.1, mirror);
                }
                origins.remove(&pid);
                away_fit.remove(&pid);
                remote_sizes.remove(&pid);
                removed_ids.push(pid);
                b.close_panel(pid);
                changed = true;
                false
            }
        });
        for pid in removed_ids {
            changed |= self.remove_remote_state(pid);
        }
        self.rebuild_owner_links_if_dirty();
        changed |= prune_stale_remote_workspaces(&mut self.ws_map, &mut self.ws_owners, &live_ws, b);
        changed |= reorder_remote_workspaces(b, &desired_ws_ids);

        let mirror_ids: HashSet<PanelId> = self.panels.values().map(|&(pid, _, _)| pid).collect();
        for ws_id in &desired_ws_ids {
            let ordered = panels_by_ws.get(ws_id).map_or(&[][..], Vec::as_slice);
            changed |= reorder_remote_panels(b, *ws_id, ordered, &mirror_ids);
        }
        changed
    }

    fn prune_stale_dismissed(&mut self, sum: &SyncBoardSummary) {
        let nodes_with_panels: HashSet<&str> = sum.panels.iter().map(|p| p.node_id.as_str()).collect();
        let prunable_nodes: HashSet<&str> = sum
            .nodes
            .iter()
            .filter(|n| n.online && nodes_with_panels.contains(n.node_id.as_str()))
            .map(|n| n.node_id.as_str())
            .collect();
        if prunable_nodes.is_empty() {
            return;
        }
        let summary_panels: HashSet<(&str, &str)> = sum
            .panels
            .iter()
            .map(|p| (p.node_id.as_str(), p.panel_id.as_str()))
            .collect();
        self.dismissed.retain(|(nid, pid)| {
            !prunable_nodes.contains(nid.as_str()) || summary_panels.contains(&(nid.as_str(), pid.as_str()))
        });
    }

    fn resolve_remote_workspace(
        &mut self,
        sum: &SyncBoardSummary,
        ws_key: PanelKey,
        b: &mut Board,
        live_ws: &mut HashSet<PanelKey>,
        desired_ws_ids: &mut Vec<WorkspaceId>,
    ) -> (WorkspaceId, bool) {
        if let Some(&id) = self.ws_map.get(&ws_key).filter(|&&id| b.workspace(id).is_some()) {
            return (id, false);
        }
        let (dev, _) = node_display_and_online(sum, &ws_key.0);
        let id = b.create_workspace(dev);
        if let Some(ws) = b.workspace_mut(id) {
            ws.layout = None;
            ws.transient = true;
        }
        live_ws.insert(ws_key.clone());
        self.ws_owners.insert(id, ws_key.clone());
        self.ws_map.insert(ws_key, id);
        desired_ws_ids.push(id);
        (id, true)
    }

    fn upsert_workspace(
        &mut self,
        sum: &SyncBoardSummary,
        rw: &SyncWorkspaceSummary,
        incoming_ws_keys: &HashSet<PanelKey>,
        b: &mut Board,
    ) -> (WorkspaceId, bool) {
        let ws_key = (rw.node_id.clone(), rw.workspace_id.clone());
        let (dev, _) = node_display_and_online(sum, &rw.node_id);
        let target_name = remote_workspace_display_name(&rw.name, dev);
        let target_color = (rw.color_idx as usize) % WORKSPACE_COLORS.len();
        let target_pos =
            (rw.position_x.is_finite() && rw.position_y.is_finite()).then_some([rw.position_x, rw.position_y]);
        let target_layout = Config::from_sync_workspace_layout(rw.layout).flatten();

        if let Some(&id) = self.ws_map.get(&ws_key).filter(|&&id| b.workspace(id).is_some()) {
            let mut changed = false;
            if let Some(ws) = b.workspace_mut(id) {
                if ws.name != target_name {
                    ws.name = target_name;
                    changed = true;
                }
                if ws.color_idx != target_color {
                    ws.color_idx = target_color;
                    changed = true;
                }
                if let Some(pos) = target_pos
                    && !vec2_close(ws.position, pos)
                {
                    ws.position = pos;
                    changed = true;
                }
                if ws.layout != target_layout {
                    ws.layout = target_layout;
                    changed = true;
                }
            }
            return (id, changed);
        }

        // Rebind a retiring same-node mirror workspace with the same name so home
        // restarts with fresh workspace UUIDs preserve WorkspaceId and camera focus.
        let retiring_match = self
            .ws_map
            .iter()
            .find(|(old_key, ws_id)| {
                old_key.0 == rw.node_id
                    && !incoming_ws_keys.contains(*old_key)
                    && b.workspace(**ws_id).is_some_and(|ws| ws.name == target_name)
            })
            .map(|(old_key, &ws_id)| (old_key.clone(), ws_id));
        if let Some((old_key, id)) = retiring_match {
            self.ws_map.remove(&old_key);
            self.ws_owners.insert(id, ws_key.clone());
            self.ws_map.insert(ws_key, id);
            if let Some(ws) = b.workspace_mut(id) {
                ws.color_idx = target_color;
                if let Some(pos) = target_pos {
                    ws.position = pos;
                }
                ws.layout = target_layout;
                ws.transient = true;
            }
            return (id, true);
        }

        let create_pos = target_pos.or_else(|| self.board_mode.remembered_ws_position(&rw.node_id, &target_name));
        let id = match create_pos {
            Some(pos) => b.create_workspace_at(&target_name, pos),
            None => b.create_workspace(&target_name),
        };
        if let Some(ws) = b.workspace_mut(id) {
            ws.color_idx = target_color;
            ws.layout = target_layout;
            ws.transient = true;
        }
        self.ws_owners.insert(id, ws_key.clone());
        self.ws_map.insert(ws_key, id);
        (id, true)
    }

    fn upsert_panel(
        &mut self,
        sum: &SyncBoardSummary,
        ps: &SyncPanelSummary,
        ws_id: WorkspaceId,
        b: &mut Board,
        w: &OutputWake,
    ) -> bool {
        let key = (ps.node_id.clone(), ps.panel_id.clone());
        let (dev, on) = node_display_and_online(sum, &ps.node_id);
        let badge = (ps.node_id.clone(), Config::sync_origin_chip_label(dev, on), on);
        let kind = Config::from_sync_panel_kind(ps.kind);
        let p_name = ps.name.trim();
        let target_name = if p_name.is_empty() { kind.display_name() } else { p_name };

        if let Some(&(pid, _, _)) = self.panels.get(&key)
            && b.panel(pid).is_some()
        {
            let badge_changed = self.origins.insert(pid, badge.clone()).as_ref() != Some(&badge);
            let prev_remote_size = has_explicit_panel_layout(ps)
                .then(|| self.remote_panel_sizes.insert(pid, [ps.width, ps.height]))
                .flatten();
            let remote_changed = self.upsert_remote_state(pid, ps);
            let keep_local_layout = has_explicit_panel_layout(ps)
                && b.panel(pid).is_some_and(|panel| {
                    let local = PanelGeometry {
                        position: panel.layout.position,
                        size: panel.layout.size,
                    };
                    let remote = PanelGeometry {
                        position: [ps.position_x, ps.position_y],
                        size: [ps.width, ps.height],
                    };
                    self.geometry_holds.keeps_local(pid, local, remote, Instant::now())
                });
            let layout = PanelLayoutUpdate {
                prev_remote_size,
                keep_local: keep_local_layout,
            };
            let panel_changed = update_existing_panel(b, pid, ws_id, target_name, ps, layout);
            let node_run_id = sum
                .nodes
                .iter()
                .find(|n| n.node_id == ps.node_id && n.online)
                .map_or(0, |n| n.run_id);
            let browser_changed = sync_existing_browser_mirror(self.pub_sub.1.as_ref(), b, pid, kind, on, node_run_id);
            let device_changed = sync_existing_device_mirror(self.pub_sub.1.as_ref(), b, pid, kind, ps);
            return badge_changed || remote_changed || panel_changed || browser_changed || device_changed;
        }

        let Some(sub) = &self.pub_sub.1 else { return false };
        let id = PanelId(SYNC_PANEL_ID_BASE + self.cursors.0.max(1));
        self.cursors.0 = self.cursors.0.max(1).saturating_add(1);
        let content = build_mirror_content(sub, ps, kind, w);

        let mut panel = Panel::from_content(id, ws_id, kind, content);
        panel.transient = true;
        let _ = panel.rename(target_name);
        let explicit_layout = has_explicit_panel_layout(ps);
        if explicit_layout {
            panel.move_to([ps.position_x, ps.position_y]);
            panel.resize_layout([ps.width, ps.height]);
        } else {
            if let Some(ws) = b.workspace(ws_id) {
                panel.move_to(ws.position);
            }
            panel.resize_layout(DEFAULT_PANEL_SIZE);
        }
        b.panels.push(panel);
        if let Some(ws) = b.workspace_mut(ws_id) {
            ws.add_panel(id);
        }
        if !explicit_layout {
            b.arrange_workspace(ws_id, WorkspaceLayout::Grid);
        }
        if b.focused.is_none() {
            b.focus(id);
        }
        if explicit_layout {
            self.remote_panel_sizes.insert(id, [ps.width, ps.height]);
        }
        self.origins.insert(id, badge);
        let _ = self.upsert_remote_state(id, ps);
        self.panels.insert(key, (id, true, None));
        true
    }
}

fn build_mirror_content(
    sub: &horizon_core::sync::SyncSubscriber,
    ps: &SyncPanelSummary,
    kind: PanelKind,
    w: &OutputWake,
) -> PanelContent {
    if kind == PanelKind::Browser {
        // Reconcile synced browser panels as Mode B frame mirrors rather than opening a
        // second PANEL_ACTOR page on a shared browser host (which would collide with the
        // publisher's own page).
        let (state, handle) = BrowserPanelState::synced_mirror(&ps.panel_id, ps.browser_meta.as_ref(), sub.role());
        sub.attach_browser_mirror(&ps.node_id, &ps.panel_id, &handle);
        PanelContent::Browser(Box::new(state))
    } else if kind == PanelKind::Device && sub.hub_supports_device_frames() {
        let (state, handle) = DevicePanelState::synced_mirror(ps.device_meta.as_ref(), sub.role());
        sub.register_device_mirror(&ps.node_id, &ps.panel_id, &handle);
        PanelContent::Device(state)
    } else if Config::sync_panel_supports_terminal_mirror(ps.kind) {
        let init_rows = u16::try_from(ps.rows).ok().filter(|&r| r > 0).unwrap_or(24);
        let init_cols = u16::try_from(ps.cols).ok().filter(|&c| c >= 2).unwrap_or(80);
        let sb_limit = usize::try_from(ps.scrollback_limit)
            .ok()
            .filter(|&lim| lim > 0)
            .unwrap_or(PANEL_SCROLLBACK_LIMIT);
        let (term, handle) = horizon_core::Terminal::spawn_synced_mirror(init_rows, init_cols, sb_limit);
        handle.set_remote_history(ps.epoch, ps.history_lines, ps.scrollback_limit);
        term.attach_output_wake(w);
        sub.attach_mirror(&ps.node_id, &ps.panel_id, &handle);
        PanelContent::Terminal(term)
    } else {
        let label = Config::sync_placeholder_kind_label(ps.kind);
        PanelContent::SyncPlaceholder(SyncPlaceholderState::new(label))
    }
}

fn sync_existing_browser_mirror(
    sub: Option<&horizon_core::sync::SyncSubscriber>,
    board: &Board,
    pid: PanelId,
    kind: PanelKind,
    node_online: bool,
    node_run_id: u64,
) -> bool {
    if kind != PanelKind::Browser {
        return false;
    }
    let Some(mirror) = board
        .panel(pid)
        .and_then(Panel::browser)
        .and_then(BrowserPanelState::sync_mirror)
    else {
        return false;
    };
    let online = node_online && sub.is_some_and(horizon_core::sync::SyncSubscriber::is_online);
    let next_run_id = if online { node_run_id } else { 0 };
    let mut changed =
        mirror.is_home_online() != online || mirror.home_run_id().map_or(0, std::num::NonZeroU64::get) != next_run_id;
    mirror.set_home_online(online);
    mirror.set_home_run_id(next_run_id);
    if let Some(sub) = sub {
        let next_role = sub.role();
        if mirror.role() != next_role {
            mirror.set_role(next_role);
            changed = true;
        }
    }
    changed
}

fn sync_existing_device_mirror(
    sub: Option<&horizon_core::sync::SyncSubscriber>,
    board: &mut Board,
    pid: PanelId,
    kind: PanelKind,
    ps: &SyncPanelSummary,
) -> bool {
    if kind != PanelKind::Device {
        return false;
    }
    let Some(panel) = board.panel_mut(pid) else {
        return false;
    };
    if panel.sync_placeholder().is_some()
        && let Some(sub) = sub
        && sub.hub_supports_device_frames()
    {
        let (state, handle) = DevicePanelState::synced_mirror(ps.device_meta.as_ref(), sub.role());
        sub.register_device_mirror(&ps.node_id, &ps.panel_id, &handle);
        panel.content = PanelContent::Device(state);
        return true;
    }
    if let Some(meta) = &ps.device_meta
        && let Some(mirror) = panel.device().and_then(DevicePanelState::sync_mirror)
        // The worker has the latest desktop connection state. A UI snapshot can predate disconnect.
        && !mirror.is_desktop_stream()
        && mirror.meta().as_ref() != Some(meta)
    {
        mirror.apply_synced_meta(meta.clone());
        return true;
    }
    false
}
