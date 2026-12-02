//! Sync v2 UI orchestrator, background control worker, and mirror reconciliation.

pub(super) mod ui;

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::browser::BrowserPanelState;
use horizon_core::sync::{
    SyncBoardSummary, SyncBrowserWatchTarget, SyncDeviceRole, SyncNodeCatalog, SyncPanelRef, SyncPanelRegistration,
    SyncPanelSummary, SyncPublisher, SyncPublisherConfig, SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig,
    SyncWorkspaceSummary, match_local_browser_host_ref,
};
use horizon_core::{
    Board, Config, DEFAULT_PANEL_SIZE, OutputWake, PANEL_SCROLLBACK_LIMIT, Panel, PanelContent, PanelId, PanelKind,
    WORKSPACE_COLORS, WorkspaceId, WorkspaceLayout,
};
use zeroize::Zeroizing;

use self::ui::SyncDraft;
use super::HorizonApp;

const SYNC_PANEL_ID_BASE: u64 = 1 << 62;
pub(super) const NOTICE_TTL: Duration = Duration::from_secs(10);
pub(super) const SUMMARY_POLL: Duration = Duration::from_millis(120);
const POLL_STEP: Duration = Duration::from_millis(35);
const RECONN_MIN: Duration = Duration::from_millis(400);
const RECONN_MAX: Duration = Duration::from_secs(10);

type PanelKey = (String, String);
type OldPair = (Option<SyncPublisher>, Option<SyncSubscriber>);
type OriginBadge = (String, String, bool);
type MirrorEntry = (PanelId, bool, Option<(u64, u64)>);
type CtrlMsg = (Option<Context>, CtrlOp);

pub(super) enum CtrlOp {
    Configure(u64, OldPair, PathBuf, Box<Config>, Option<Zeroizing<String>>),
    SaveToken(PathBuf, Zeroizing<String>),
    Unpair(u64, OldPair, PathBuf),
    Shutdown(OldPair, SyncSender<()>),
    #[cfg(test)]
    HoldUntil(Receiver<()>),
}

enum CtrlEvent {
    Configured(u64, OldPair, bool, Option<String>),
    TokenSaved(Option<String>),
}

#[derive(Default)]
pub(super) struct SyncController {
    cfg_gen: (PathBuf, Option<u64>, u64),
    session_key: Option<(Option<String>, bool)>,
    flags: [bool; 5],
    worker: (Option<Sender<CtrlMsg>>, Option<Receiver<CtrlEvent>>),
    pub_sub: OldPair,
    cursors: (u64, Option<u64>, Option<Instant>, Option<String>),
    cached_summary: Option<SyncBoardSummary>,
    ws_map: HashMap<PanelKey, WorkspaceId>,
    panels: HashMap<PanelKey, MirrorEntry>,
    origins: HashMap<PanelId, OriginBadge>,
    dismissed: HashSet<PanelKey>,
    visible: Vec<SyncPanelRef>,
    browser_watches: Vec<SyncBrowserWatchTarget>,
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

    pub(super) fn send_op(&mut self, ctx: Option<&Context>, op: CtrlOp) -> bool {
        if self.worker.0.is_none() {
            let ((c_tx, c_rx), (e_tx, e_rx)) = (channel(), channel());
            let th = std::thread::Builder::new().name("horizon-sync-ctrl".into());
            match th.spawn(move || run_ctrl_worker(&c_rx, &e_tx)) {
                Ok(_) => self.worker = (Some(c_tx), Some(e_rx)),
                Err(e) => self.status_error = Some(format!("failed to start sync worker: {e}")),
            }
        }
        let msg = (ctx.cloned(), op);
        self.worker.0.as_ref().is_some_and(|tx| tx.send(msg).is_ok())
    }

    fn dispatch_configure(&mut self, cfg: &Config, pairing: Option<Zeroizing<String>>, ctx: &Context) {
        self.cfg_gen.2 = self.cfg_gen.2.wrapping_add(1);
        (self.cfg_gen.1, self.flags[2], self.cursors.1) = (Some(cfg.sync.fingerprint()), false, None);
        (self.dismissed, self.visible, self.browser_watches) = Default::default();
        let old = (self.pub_sub.0.take(), self.pub_sub.1.take());
        let (g, root, b_cfg) = (self.cfg_gen.2, self.cfg_gen.0.clone(), Box::new(cfg.clone()));
        self.flags[0] = self.send_op(Some(ctx), CtrlOp::Configure(g, old, root, b_cfg, pairing));
    }

    fn dispatch_unpair(&mut self, board: &mut Board, ctx: &Context) {
        self.cfg_gen.2 = self.cfg_gen.2.wrapping_add(1);
        self.clear_mirrors(board);
        (self.cached_summary, self.flags[1], self.flags[2]) = (None, false, false);
        let old = (self.pub_sub.0.take(), self.pub_sub.1.take());
        let op = CtrlOp::Unpair(self.cfg_gen.2, old, self.cfg_gen.0.clone());
        self.flags[0] = self.send_op(Some(ctx), op);
    }

    pub(super) fn shutdown_bounded(&mut self, board: &mut Board, timeout: Duration) {
        self.clear_mirrors(board);
        let old = (self.pub_sub.0.take(), self.pub_sub.1.take());
        if let Some(tx) = self.worker.0.take() {
            let (ack_tx, ack_rx) = sync_channel(1);
            if tx.send((None, CtrlOp::Shutdown(old, ack_tx))).is_ok() {
                let _ = ack_rx.recv_timeout(timeout);
            }
        } else {
            stop_old_pair(old);
        }
    }

    fn clear_mirrors(&mut self, board: &mut Board) {
        for &(pid, _, _) in self.panels.values() {
            board.close_panel(pid);
        }
        let _ = prune_ws(&mut self.ws_map, board);
        (self.panels, self.origins, self.visible, self.browser_watches) = Default::default();
    }

    pub(super) fn reap_closed(&mut self, board: &mut Board) -> bool {
        let (mut changed, origins, dis) = (false, &mut self.origins, &mut self.dismissed);
        self.panels.retain(|k, &mut (pid, _, _)| {
            board.panel(pid).is_some() || {
                origins.remove(&pid);
                dis.insert(k.clone());
                changed = true;
                false
            }
        });
        changed | prune_ws(&mut self.ws_map, board)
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

    pub(super) fn reconcile(&mut self, cfg: &Config, sum: &SyncBoardSummary, b: &mut Board, w: &OutputWake) -> bool {
        if self.pub_sub.1.is_none() {
            return false;
        }
        let mut changed = self.reap_closed(b);
        let (local_nid, _, _) = cfg.sync.effective_identity();
        let prev_store = (!sum.store_id.is_empty())
            .then(|| self.cursors.3.replace(sum.store_id.clone()))
            .flatten();
        if prev_store.is_some_and(|old| old != sum.store_id) {
            self.clear_mirrors(b);
            self.dismissed.clear();
        }
        let (mut remote_keys, mut live) = (HashSet::with_capacity(sum.panels.len()), HashSet::new());
        for ps in &sum.panels {
            let key = (ps.node_id.clone(), ps.panel_id.clone());
            remote_keys.insert(key.clone());
            if ps.node_id != local_nid && !self.dismissed.contains(&key) {
                live.insert(key);
                changed |= self.upsert(cfg, sum, ps, b, w);
            }
        }
        self.dismissed.retain(|k| remote_keys.contains(k));
        let origins = &mut self.origins;
        self.panels.retain(|k, &mut (pid, _, _)| {
            live.contains(k) || {
                origins.remove(&pid);
                b.close_panel(pid);
                changed = true;
                false
            }
        });
        changed | prune_ws(&mut self.ws_map, b)
    }

    fn upsert(
        &mut self,
        cfg: &Config,
        sum: &SyncBoardSummary,
        ps: &SyncPanelSummary,
        b: &mut Board,
        w: &OutputWake,
    ) -> bool {
        let key = (ps.node_id.clone(), ps.panel_id.clone());
        let node = sum.nodes.iter().find(|n| n.node_id == ps.node_id);
        let raw_dev = node.map_or("", |n| n.display_name.trim());
        let dev = [raw_dev, &ps.node_id][usize::from(raw_dev.is_empty())];
        let on = node.is_some_and(|n| n.online);
        let badge = (ps.node_id.clone(), Config::sync_origin_chip_label(dev, on), on);
        if let Some(&(pid, _, _)) = self.panels.get(&key)
            && let Some(existing) = b.panel_mut(pid)
        {
            let badge_changed = self.origins.insert(pid, badge.clone()).as_ref() != Some(&badge);
            // Fall back to Mode B when a Mode A remote-host channel ended or the publisher is back
            // online (where the publisher owns PANEL_ACTOR on that browser host).
            if existing
                .browser()
                .is_some_and(|br| br.is_remote_host() && (br.has_ended() || on))
                && let Some(sub) = &self.pub_sub.1
            {
                let (state, handle) =
                    BrowserPanelState::synced_mirror(&ps.panel_id, ps.browser_meta.as_ref(), cfg.sync.device_role());
                sub.attach_browser_mirror(&ps.node_id, &ps.panel_id, &handle);
                existing.content = PanelContent::Browser(Box::new(state));
                return true;
            }
            return badge_changed;
        }
        let Some(sub) = &self.pub_sub.1 else { return false };
        let ws_key = (ps.node_id.clone(), ps.workspace_id.clone());
        let hit = |x: &&SyncWorkspaceSummary| x.node_id == ws_key.0 && x.workspace_id == ws_key.1;
        let r_ws = sum.workspaces.iter().find(hit);
        let ws_id = if let Some(&id) = self.ws_map.get(&ws_key).filter(|&&id| b.workspace(id).is_some()) {
            id
        } else {
            let nm = r_ws.map(|x| x.name.trim()).filter(|s| !s.is_empty() && *s != dev);
            let id = b.create_workspace(&nm.map_or_else(|| dev.into(), |s| format!("{s} · {dev}")));
            self.ws_map.insert(ws_key, id);
            id
        };
        let id = PanelId(SYNC_PANEL_ID_BASE + self.cursors.0.max(1));
        self.cursors.0 = self.cursors.0.max(1).saturating_add(1);
        let kind = Config::from_sync_panel_kind(ps.kind);
        let content = if kind == PanelKind::Browser {
            // While the publishing node is online, it already holds PANEL_ACTOR on its browser
            // host; use Mode B frame mirroring to avoid a second-page refusal. When the publisher
            // is offline and the viewer's local browser_host matches, open Mode A directly.
            let direct_backend = (!on)
                .then(|| {
                    ps.browser_meta
                        .as_ref()
                        .and_then(|m| m.browser_host_ref.as_ref())
                        .and_then(|href| match_local_browser_host_ref(Some(&cfg.browser_host), href))
                })
                .flatten();
            let browser_state = if let Some(backend) = direct_backend {
                let init_url = ps
                    .browser_meta
                    .as_ref()
                    .map(|m| m.url.clone())
                    .filter(|u| !u.is_empty());
                BrowserPanelState::start_remote_host(&ps.panel_id, &cfg.browser, init_url, &backend)
            } else {
                let (state, handle) =
                    BrowserPanelState::synced_mirror(&ps.panel_id, ps.browser_meta.as_ref(), cfg.sync.device_role());
                sub.attach_browser_mirror(&ps.node_id, &ps.panel_id, &handle);
                state
            };
            PanelContent::Browser(Box::new(browser_state))
        } else {
            let (term, handle) = horizon_core::Terminal::spawn_synced_mirror(24, 80, PANEL_SCROLLBACK_LIMIT);
            term.attach_output_wake(w);
            sub.attach_mirror(&ps.node_id, &ps.panel_id, &handle);
            PanelContent::Terminal(term)
        };
        let mut panel = Panel::from_content(id, ws_id, kind, content);
        panel.transient = true;
        let p_name = ps.name.trim();
        let _ = panel.rename([p_name, kind.display_name()][usize::from(p_name.is_empty())]);
        panel.resize_layout(DEFAULT_PANEL_SIZE);
        b.panels.push(panel);
        if let Some(ws) = b.workspace_mut(ws_id) {
            if ws.panels.is_empty()
                && let Some(rw) = r_ws
            {
                ws.color_idx = (rw.color_idx as usize) % WORKSPACE_COLORS.len();
            }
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
            let _ = tx.send((None, CtrlOp::Shutdown(old, sync_channel(1).0)));
        }
    }
}

fn prune_ws(ws_map: &mut HashMap<PanelKey, WorkspaceId>, board: &mut Board) -> bool {
    let mut changed = false;
    ws_map.retain(|_, &mut id| {
        if !board.workspace_holds_nothing(id) {
            return board.workspace(id).is_some();
        }
        if !board.remove_empty_workspace(id) {
            board.workspaces.retain(|w| w.id != id);
            if board.active_workspace == Some(id) {
                board.active_workspace = board.workspaces.first().map(|w| w.id);
            }
        }
        changed = true;
        false
    });
    changed
}

fn stop_old_pair((a, b): OldPair) {
    let d = Duration::from_millis(800);
    let _ = (a.map(|mut p| p.shutdown(d)), b.map(|mut s| s.shutdown(d)));
}

fn run_ctrl_worker(cmd_rx: &Receiver<(Option<Context>, CtrlOp)>, evt_tx: &Sender<CtrlEvent>) {
    while let Ok((ctx, op)) = cmd_rx.recv() {
        match op {
            CtrlOp::Configure(g, old, root, cfg, pairing) => {
                stop_old_pair(old);
                let (pair, has_tok, err) = start_pair(&root, &cfg, pairing);
                let _ = evt_tx.send(CtrlEvent::Configured(g, pair, has_tok, err));
            }
            CtrlOp::SaveToken(root, token) => {
                let res = Config::write_sync_token(&root, false, &token);
                let _ = evt_tx.send(CtrlEvent::TokenSaved(res.err().map(|e| e.to_string())));
            }
            CtrlOp::Unpair(g, old, root) => {
                stop_old_pair(old);
                let msg = Config::delete_sync_token(&root, false).err().map(|e| e.to_string());
                let _ = evt_tx.send(CtrlEvent::Configured(g, (None, None), false, msg));
            }
            CtrlOp::Shutdown(old, ack) => {
                stop_old_pair(old);
                let _ = ack.send(());
                return;
            }
            #[cfg(test)]
            CtrlOp::HoldUntil(rx) => _ = rx.recv_timeout(Duration::from_secs(10)),
        }
        if let Some(c) = ctx {
            c.request_repaint();
        }
    }
}

fn start_pair(root: &Path, cfg: &Config, code: Option<Zeroizing<String>>) -> (OldPair, bool, Option<String>) {
    let sc = &cfg.sync;
    let url = sc.effective_hub_url();
    if !sc.effective_enabled() || url.is_empty() {
        let saved = Config::read_sync_token(root, false).ok().flatten();
        return ((None, None), saved.is_some(), None);
    }
    let sub_res = Config::read_sync_token(root, false);
    let (sub_tok, pub_tok) = match sub_res.and_then(|s| Ok((s, Config::read_sync_token(root, true)?))) {
        Ok(pair) => pair,
        Err(e) => return ((None, None), false, Some(e.to_string())),
    };
    let (nid, did, name) = sc.effective_identity();
    let (has_tok, mut err, mut p_out, mut s_out) = (sub_tok.is_some() || pub_tok.is_some(), None, None, None);
    let fb_pub = (!sc.subscribe_remote).then_some(sub_tok.as_ref()).flatten();
    let allow_publish = sc.publish_local && sc.device_role() == SyncDeviceRole::Full;
    if let Some(tok) = pub_tok.as_ref().or(fb_pub).filter(|_| allow_publish) {
        let env_d = std::env::var("HORIZON_SYNC_NODE_DEVICE_ID").ok();
        let p_dev = env_d.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| did.clone());
        let mut p_cfg = SyncPublisherConfig::new(&url, tok, &p_dev, &nid, &name);
        (p_cfg.poll_interval, p_cfg.reconnect_min, p_cfg.reconnect_max) = (POLL_STEP, RECONN_MIN, RECONN_MAX);
        let r = SyncPublisher::start(p_cfg);
        p_out = r.inspect_err(|e| err = Some(e.to_string())).ok();
    }
    if sc.subscribe_remote {
        let c_opt = code.filter(|c| !c.trim().is_empty());
        let c_auth = c_opt.map(|c| SyncSubscriberAuth::pairing_code(c.trim()));
        if let Some(auth) = c_auth.or_else(|| sub_tok.as_ref().map(|t| SyncSubscriberAuth::bearer(t))) {
            let db = root.join(format!("sync-cache-{did}.sqlite"));
            let mut s_cfg = SyncSubscriberConfig::new(&url, auth, db, &did, &name, sc.device_role());
            (s_cfg.poll_interval, s_cfg.reconnect_min, s_cfg.reconnect_max) = (POLL_STEP, RECONN_MIN, RECONN_MAX);
            let r = SyncSubscriber::start(s_cfg);
            s_out = r.inspect_err(|e| err = Some(e.to_string())).ok();
        }
    }
    ((p_out, s_out), has_tok, err)
}

impl HorizonApp {
    pub(super) fn poll_sync(&mut self, ctx: &Context, had_panel_output: bool) -> bool {
        let sc = &self.template_config.sync;
        let active_cfg = sc.effective_enabled() && !sc.effective_hub_url().is_empty();
        if !active_cfg && !self.sync.has_active_runtime() && !self.sync.flags[3] {
            return false;
        }
        let cfg = self.template_config.clone();
        if !self.sync.flags[4] {
            self.sync.cfg_gen.0 = self.session_store.home().root().to_path_buf();
            (self.sync.cursors.0, self.sync.draft, self.sync.flags[4]) = (1, SyncDraft::from_config(&cfg), true);
        }
        let s_key = (
            self.active_session.as_ref().map(|s| s.session_id.clone()),
            self.startup_receiver.is_some(),
        );
        if self.sync.session_key.as_ref() != Some(&s_key) {
            self.sync.session_key = Some(s_key);
            (self.sync.ws_map, self.sync.panels, self.sync.origins) = Default::default();
            (
                self.sync.dismissed,
                self.sync.visible,
                self.sync.browser_watches,
                self.sync.cursors.2,
            ) = Default::default();
        }
        let fp = cfg.sync.fingerprint();
        if self.sync.cfg_gen.1 != Some(fp) {
            if !active_cfg || !cfg.sync.subscribe_remote {
                self.sync.clear_mirrors(&mut self.board);
                self.sync.cached_summary = None;
            }
            if active_cfg || self.sync.has_active_runtime() {
                self.sync.dispatch_configure(&cfg, None, ctx);
            } else {
                self.sync.cfg_gen.1 = Some(fp);
            }
        }
        self.sync.drain_events();
        let mut changed = self.sync.reap_closed(&mut self.board);
        if self.sync.pub_sub.0.is_some() {
            match (self.next_sync_catalog(), &self.sync.pub_sub.0) {
                (Some(cat), Some(p)) => p.set_catalog(cat),
                (None, Some(p)) if had_panel_output => p.notify_output(),
                _ => {}
            }
        }
        changed |= self.poll_sync_sub(&cfg, ctx);
        if self.sync.notice.as_ref().is_some_and(|(_, u)| Instant::now() >= *u) {
            self.sync.notice = None;
        }
        if self.sync.flags[0] || self.sync.pub_sub.1.is_some() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        changed
    }

    fn next_sync_catalog(&mut self) -> Option<SyncNodeCatalog> {
        let b = &self.board;
        let ok = |p: &&Panel| !p.transient && p.visible && (p.terminal().is_some() || p.browser().is_some());
        let pub_p: Vec<_> = b.panels.iter().filter(ok).collect();
        let mut h = DefaultHasher::new();
        self.attention.version().hash(&mut h);
        for ws in &b.workspaces {
            (ws.id.0, &ws.local_id, &ws.name, &ws.cwd, ws.color_idx).hash(&mut h);
        }
        for p in &pub_p {
            let title = p.display_title();
            (p.id.0, &p.local_id, p.workspace_id.0, title.as_ref(), p.child_exited()).hash(&mut h);
            std::mem::discriminant(&self.panel_attention_of(p)).hash(&mut h);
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
        }
        let fp = h.finish();
        if self.sync.cursors.1 == Some(fp) {
            return None;
        }
        self.sync.cursors.1 = Some(fp);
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
        let ws_local_ids: HashMap<WorkspaceId, String> =
            b.workspaces.iter().map(|w| (w.id, w.local_id.clone())).collect();
        let att_by_id: HashMap<PanelId, horizon_core::Attention> =
            pub_p.iter().map(|p| (p.id, self.panel_attention_of(p))).collect();
        let mut panels = Vec::with_capacity(pub_p.len());
        for p in &mut self.board.panels {
            if p.transient || !p.visible || (p.terminal().is_none() && p.browser().is_none()) {
                continue;
            }
            let ws_id = ws_local_ids.get(&p.workspace_id).map_or("default", String::as_str);
            let title = p.display_title().into_owned();
            let att = att_by_id.get(&p.id).copied().unwrap_or(horizon_core::Attention::Idle);
            let exited = p.child_exited();
            let mut reg = if let Some(br) = p.browser_mut() {
                let meta = br.sync_browser_meta();
                let handle = br.sync_handle();
                SyncPanelRegistration::new_browser(&p.local_id, ws_id, &title, meta, handle)
            } else {
                let kind = Config::to_sync_panel_kind(p.kind);
                let th = p.terminal().map(horizon_core::Terminal::sync_handle);
                SyncPanelRegistration::new(&p.local_id, ws_id, &title, kind, th)
            };
            reg.summary.attention = Config::to_sync_attention(exited, att) as i32;
            panels.push(reg);
        }
        Some(SyncNodeCatalog { workspaces, panels })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_support::test_app;
    use horizon_core::sync::SyncNodeSummary;

    #[test]
    fn sync_worker_never_stalls_ui_and_direct_board_close_dismisses_mirror_and_prunes_workspace() {
        let ctx = Context::default();
        let (tmp, mut app) = test_app();
        assert!(app.sync_toolbar_visible() && !app.poll_sync(&ctx, false) && app.sync.worker.0.is_none());
        app.sync.flags[3] = true;
        assert!(!app.poll_sync(&ctx, false) && app.sync.worker.0.is_none());
        app.sync.flags[3] = false;
        let u = "ws://127.0.0.1:9/sync";
        app.template_config.sync.hub_url = u.into();
        let ((h_tx, h_rx), (s_tx, s_rx)) = (channel::<()>(), channel::<()>());
        let rel = std::thread::spawn(move || _ = (s_rx.recv_timeout(Duration::from_secs(10)), h_tx.send(())));
        assert!(app.sync.send_op(Some(&ctx), CtrlOp::HoldUntil(h_rx)));
        let t0 = Instant::now();
        let _ = app.poll_sync(&ctx, false);
        let (dt, busy, g1) = (t0.elapsed(), app.sync.flags[0], app.sync.cfg_gen.2);
        app.sync.dispatch_configure(&app.template_config.clone(), None, &ctx);
        let _ = s_tx.send(());
        rel.join().expect("join");
        assert!(dt < Duration::from_secs(2) && busy && app.sync.cfg_gen.2 == g1 + 1);

        let a = SyncSubscriberAuth::bearer("tok_0123456789abcdef0123456789abcdef");
        let s_cfg = SyncSubscriberConfig::new(u, a, tmp.path().join("c.db"), "d", "L", SyncDeviceRole::Full);
        app.sync.pub_sub.1 = Some(SyncSubscriber::start(s_cfg).expect("sub"));
        let (mut n, mut rw): (SyncNodeSummary, SyncWorkspaceSummary) = Default::default();
        (n.node_id, n.display_name, n.online) = ("studio".into(), "studio".into(), true);
        (rw.node_id, rw.workspace_id, rw.name) = ("studio".into(), "w1".into(), "Build".into());
        let mut rp = SyncPanelSummary::default();
        (rp.node_id, rp.workspace_id, rp.panel_id) = ("studio".into(), "w1".into(), "p1".into());
        let mut sum = SyncBoardSummary::default();
        (sum.store_id, sum.board_rev, sum.nodes, sum.workspaces, sum.panels) =
            ("s1".into(), 1, vec![n], vec![rw], vec![rp]);
        let wake = app.output_wake.clone();
        assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
        assert_eq!((app.board.workspaces.len(), app.board.panels.len()), (1, 1));
        app.board.close_panel(app.board.panels[0].id);
        let _ = app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake);
        assert!(app.board.panels.is_empty() && app.board.workspaces.is_empty());
        assert!(app.sync.dismissed.contains(&("studio".into(), "p1".into())));
    }

    #[test]
    fn synced_browser_panel_reconciles_watches_by_visibility_and_falls_back_on_unmatched_host() {
        let (tmp, mut app) = test_app();
        let u = "ws://127.0.0.1:9/sync";
        let a = SyncSubscriberAuth::bearer("tok_0123456789abcdef0123456789abcdef");
        let s_cfg = SyncSubscriberConfig::new(u, a, tmp.path().join("c2.db"), "d2", "L", SyncDeviceRole::Full);
        app.sync.pub_sub.1 = Some(SyncSubscriber::start(s_cfg).expect("sub"));

        // Local browser panel is included in next_sync_catalog with BrowserPanelMeta
        let local_ws = app.board.create_workspace("Local");
        let mut local_br = BrowserPanelState::inert();
        local_br.url = Some("https://example.com/local".into());
        local_br.title = "Local Page".into();
        let mut local_panel = Panel::from_content(
            PanelId(500),
            local_ws,
            PanelKind::Browser,
            PanelContent::Browser(Box::new(local_br)),
        );
        local_panel.local_id = "local-br-1".into();
        app.board.panels.push(local_panel);
        app.board.workspace_mut(local_ws).expect("ws").add_panel(PanelId(500));
        let cat = app.next_sync_catalog().expect("catalog");
        let pub_br = cat
            .panels
            .iter()
            .find(|p| p.summary.panel_id == "local-br-1")
            .expect("pub br");
        assert!(pub_br.browser.is_some());
        assert_eq!(
            pub_br.summary.browser_meta.as_ref().map(|m| m.url.as_str()),
            Some("https://example.com/local")
        );

        // Remote browser panel with unmatched BrowserHostRef falls back cleanly to Mode B (sync mirror)
        let (mut n, mut rw): (SyncNodeSummary, SyncWorkspaceSummary) = Default::default();
        (n.node_id, n.display_name, n.online) = ("studio".into(), "Studio".into(), true);
        (rw.node_id, rw.workspace_id, rw.name) = ("studio".into(), "w1".into(), "Web".into());
        let mut rp = SyncPanelSummary::default();
        (rp.node_id, rp.workspace_id, rp.panel_id) = ("studio".into(), "w1".into(), "br-remote".into());
        rp.kind = horizon_core::sync::SyncPanelKind::Browser as i32;
        rp.browser_meta = Some(horizon_core::sync::SyncBrowserPanelMeta {
            url: "https://example.com/remote".into(),
            page_title: "Remote".into(),
            loading: false,
            viewport_width: 1_280,
            viewport_height: 720,
            can_go_back: false,
            can_go_forward: false,
            browser_host_ref: Some(horizon_core::sync::SyncBrowserHostRef {
                ssh_target: "untrusted@other-host".into(),
                profile: "work".into(),
                page_id: "page-9".into(),
            }),
        });
        let mut sum = SyncBoardSummary::default();
        (sum.store_id, sum.board_rev, sum.nodes, sum.workspaces, sum.panels) =
            ("s1".into(), 1, vec![n], vec![rw], vec![rp]);
        let wake = app.output_wake.clone();
        assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
        let mir_id = app
            .sync
            .panels
            .get(&("studio".into(), "br-remote".into()))
            .expect("mir")
            .0;
        let mir_panel = app.board.panel(mir_id).expect("panel");
        assert!(mir_panel.transient && mir_panel.kind == PanelKind::Browser);
        assert!(mir_panel.browser().is_some_and(BrowserPanelState::is_sync_mirror));
        assert!(!mir_panel.browser().is_some_and(BrowserPanelState::is_remote_host));

        // Off-screen browser mirror produces 0 BrowserWatch targets; drawn mirror produces 1 target
        app.sync_visible_and_paged_mirrors();
        assert!(app.sync.browser_watches.is_empty());
        app.panel_screen_rects.insert(
            mir_id,
            egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 496.0)),
        );
        app.sync_visible_and_paged_mirrors();
        assert_eq!(app.sync.browser_watches.len(), 1);
        assert_eq!(
            (
                app.sync.browser_watches[0].max_width,
                app.sync.browser_watches[0].max_height
            ),
            (800, 496)
        );
        app.panel_screen_rects.remove(&mir_id);
        app.sync_visible_and_paged_mirrors();
        assert!(app.sync.browser_watches.is_empty());
        assert!(app.sync.visible.is_empty());
    }

    #[test]
    fn mode_a_browser_panel_attaches_locally_and_stays_out_of_terminal_subscriptions() {
        let (tmp, mut app) = test_app();
        app.template_config.browser_host.ssh_target = Some("peters@browser-vm.invalid".into());
        app.template_config.browser_host.profile = Some("work".into());
        let u = "ws://127.0.0.1:9/sync";
        let a = SyncSubscriberAuth::bearer("tok_0123456789abcdef0123456789abcdef");
        let s_cfg = SyncSubscriberConfig::new(u, a, tmp.path().join("c3.db"), "d3", "L", SyncDeviceRole::Full);
        app.sync.pub_sub.1 = Some(SyncSubscriber::start(s_cfg).expect("sub"));

        let make_summary = |online: bool, rev: u64, panel_id: &str| {
            let (mut n, mut rw): (SyncNodeSummary, SyncWorkspaceSummary) = Default::default();
            (n.node_id, n.display_name, n.online) = ("studio".into(), "Studio".into(), online);
            (rw.node_id, rw.workspace_id, rw.name) = ("studio".into(), "w1".into(), "Web".into());
            let mut rp = SyncPanelSummary::default();
            (rp.node_id, rp.workspace_id, rp.panel_id) = ("studio".into(), "w1".into(), panel_id.into());
            rp.kind = horizon_core::sync::SyncPanelKind::Browser as i32;
            rp.browser_meta = Some(horizon_core::sync::SyncBrowserPanelMeta {
                url: "https://example.com/app".into(),
                page_title: "App".into(),
                loading: false,
                viewport_width: 1_280,
                viewport_height: 720,
                can_go_back: false,
                can_go_forward: false,
                browser_host_ref: Some(horizon_core::sync::SyncBrowserHostRef {
                    ssh_target: "peters@browser-vm.invalid".into(),
                    profile: "work".into(),
                    page_id: "page-1".into(),
                }),
            });
            let mut sum = SyncBoardSummary::default();
            (sum.store_id, sum.board_rev, sum.nodes, sum.workspaces, sum.panels) =
                ("s1".into(), rev, vec![n], vec![rw], vec![rp]);
            sum
        };
        let wake = app.output_wake.clone();

        // While the publisher is online, even a matching browser_host uses Mode B so it never
        // collides with the publisher's live PANEL_ACTOR page on the same browser host.
        let sum_online = make_summary(true, 1, "br-online");
        assert!(
            app.sync
                .reconcile(&app.template_config, &sum_online, &mut app.board, &wake)
        );
        let online_pid = app
            .sync
            .panels
            .get(&("studio".into(), "br-online".into()))
            .expect("online panel")
            .0;
        let online_panel = app.board.panel(online_pid).expect("panel");
        assert!(online_panel.browser().is_some_and(BrowserPanelState::is_sync_mirror));
        assert!(!online_panel.browser().is_some_and(BrowserPanelState::is_remote_host));

        // When the publisher is offline, a matching local browser_host attaches directly (Mode A)
        // and stays out of both terminal SetSubscription and BrowserWatch sets.
        let sum_offline = make_summary(false, 2, "br-mode-a");
        assert!(
            app.sync
                .reconcile(&app.template_config, &sum_offline, &mut app.board, &wake)
        );
        let pid = app
            .sync
            .panels
            .get(&("studio".into(), "br-mode-a".into()))
            .expect("mode a panel")
            .0;
        let panel = app.board.panel(pid).expect("panel");
        assert!(panel.browser().is_some_and(BrowserPanelState::is_remote_host));
        assert!(!panel.browser().is_some_and(BrowserPanelState::is_sync_mirror));

        app.panel_screen_rects.insert(
            pid,
            egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 496.0)),
        );
        app.sync_visible_and_paged_mirrors();
        assert!(app.sync.visible.is_empty());
        assert!(app.sync.browser_watches.is_empty());

        // When the publisher comes back online, the Mode A panel hands back to Mode B cleanly.
        let sum_reconnected = make_summary(true, 3, "br-mode-a");
        assert!(
            app.sync
                .reconcile(&app.template_config, &sum_reconnected, &mut app.board, &wake)
        );
        let panel_after = app.board.panel(pid).expect("panel after fallback");
        assert!(panel_after.browser().is_some_and(BrowserPanelState::is_sync_mirror));
        assert!(!panel_after.browser().is_some_and(BrowserPanelState::is_remote_host));
    }
}
