//! Feature-flagged Sync v2 UI orchestrator, background control worker, and mirror reconciliation.

pub(super) mod ui;

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::sync::{
    SyncBoardSummary, SyncNodeCatalog, SyncPanelRef, SyncPanelRegistration, SyncPanelSummary, SyncPublisher,
    SyncPublisherConfig, SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig, SyncWorkspaceSummary,
};
use horizon_core::{
    Board, DEFAULT_PANEL_SIZE, OutputWake, PANEL_SCROLLBACK_LIMIT, Panel, PanelContent, PanelId, SyncConfig, SyncRole,
    SyncTokenKind, WORKSPACE_COLORS, WorkspaceId, WorkspaceLayout, collect_input_failure_notice, delete_sync_token,
    from_sync_panel_kind, origin_chip_label, read_sync_token, to_sync_attention, to_sync_panel_kind, write_sync_token,
};
use zeroize::Zeroizing;

use self::ui::SyncDraft;
use super::HorizonApp;

const SYNC_PANEL_ID_BASE: u64 = 1 << 62;
const NOTICE_TTL: Duration = Duration::from_secs(10);
const SUMMARY_POLL: Duration = Duration::from_millis(120);
const POLL_STEP: Duration = Duration::from_millis(35);
const RECONN_MIN: Duration = Duration::from_millis(400);
const RECONN_MAX: Duration = Duration::from_secs(10);

type PanelKey = (String, String);
type OldPair = (Option<SyncPublisher>, Option<SyncSubscriber>);
type OriginBadge = (String, String, bool);
type MirrorEntry = (PanelId, bool, Option<(u64, u64)>);

enum CtrlCmd {
    Configure(u64, OldPair, PathBuf, SyncConfig, Option<Zeroizing<String>>, Context),
    SaveToken(PathBuf, Zeroizing<String>, Context),
    Unpair(u64, OldPair, PathBuf, Context),
    Shutdown(OldPair, SyncSender<()>),
    #[cfg(test)]
    HoldUntil(Receiver<()>, Context),
}

enum CtrlEvent {
    Configured(u64, OldPair, bool, Option<String>),
    TokenSaved(Option<String>),
}

#[derive(Default)]
pub(super) struct SyncController {
    cfg_gen: (PathBuf, Option<SyncConfig>, u64),
    flags: [bool; 5],
    worker: (Option<Sender<CtrlCmd>>, Option<Receiver<CtrlEvent>>),
    pub_sub: OldPair,
    cursors: (u64, Option<u64>, Option<Instant>, Option<String>),
    cached_summary: Option<SyncBoardSummary>,
    ws_map: HashMap<PanelKey, WorkspaceId>,
    panels: HashMap<PanelKey, MirrorEntry>,
    origins: HashMap<PanelId, OriginBadge>,
    dismissed: HashSet<PanelKey>,
    visible: Vec<SyncPanelRef>,
    inputs: (Option<String>, HashSet<u64>),
    notice: Option<(String, Instant)>,
    status_error: Option<String>,
    draft: SyncDraft,
}

impl SyncController {
    fn is_online(&self) -> bool {
        self.pub_sub.1.as_ref().is_some_and(SyncSubscriber::is_online)
    }

    fn has_active_runtime(&self) -> bool {
        self.flags[0] || self.pub_sub.0.is_some() || self.pub_sub.1.is_some() || !self.panels.is_empty()
    }

    fn ensure_worker(&mut self) -> Option<&Sender<CtrlCmd>> {
        if self.worker.0.is_none() {
            let ((c_tx, c_rx), (e_tx, e_rx)) = (channel(), channel());
            let b = std::thread::Builder::new().name("horizon-sync-ctrl".into());
            match b.spawn(move || run_ctrl_worker(&c_rx, &e_tx)) {
                Ok(_) => self.worker = (Some(c_tx), Some(e_rx)),
                Err(e) => self.status_error = Some(format!("failed to start sync worker: {e}")),
            }
        }
        self.worker.0.as_ref()
    }

    fn dispatch_configure(&mut self, cfg: &SyncConfig, pairing: Option<Zeroizing<String>>, ctx: &Context) {
        self.cfg_gen.2 = self.cfg_gen.2.wrapping_add(1);
        (self.cfg_gen.1, self.flags[2], self.cursors.1) = (Some(cfg.clone()), false, None);
        self.dismissed.clear();
        self.visible.clear();
        let old = (self.pub_sub.0.take(), self.pub_sub.1.take());
        let (g, root, cfg_c, ctx_c) = (self.cfg_gen.2, self.cfg_gen.0.clone(), cfg.clone(), ctx.clone());
        let cmd = CtrlCmd::Configure(g, old, root, cfg_c, pairing, ctx_c);
        self.flags[0] = self.ensure_worker().is_some_and(|tx| tx.send(cmd).is_ok());
    }

    fn dispatch_unpair(&mut self, board: &mut Board, ctx: &Context) {
        self.cfg_gen.2 = self.cfg_gen.2.wrapping_add(1);
        self.clear_mirrors(board);
        (self.cached_summary, self.flags[1], self.flags[2]) = (None, false, false);
        let old = (self.pub_sub.0.take(), self.pub_sub.1.take());
        let cmd = CtrlCmd::Unpair(self.cfg_gen.2, old, self.cfg_gen.0.clone(), ctx.clone());
        self.flags[0] = self.ensure_worker().is_some_and(|tx| tx.send(cmd).is_ok());
    }

    pub(super) fn shutdown_bounded(&mut self, board: &mut Board, timeout: Duration) {
        self.clear_mirrors(board);
        let old = (self.pub_sub.0.take(), self.pub_sub.1.take());
        let Some(tx) = self.worker.0.take() else {
            return stop_old_pair(old);
        };
        let (ack_tx, ack_rx) = sync_channel(1);
        if tx.send(CtrlCmd::Shutdown(old, ack_tx)).is_ok() {
            let _ = ack_rx.recv_timeout(timeout);
        }
    }

    fn clear_mirrors(&mut self, board: &mut Board) {
        for &(pid, _, _) in self.panels.values() {
            board.close_panel(pid);
        }
        for &ws_id in self.ws_map.values() {
            let _ = board.remove_empty_workspace(ws_id);
        }
        (self.ws_map, self.panels, self.origins, self.visible) = Default::default();
    }

    fn drain_events(&mut self) {
        while let Some(evt) = self.worker.1.as_ref().and_then(|rx| rx.try_recv().ok()) {
            match evt {
                CtrlEvent::Configured(g, pair, has_tok, err) if g == self.cfg_gen.2 => {
                    self.inputs.1.clear();
                    for r in pair.1.as_ref().map(SyncSubscriber::input_records).unwrap_or_default() {
                        let _ = r.outcome.map(|_| self.inputs.1.insert(r.input_seq));
                    }
                    (self.flags[0], self.flags[1], self.status_error) = (false, has_tok, err);
                    (self.pub_sub, self.cursors.1) = (pair, None);
                }
                CtrlEvent::Configured(_, pair, _, _) => stop_old_pair(pair),
                CtrlEvent::TokenSaved(Some(err)) => self.status_error = Some(err),
                CtrlEvent::TokenSaved(None) => self.flags[1] = true,
            }
        }
    }

    fn reconcile(&mut self, cfg: &SyncConfig, sum: &SyncBoardSummary, board: &mut Board, wake: &OutputWake) -> bool {
        if self.pub_sub.1.is_none() {
            return false;
        }
        let (local_nid, _, _) = cfg.effective_identity();
        if !sum.store_id.is_empty() && self.cursors.3.as_deref() != Some(&sum.store_id) {
            if self.cursors.3.is_some() {
                self.clear_mirrors(board);
            }
            self.cursors.3 = Some(sum.store_id.clone());
        }
        if !self.panels.is_empty() && self.panels.values().all(|m| board.panel(m.0).is_none()) {
            (self.ws_map, self.panels, self.origins) = Default::default();
        }
        let (mut live, mut changed) = (HashSet::new(), false);
        for ps in &sum.panels {
            let key = (ps.node_id.clone(), ps.panel_id.clone());
            if ps.node_id != local_nid && !self.dismissed.contains(&key) {
                live.insert(key);
                changed |= self.upsert(sum, ps, board, wake);
            }
        }
        let origins = &mut self.origins;
        self.panels.retain(|k, &mut (pid, _, _)| {
            live.contains(k) || {
                origins.remove(&pid);
                board.close_panel(pid);
                changed = true;
                false
            }
        });
        changed
    }

    fn upsert(&mut self, sum: &SyncBoardSummary, ps: &SyncPanelSummary, b: &mut Board, w: &OutputWake) -> bool {
        let key = (ps.node_id.clone(), ps.panel_id.clone());
        let node = sum.nodes.iter().find(|n| n.node_id == ps.node_id);
        let raw_dev = node.map_or("", |n| n.display_name.trim());
        let dev = if raw_dev.is_empty() { &ps.node_id } else { raw_dev };
        let on = node.is_some_and(|n| n.online);
        let badge = (ps.node_id.clone(), origin_chip_label(dev, on), on);
        if let Some(&(pid, _, _)) = self.panels.get(&key)
            && b.panel(pid).is_some()
        {
            return self.origins.insert(pid, badge.clone()).as_ref() != Some(&badge);
        }
        let Some(sub) = &self.pub_sub.1 else { return false };
        let ws_key = (ps.node_id.clone(), ps.workspace_id.clone());
        let ws_id = if let Some(&id) = self.ws_map.get(&ws_key).filter(|&&id| b.workspace(id).is_some()) {
            id
        } else {
            let ws_s = &sum.workspaces;
            let r_ws = ws_s
                .iter()
                .find(|rw| rw.node_id == ws_key.0 && rw.workspace_id == ws_key.1);
            let nm = r_ws.map_or("", |rw| rw.name.trim());
            let own = nm.is_empty() || nm == dev;
            let id = b.create_workspace(&if own { dev.to_string() } else { format!("{nm} · {dev}") });
            if let Some((idx, ws)) = r_ws.map(|rw| rw.color_idx as usize).zip(b.workspace_mut(id)) {
                ws.color_idx = idx % WORKSPACE_COLORS.len();
            }
            self.ws_map.insert(ws_key, id);
            id
        };
        let id = PanelId(SYNC_PANEL_ID_BASE + self.cursors.0.max(1));
        self.cursors.0 = self.cursors.0.max(1).saturating_add(1);
        let (term, handle) = horizon_core::Terminal::spawn_synced_mirror(24, 80, PANEL_SCROLLBACK_LIMIT);
        term.attach_output_wake(w);
        sub.attach_mirror(&ps.node_id, &ps.panel_id, &handle);
        let kind = from_sync_panel_kind(ps.kind);
        let mut panel = Panel::from_content(id, ws_id, kind, PanelContent::Terminal(term));
        panel.transient = true;
        let p_name = ps.name.trim();
        let _ = panel.rename(if p_name.is_empty() { kind.display_name() } else { p_name });
        panel.resize_layout(DEFAULT_PANEL_SIZE);
        b.panels.push(panel);
        if let Some(ws) = b.workspace_mut(ws_id) {
            ws.add_panel(id);
        }
        b.arrange_workspace(ws_id, WorkspaceLayout::Grid);
        if b.focused.is_none() {
            b.focus(id);
        }
        self.origins.insert(id, badge);
        self.panels.insert(key, (id, true, None));
        true
    }
}

impl Drop for SyncController {
    fn drop(&mut self) {
        let old = (self.pub_sub.0.take(), self.pub_sub.1.take());
        if let Some(tx) = self.worker.0.take() {
            let _ = tx.send(CtrlCmd::Shutdown(old, sync_channel(1).0));
        }
    }
}

fn stop_old_pair((a, b): OldPair) {
    if let Some(mut p) = a {
        let _ = p.shutdown(Duration::from_millis(800));
    }
    if let Some(mut s) = b {
        let _ = s.shutdown(Duration::from_millis(800));
    }
}

fn run_ctrl_worker(cmd_rx: &Receiver<CtrlCmd>, evt_tx: &Sender<CtrlEvent>) {
    while let Ok(cmd) = cmd_rx.recv() {
        let ctx = match cmd {
            CtrlCmd::Configure(g, old, root, cfg, pairing, ctx) => {
                stop_old_pair(old);
                let (pair, has_tok, err) = start_pair(&root, &cfg, pairing);
                let _ = evt_tx.send(CtrlEvent::Configured(g, pair, has_tok, err));
                ctx
            }
            CtrlCmd::SaveToken(root, token, ctx) => {
                let err = write_sync_token(&root, SyncTokenKind::Subscriber, &token).err();
                let _ = evt_tx.send(CtrlEvent::TokenSaved(err.map(|e| e.to_string())));
                ctx
            }
            CtrlCmd::Unpair(g, old, root, ctx) => {
                stop_old_pair(old);
                let e_opt = delete_sync_token(&root, SyncTokenKind::Subscriber).err();
                let msg = e_opt.map(|e| e.to_string());
                let _ = evt_tx.send(CtrlEvent::Configured(g, (None, None), false, msg));
                ctx
            }
            CtrlCmd::Shutdown(old, ack) => {
                stop_old_pair(old);
                let _ = ack.send(());
                return;
            }
            #[cfg(test)]
            CtrlCmd::HoldUntil(rx, ctx) => {
                let _ = rx.recv_timeout(Duration::from_secs(10));
                ctx
            }
        };
        ctx.request_repaint();
    }
}

fn start_pair(root: &Path, cfg: &SyncConfig, code: Option<Zeroizing<String>>) -> (OldPair, bool, Option<String>) {
    let url = cfg.effective_hub_url();
    if !cfg.effective_enabled() || url.is_empty() {
        let saved = read_sync_token(root, SyncTokenKind::Subscriber).ok().flatten();
        return ((None, None), saved.is_some(), None);
    }
    let sub_tok = match read_sync_token(root, SyncTokenKind::Subscriber) {
        Ok(t) => t,
        Err(e) => return ((None, None), false, Some(e.to_string())),
    };
    let pub_tok = match read_sync_token(root, SyncTokenKind::NodePublisher) {
        Ok(t) => t,
        Err(e) => return ((None, None), sub_tok.is_some(), Some(e.to_string())),
    };
    let (nid, did, name) = cfg.effective_identity();
    let (has_tok, mut err, mut p_out, mut s_out) = (sub_tok.is_some() || pub_tok.is_some(), None, None, None);
    let fb_pub = (!cfg.subscribe_remote).then_some(sub_tok.as_ref()).flatten();
    if cfg.publish_local
        && cfg.role == SyncRole::Full
        && let Some(tok) = pub_tok.as_ref().or(fb_pub)
    {
        let env_d = std::env::var("HORIZON_SYNC_NODE_DEVICE_ID").ok();
        let p_dev = env_d.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| did.clone());
        let mut p_cfg = SyncPublisherConfig::new(&url, tok, &p_dev, &nid, &name);
        (p_cfg.poll_interval, p_cfg.reconnect_min, p_cfg.reconnect_max) = (POLL_STEP, RECONN_MIN, RECONN_MAX);
        let r = SyncPublisher::start(p_cfg);
        p_out = r.inspect_err(|e| err = Some(e.to_string())).ok();
    }
    if cfg.subscribe_remote {
        let c_opt = code.filter(|c| !c.trim().is_empty());
        let c_auth = c_opt.map(|c| SyncSubscriberAuth::pairing_code(c.trim()));
        if let Some(auth) = c_auth.or_else(|| sub_tok.as_ref().map(|t| SyncSubscriberAuth::bearer(t))) {
            let db = root.join(format!("sync-cache-{did}.sqlite"));
            let mut s_cfg = SyncSubscriberConfig::new(&url, auth, db, &did, &name, cfg.role.to_device_role());
            (s_cfg.poll_interval, s_cfg.reconnect_min, s_cfg.reconnect_max) = (POLL_STEP, RECONN_MIN, RECONN_MAX);
            let r = SyncSubscriber::start(s_cfg);
            s_out = r.inspect_err(|e| err = Some(e.to_string())).ok();
        }
    }
    ((p_out, s_out), has_tok, err)
}

impl HorizonApp {
    pub(super) fn poll_sync(&mut self, ctx: &Context, had_panel_output: bool) -> bool {
        let cfg = self.template_config.sync.clone();
        let enabled = cfg.effective_enabled();
        if !enabled && !self.sync.has_active_runtime() && !self.sync.flags[3] {
            return false;
        }
        if !self.sync.flags[4] {
            self.sync.cfg_gen.0 = self.session_store.home().root().to_path_buf();
            (self.sync.cursors.0, self.sync.draft, self.sync.flags[4]) = (1, SyncDraft::from_config(&cfg), true);
        }
        if self.sync.cfg_gen.1.as_ref() != Some(&cfg) {
            if !enabled || !cfg.subscribe_remote {
                self.sync.clear_mirrors(&mut self.board);
                self.sync.cached_summary = None;
            }
            self.sync.dispatch_configure(&cfg, None, ctx);
        }
        self.sync.drain_events();
        for cid in &self.panels_to_close {
            if let Some((nid, _, _)) = self.sync.origins.remove(cid) {
                let dis = &mut self.sync.dismissed;
                self.sync.panels.retain(|k, m| {
                    let _ = (m.0 == *cid).then(|| dis.insert((nid.clone(), k.1.clone())));
                    m.0 != *cid
                });
            }
        }
        if self.sync.pub_sub.0.is_some() {
            let fp = self.catalog_fp();
            if self.sync.cursors.1 != Some(fp) {
                self.sync.cursors.1 = Some(fp);
                let cat = self.build_sync_catalog();
                if let Some(p) = &self.sync.pub_sub.0 {
                    p.set_catalog(cat);
                }
            } else if had_panel_output && let Some(p) = &self.sync.pub_sub.0 {
                p.notify_output();
            }
        }
        let changed = self.poll_sync_sub(&cfg, ctx);
        if self.sync.notice.as_ref().is_some_and(|(_, u)| Instant::now() >= *u) {
            self.sync.notice = None;
        }
        if self.sync.flags[0] || self.sync.pub_sub.1.is_some() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        changed
    }

    fn poll_sync_sub(&mut self, cfg: &SyncConfig, ctx: &Context) -> bool {
        let redeemed = (!self.sync.flags[2]).then(|| self.sync.pub_sub.1.as_ref()?.redeemed_bearer_token());
        if let Some(tok) = redeemed.flatten() {
            self.sync.flags[2] = true;
            let cmd = CtrlCmd::SaveToken(self.sync.cfg_gen.0.clone(), tok, ctx.clone());
            if let Some(tx) = self.sync.ensure_worker() {
                let _ = tx.send(cmd);
            }
        }
        let now = Instant::now();
        let t_last = self.sync.cursors.2;
        let due = t_last.is_none_or(|t| now.duration_since(t) >= SUMMARY_POLL);
        let (l_err, recs, sum_opt) = {
            let Some(sub) = &self.sync.pub_sub.1 else { return false };
            let s_opt = if due { sub.board_summary() } else { None };
            (sub.last_input_error(), sub.input_records(), s_opt)
        };
        let (p_err, seen) = (&mut self.sync.inputs.0, &mut self.sync.inputs.1);
        if let Some(t) = collect_input_failure_notice(l_err.as_deref(), p_err, &recs, seen) {
            self.sync.notice = Some((t, now + NOTICE_TTL));
        }
        let mut changed = false;
        if let Some(sum) = sum_opt {
            self.sync.cursors.2 = Some(now);
            changed = self.sync.reconcile(cfg, &sum, &mut self.board, &self.output_wake);
            self.sync.cached_summary = Some(sum);
        }
        self.sync_visible_and_paged_mirrors();
        changed
    }

    fn catalog_fp(&self) -> u64 {
        let mut h = DefaultHasher::new();
        self.attention.version().hash(&mut h);
        for ws in &self.board.workspaces {
            (ws.id.0, &ws.local_id, &ws.name, &ws.cwd, ws.color_idx).hash(&mut h);
        }
        for p in pub_panels(&self.board) {
            let title = p.display_title();
            (p.id.0, &p.local_id, p.workspace_id.0, title.as_ref(), p.child_exited()).hash(&mut h);
            std::mem::discriminant(&self.panel_attention_of(p)).hash(&mut h);
        }
        h.finish()
    }

    fn build_sync_catalog(&self) -> SyncNodeCatalog {
        let b = &self.board;
        let pub_p: Vec<_> = pub_panels(b).collect();
        let ws_set: HashSet<WorkspaceId> = pub_p.iter().map(|p| p.workspace_id).collect();
        let mut workspaces = Vec::new();
        for ws in &b.workspaces {
            if ws_set.contains(&ws.id) {
                let mut s = SyncWorkspaceSummary::default();
                (s.workspace_id, s.name) = (ws.local_id.clone(), ws.name.clone());
                s.cwd = ws.cwd.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
                s.color_idx = u32::try_from(ws.color_idx % WORKSPACE_COLORS.len()).unwrap_or(0);
                workspaces.push(s);
            }
        }
        let mut panels = Vec::with_capacity(pub_p.len());
        for p in pub_p {
            let ws_id = b.workspace(p.workspace_id).map_or("default", |w| w.local_id.as_str());
            let (title, kind) = (p.display_title(), to_sync_panel_kind(p.kind));
            let h = p.terminal().map(horizon_core::Terminal::sync_handle);
            let mut reg = SyncPanelRegistration::new(&p.local_id, ws_id, &title, kind, h);
            reg.summary.attention = to_sync_attention(p.child_exited(), self.panel_attention_of(p)) as i32;
            panels.push(reg);
        }
        SyncNodeCatalog { workspaces, panels }
    }
}

fn pub_panels(b: &Board) -> impl Iterator<Item = &Panel> {
    b.panels
        .iter()
        .filter(|p| !p.transient && p.visible && p.terminal().is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_support::test_app;

    #[test]
    fn held_sync_worker_never_stalls_ui_poll_frame_and_drops_stale_generations() {
        let ctx = Context::default();
        let (_tmp, mut app) = test_app();
        (app.template_config.sync.enabled, app.template_config.sync.hub_url) = (true, "ws://127.0.0.1:9/sync".into());
        let ((h_tx, h_rx), (s_tx, s_rx)) = (channel::<()>(), channel::<()>());
        let rel = std::thread::spawn(move || _ = (s_rx.recv_timeout(Duration::from_secs(10)), h_tx.send(())));
        let tx = app.sync.ensure_worker().expect("worker").clone();
        tx.send(CtrlCmd::HoldUntil(h_rx, ctx.clone())).expect("hold");
        let t0 = Instant::now();
        let _ = app.poll_sync(&ctx, false);
        let (dt, busy, g1) = (t0.elapsed(), app.sync.flags[0], app.sync.cfg_gen.2);
        let cfg = app.template_config.sync.clone();
        app.sync.dispatch_configure(&cfg, None, &ctx);
        let _ = s_tx.send(());
        rel.join().expect("join");
        assert!(dt < Duration::from_secs(2) && busy && app.sync.cfg_gen.2 == g1 + 1);
    }
}
