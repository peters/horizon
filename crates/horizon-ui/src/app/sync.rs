//! Sync v2 UI orchestrator, background control worker, and mirror reconciliation.

pub(super) mod actions;
pub(super) mod away_ctrl;
mod board_mode;
mod catalog;
mod file_open;
mod file_upload;
pub(super) mod geometry_hold;
pub(super) mod home_ctrl;
pub(super) mod pending_restart;
pub(super) mod prompt;
mod reconcile;
pub(super) mod ui;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::sync::{
    AwayPairEndpoint, HomeBrowserPicture, HomeDevicePicture, SyncBoardSummary, SyncBrowserWatchTarget,
    SyncConnectionFailure, SyncDeviceRole, SyncDeviceWatchTarget, SyncHomeService, SyncMachineSummary, SyncMode,
    SyncPanelRef, SyncPublisher, SyncPublisherConfig, SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig,
    start_away_pair,
};
use horizon_core::{Board, Config, PanelId, SyncConfig, WorkspaceId};
use zeroize::Zeroizing;

pub(crate) use self::away_ctrl::AWAY_SUBSCRIBER_TIMING;
use self::away_ctrl::{AwayPairRequest, AwayUiController};
pub(in crate::app) use self::board_mode::BoardViewMode;
use self::board_mode::{BoardModeState, PendingRemoteWorkspaceSelect};
pub(super) use self::file_upload::{OriginalPastedPath, paint_drop_hint};
use self::home_ctrl::{HomeUiState, HomeWorkerEvent, HomeWorkerOp, execute_home_worker_op, stop_home_arc};
use self::prompt::{CachedSyncLink, RemoteMirrorState};
use self::ui::SyncDraft;
use super::HorizonApp;

pub(super) const SYNC_PANEL_ID_BASE: u64 = 1 << 62;
pub(super) const NOTICE_TTL: Duration = Duration::from_secs(10);
pub(super) const SUMMARY_POLL: Duration = Duration::from_millis(120);
pub(super) const POLL_STEP: Duration = Duration::from_millis(35);
pub(super) const RECONN_MIN: Duration = Duration::from_millis(400);
pub(super) const RECONN_MAX: Duration = Duration::from_secs(10);

pub(super) type PanelKey = (String, String);
type OldPair = (Option<SyncPublisher>, Option<SyncSubscriber>);
type OriginBadge = (String, String, bool);
type MirrorEntry = (PanelId, bool, Option<(u64, u64)>);
type CtrlMsg = (Option<Context>, CtrlOp);

pub(in crate::app::sync) enum CtrlOp {
    Configure(u64, OldPair, PathBuf, Box<Config>, Option<Zeroizing<String>>),
    PairAwayHome(u64, OldPair, PathBuf, Box<Config>, Box<AwayPairRequest>),
    SaveToken(u64, PathBuf, Zeroizing<String>, Option<Box<Config>>),
    SaveHomeToken(u64, PathBuf, String, Zeroizing<String>),
    StartFallbackPublisher(u64, PathBuf, Box<Config>),
    Unpair(u64, OldPair, PathBuf),
    Home(HomeWorkerOp),
    UnpairAwayHome(u64, OldPair, PathBuf, String, Box<Config>),
    StopOnly(OldPair),
    Shutdown(OldPair, Option<Arc<Mutex<SyncHomeService>>>, SyncSender<()>),
    #[cfg(test)]
    HoldUntil(Receiver<()>),
}

enum CtrlEvent {
    Configured(u64, OldPair, bool, Option<String>, Option<(String, String)>),
    AwayPairStarted(u64, Option<SyncSubscriber>, AwayPairEndpoint, Option<String>),
    TokenSaved(u64, Option<SyncPublisher>, Option<String>),
    FallbackPublisherStarted(u64, Option<SyncPublisher>, Option<String>),
    Home(HomeWorkerEvent),
}

#[derive(Default)]
pub(super) struct SyncController {
    cfg_gen: (PathBuf, Option<u64>, u64),
    session_key: Option<(Option<String>, bool)>,
    flags: [bool; 5],
    fallback_pub_dispatched: bool,
    pending_identity_persist: Option<(String, String)>,
    worker: (Option<Sender<CtrlMsg>>, Option<Receiver<CtrlEvent>>),
    home_service: Option<Arc<Mutex<SyncHomeService>>>,
    home_agent_models: Option<horizon_core::sync::AgentModelReader>,
    pub(in crate::app::sync) home: HomeUiState,
    pub_sub: OldPair,
    cursors: (u64, Option<u64>, Option<Instant>, Option<String>),
    cached_summary: Option<SyncBoardSummary>,
    ws_map: HashMap<PanelKey, WorkspaceId>,
    ws_owners: HashMap<WorkspaceId, PanelKey>,
    panels: HashMap<PanelKey, MirrorEntry>,
    origins: HashMap<PanelId, OriginBadge>,
    remote_state: HashMap<PanelId, RemoteMirrorState>,
    remote_owner_link_count: usize,
    owner_links: HashMap<PanelId, CachedSyncLink>,
    owner_links_dirty: bool,
    published_owners: HashMap<PanelId, (String, u64)>,
    published_briefs: HashMap<String, (horizon_core::agent_work::AgentBrief, Instant)>,
    published_prompt_details: HashMap<String, (horizon_core::agent_work::PromptDetail, Instant)>,
    available_browser_engines: Option<Vec<i32>>,
    remote_attention_version: u64,
    prompt_replies: HashMap<PanelId, String>,
    dismissed: HashSet<PanelKey>,
    dismissed_hydrated: bool,
    board_mode: BoardModeState,
    visible: Vec<SyncPanelRef>,
    browser_watches: Vec<SyncBrowserWatchTarget>,
    device_watches: Vec<SyncDeviceWatchTarget>,
    conversation_subs: Vec<SyncPanelRef>,
    inputs: (Option<String>, HashSet<u64>),
    notice: Option<(String, Instant)>,
    status_error: Option<String>,
    had_live_remote_session: bool,
    draft: SyncDraft,
    away: AwayUiController,
    home_fit_leases: HashMap<PanelId, actions::HomeFitLease>,
    model_switches: Vec<actions::ModelSwitchJob>,
    local_agent_models: Option<horizon_core::sync::AgentModelCache>,
    pub(in crate::app) local_model_changes: HashMap<PanelId, horizon_core::ModelChangeState>,
    file_opens: file_open::MirrorFileOpens,
    file_uploads: file_upload::MirrorFileUploads,
    #[cfg(test)]
    pub(in crate::app) test_agent_catalogs: Vec<horizon_core::sync::SyncAgentModelCatalog>,
    away_fitted_panels: HashMap<PanelId, actions::AwayFitLease>,
    remote_panel_sizes: HashMap<PanelId, [f32; 2]>,
    geometry_holds: geometry_hold::GeometryHolds,
    remote_tidy: Option<actions::RemoteTidy>,
    pending_remote_workspace_select: Option<PendingRemoteWorkspaceSelect>,
    pub(in crate::app) pending_home_start: super::welcome::PendingHomeStartQueue,
}

impl SyncController {
    /// Whether a model switch job is currently active for `panel_id`.
    pub(in crate::app) fn has_active_model_switch(&self, panel_id: PanelId) -> bool {
        self.model_switches.iter().any(|job| job.panel_id() == panel_id)
    }

    /// Cached list of locally available Sync v2 browser engine wire values,
    /// computed once per controller from `BackendKind::availability`.
    pub(in crate::app::sync) fn available_browser_engines(&mut self) -> Vec<i32> {
        self.available_browser_engines
            .get_or_insert_with(horizon_core::browser::available_sync_browser_engines)
            .clone()
    }

    #[cfg(test)]
    pub(in crate::app::sync) fn set_available_browser_engines_for_tests(&mut self, engines: Vec<i32>) {
        self.available_browser_engines = Some(engines);
    }

    /// Start the background local agent model catalog reader when Device Sync
    /// home mode is not active.
    pub(in crate::app) fn ensure_local_agent_models(&mut self) {
        #[cfg(not(test))]
        if self.home_service.is_none() && !self.home.is_starting() && self.local_agent_models.is_none() {
            self.local_agent_models = Some(horizon_core::sync::AgentModelCache::start());
        }
        #[cfg(test)]
        let _ = self;
    }

    /// The model catalog of one agent kind that this home publishes.
    ///
    /// In Device Sync home mode, reads directly from the home publisher's
    /// lock-isolated [`horizon_core::sync::AgentModelReader`] outside
    /// `Mutex<SyncHomeService>`, so a contended home-service lock is never
    /// misread as an absent catalog.
    pub(in crate::app) fn agent_model_catalog(
        &self,
        kind: horizon_core::sync::SyncPanelKind,
    ) -> Option<horizon_core::sync::SyncAgentModelCatalog> {
        #[cfg(test)]
        if let Some(catalog) = self.test_agent_catalogs.iter().find(|c| c.kind == kind as i32) {
            return Some(catalog.clone());
        }
        if self.home_service.is_some() {
            return self.home_agent_models.as_ref().and_then(|reader| reader.catalog(kind));
        }
        self.pub_sub
            .0
            .as_ref()
            .and_then(|publisher| publisher.agent_model_catalog(kind))
            .or_else(|| self.local_agent_models.as_ref()?.catalog(kind))
    }

    pub(in crate::app) fn remote_workspace_key(&self, ws_id: WorkspaceId) -> Option<PanelKey> {
        self.ws_map
            .iter()
            .find_map(|(key, &id)| (id == ws_id).then(|| key.clone()))
    }

    pub(in crate::app) fn mirror_workspace_id(&self, node_id: &str, remote_ws_id: &str) -> Option<WorkspaceId> {
        self.ws_map.get(&(node_id.to_owned(), remote_ws_id.to_owned())).copied()
    }

    pub(in crate::app) fn set_notice(&mut self, message: String, now: Instant) {
        self.notice = Some((message, now + NOTICE_TTL));
    }

    pub(in crate::app) fn remote_panel_key(&self, panel_id: PanelId) -> Option<PanelKey> {
        self.panels
            .iter()
            .find_map(|(key, &(pid, _, _))| (pid == panel_id).then(|| key.clone()))
    }

    pub(in crate::app) fn subscriber(&self) -> Option<&SyncSubscriber> {
        self.pub_sub.1.as_ref()
    }

    /// Whether this device is connected and the last board summary shows the
    /// home `node_id` online, so a board action can reach it now.
    pub(in crate::app) fn home_node_reachable(&self, node_id: &str) -> bool {
        self.pub_sub.1.as_ref().is_some_and(SyncSubscriber::is_online)
            && self
                .cached_summary
                .as_ref()
                .is_some_and(|summary| summary.nodes.iter().any(|node| node.node_id == node_id && node.online))
    }

    pub(in crate::app) fn is_mirror_workspace(&self, ws_id: WorkspaceId) -> bool {
        self.ws_map.values().any(|&id| id == ws_id)
    }

    pub(in crate::app) fn is_mirror_panel(&self, panel_id: PanelId) -> bool {
        self.origins.contains_key(&panel_id) || self.remote_state.contains_key(&panel_id)
    }

    pub(in crate::app) fn mirror_origin_device_name(&self, panel_id: PanelId) -> Option<&str> {
        self.origins
            .get(&panel_id)
            .map(|(_, chip, _)| ui::origin_display_text(chip))
    }

    pub(in crate::app) fn is_away_panel_fitted(&self, panel_id: PanelId) -> bool {
        self.away_fitted_panels.contains_key(&panel_id)
    }

    /// Keep the local layout of `panels` while the user drags or resizes them on this device.
    pub(in crate::app) fn note_geometry_gesture(&mut self, panels: &[PanelId], now: Instant) {
        for &panel_id in panels {
            self.geometry_holds.note_gesture(panel_id, now);
        }
    }

    /// End a drag or resize on `panels` and keep their layout until the home confirms it.
    pub(in crate::app) fn release_geometry_gesture(&mut self, panels: &[PanelId], now: Instant) {
        for &panel_id in panels {
            self.geometry_holds.release_gesture(panel_id, now);
        }
    }

    pub(in crate::app) fn has_active_home_fit_lease(&self, panel_id: PanelId) -> bool {
        self.home_fit_leases.contains_key(&panel_id)
    }

    #[cfg(test)]
    pub(in crate::app) fn test_input_record_count(&self) -> usize {
        self.pub_sub.1.as_ref().map_or(0, |sub| sub.input_records().len())
    }

    #[cfg(test)]
    pub(in crate::app) fn set_test_subscriber(&mut self, sub: SyncSubscriber) {
        self.pub_sub.1 = Some(sub);
    }

    pub(in crate::app) fn remote_machines(&self, local_nid: &str) -> Vec<SyncMachineSummary> {
        let Some(summary) = &self.cached_summary else {
            return Vec::new();
        };
        summary
            .machines
            .iter()
            .filter(|m| m.node_id != local_nid)
            .cloned()
            .collect()
    }

    /// Panel kinds of the agents that the home `node_id` reports as installed (it reads a model catalog only from an
    /// agent that it can run).
    pub(in crate::app) fn home_agent_kinds(&self, node_id: &str) -> Vec<i32> {
        self.cached_summary.as_ref().map_or_else(Vec::new, |summary| {
            summary
                .agent_models
                .iter()
                .filter(|catalog| catalog.node_id == node_id)
                .map(|catalog| catalog.kind)
                .collect()
        })
    }

    pub(in crate::app) fn remote_node_display_name_str<'a>(&'a self, node_id: &'a str) -> &'a str {
        self.cached_summary
            .as_ref()
            .and_then(|sum| sum.nodes.iter().find(|n| n.node_id == node_id))
            .map(|n| n.display_name.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or(node_id)
    }

    pub(in crate::app) fn remote_node_display_name(&self, node_id: &str) -> String {
        self.remote_node_display_name_str(node_id).to_string()
    }

    #[cfg(test)]
    pub(in crate::app) fn set_cached_summary_for_test(&mut self, summary: SyncBoardSummary) {
        self.cached_summary = Some(summary);
    }

    #[cfg(test)]
    pub(in crate::app) fn set_awaiting_home_for_test(&mut self, home_id: &str) {
        self.board_mode.awaiting_home = Some(home_id.to_owned());
    }

    fn is_online(&self) -> bool {
        if let Some(home) = &self.home_service {
            return home
                .try_lock()
                .map_or_else(|_| self.home.service_online(), |svc| svc.is_online());
        }
        self.pub_sub.1.as_ref().is_some_and(SyncSubscriber::is_online)
            || (self.pub_sub.1.is_none() && self.pub_sub.0.as_ref().is_some_and(SyncPublisher::is_online))
    }

    pub(super) fn active_error(&self) -> Option<String> {
        if let Some(home) = &self.home_service {
            return self.status_error.clone().or_else(|| {
                home.try_lock()
                    .map_or_else(|_| self.home.service_error(), |svc| svc.last_error())
            });
        }
        self.status_error
            .clone()
            .or_else(|| self.pub_sub.1.as_ref().and_then(SyncSubscriber::last_error))
            .or_else(|| self.pub_sub.0.as_ref().and_then(SyncPublisher::last_error))
    }

    pub(super) fn active_failure(&self) -> Option<SyncConnectionFailure> {
        if self.status_error.is_some() || self.home_service.is_some() {
            return None;
        }
        self.pub_sub.1.as_ref().and_then(SyncSubscriber::last_failure)
    }

    pub(super) fn home_status_snapshot(&self) -> (bool, usize, bool) {
        let Some(home) = &self.home_service else {
            return (false, 0, true);
        };
        home.try_lock().map_or_else(
            |_| {
                (
                    true,
                    self.home.online_device_count(),
                    self.home.snapshot.as_ref().is_none_or(|s| s.tailscale_online),
                )
            },
            |guard| {
                (
                    true,
                    guard.online_away_device_count(),
                    guard.tailnet_state().tailscale_online,
                )
            },
        )
    }

    /// Snapshot of currently watched browser panel picture statuses on this
    /// home, without blocking. Returns `None` when the home service lock is busy.
    pub(super) fn home_browser_pictures(&self) -> Option<Vec<HomeBrowserPicture>> {
        if let Some(home) = &self.home_service {
            return match home.try_lock() {
                Ok(guard) => Some(guard.browser_pictures()),
                Err(std::sync::TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner().browser_pictures()),
                Err(std::sync::TryLockError::WouldBlock) => None,
            };
        }
        Some(
            self.pub_sub
                .0
                .as_ref()
                .map_or_else(Vec::new, SyncPublisher::browser_pictures),
        )
    }

    /// Snapshot of currently watched device panel picture statuses on this
    /// home, without blocking. Returns `None` when the home service lock is busy.
    pub(super) fn home_device_pictures(&self) -> Option<Vec<HomeDevicePicture>> {
        if let Some(home) = &self.home_service {
            return match home.try_lock() {
                Ok(guard) => Some(guard.device_pictures()),
                Err(std::sync::TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner().device_pictures()),
                Err(std::sync::TryLockError::WouldBlock) => None,
            };
        }
        Some(
            self.pub_sub
                .0
                .as_ref()
                .map_or_else(Vec::new, SyncPublisher::device_pictures),
        )
    }

    fn has_active_runtime(&self) -> bool {
        self.home_service.is_some()
            || self.home.is_starting()
            || self.flags[0]
            || self.pub_sub.0.is_some()
            || self.pub_sub.1.is_some()
            || !self.panels.is_empty()
    }

    pub(in crate::app::sync) fn send_op(&mut self, ctx: Option<&Context>, op: CtrlOp) -> bool {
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
        self.home.clear_inflight_flags();
        (self.cfg_gen.1, self.flags[2], self.cursors.1) = (Some(cfg.sync.fingerprint()), false, None);
        self.fallback_pub_dispatched = false;
        self.pending_identity_persist = None;
        (
            self.dismissed,
            self.visible,
            self.browser_watches,
            self.device_watches,
            self.conversation_subs,
        ) = Default::default();
        self.dismissed_hydrated = false;
        actions::release_away_fit_leases_with_sub(self.pub_sub.1.as_ref(), &mut self.away_fitted_panels);
        self.had_live_remote_session = false;
        let old = (self.pub_sub.0.take(), self.pub_sub.1.take());
        let (g, root, b_cfg) = (self.cfg_gen.2, self.cfg_gen.0.clone(), Box::new(cfg.clone()));
        self.flags[0] = self.send_op(Some(ctx), CtrlOp::Configure(g, old, root, b_cfg, pairing));
    }

    fn dispatch_unpair(&mut self, board: &mut Board, ctx: &Context) {
        self.cfg_gen.2 = self.cfg_gen.2.wrapping_add(1);
        self.home.clear_inflight_flags();
        self.clear_mirrors(board);
        self.dismissed.clear();
        self.dismissed_hydrated = false;
        self.had_live_remote_session = false;
        self.board_mode.reset_to_local();
        (self.cached_summary, self.flags[1], self.flags[2]) = (None, false, false);
        self.fallback_pub_dispatched = false;
        self.pending_identity_persist = None;
        let old = (self.pub_sub.0.take(), self.pub_sub.1.take());
        let op = CtrlOp::Unpair(self.cfg_gen.2, old, self.cfg_gen.0.clone());
        self.flags[0] = self.send_op(Some(ctx), op);
    }

    pub(super) fn shutdown_bounded(&mut self, board: &mut Board, timeout: Duration) {
        self.clear_mirrors(board);
        let old = (self.pub_sub.0.take(), self.pub_sub.1.take());
        let old_home = self.take_home_service();
        if let Some(tx) = self.worker.0.take() {
            let (ack_tx, ack_rx) = sync_channel(1);
            if tx.send((None, CtrlOp::Shutdown(old, old_home, ack_tx))).is_ok() {
                let _ = ack_rx.recv_timeout(timeout);
            }
        } else {
            stop_old_pair(old);
            stop_home_arc(old_home);
        }
    }

    pub(super) fn clear_mirrors(&mut self, board: &mut Board) {
        self.remote_tidy = None;
        actions::release_away_fit_leases_with_sub(self.pub_sub.1.as_ref(), &mut self.away_fitted_panels);
        for ((nid, pid), &(panel_id, _, _)) in &self.panels {
            if let Some(sub) = &self.pub_sub.1
                && let Some(mirror) = board
                    .panel(panel_id)
                    .and_then(horizon_core::Panel::device)
                    .and_then(horizon_core::DevicePanelState::sync_mirror)
            {
                sub.unregister_device_mirror(nid, pid, mirror);
            }
            board.close_panel(panel_id);
        }
        let _ = reconcile::prune_all_remote_workspaces(&mut self.ws_map, &mut self.ws_owners, board);
        let had_remote = !self.remote_state.is_empty();
        (
            self.panels,
            self.origins,
            self.remote_state,
            self.prompt_replies,
            self.visible,
            self.browser_watches,
            self.device_watches,
            self.conversation_subs,
        ) = Default::default();
        self.remote_owner_link_count = 0;
        self.owner_links.clear();
        self.owner_links_dirty = false;
        self.remote_panel_sizes.clear();
        self.geometry_holds.clear();
        if had_remote {
            self.remote_attention_version = self.remote_attention_version.wrapping_add(1);
        }
    }

    pub(super) fn reap_closed(&mut self, board: &mut Board) -> bool {
        let mut changed = false;
        let mut newly_dismissed = Vec::new();
        let mut released = Vec::new();
        let mut closed_ids = Vec::new();
        let (origins, dis) = (&mut self.origins, &mut self.dismissed);
        self.panels.retain(|k, &mut (pid, _, _)| {
            board.panel(pid).is_some() || {
                origins.remove(&pid);
                self.remote_panel_sizes.remove(&pid);
                if let Some(entry) = self.away_fitted_panels.remove(&pid) {
                    released.push(entry);
                }
                if dis.insert(k.clone()) {
                    newly_dismissed.push(k.clone());
                }
                closed_ids.push(pid);
                changed = true;
                false
            }
        });
        if let Some(sub) = &self.pub_sub.1 {
            for (nid, pid) in &newly_dismissed {
                let _ = sub.dismiss_panel(nid, pid);
            }
            for lease in released {
                let _ = sub.send_board_action(
                    &lease.node_id,
                    horizon_core::sync::SyncBoardAction {
                        action: Some(horizon_core::sync::SyncBoardActionKind::FitPanel(
                            horizon_core::sync::SyncFitPanelAction {
                                panel_id: lease.remote_panel_id,
                                rows: 0,
                                cols: 0,
                                release: true,
                            },
                        )),
                    },
                );
            }
        }
        for pid in closed_ids {
            changed |= self.remove_remote_state(pid);
        }
        self.rebuild_owner_links_if_dirty();
        let prev_ws_len = self.ws_map.len();
        self.ws_map.retain(|_, &mut id| {
            board.workspace(id).is_some() || {
                self.ws_owners.remove(&id);
                false
            }
        });
        self.ws_owners.retain(|&id, _| board.workspace(id).is_some());
        changed || self.ws_map.len() != prev_ws_len
    }

    fn drain_events(&mut self) {
        while let Some(evt) = self.worker.1.as_ref().and_then(|rx| rx.try_recv().ok()) {
            match evt {
                CtrlEvent::Configured(g, pair, has_tok, err, pinned) if g == self.cfg_gen.2 => {
                    self.inputs.1.clear();
                    for r in pair.1.as_ref().map(SyncSubscriber::input_records).unwrap_or_default() {
                        let _ = r.outcome.map(|_| self.inputs.1.insert(r.input_seq));
                    }
                    self.dismissed = pair
                        .1
                        .as_ref()
                        .map(SyncSubscriber::dismissed_panels)
                        .unwrap_or_default()
                        .into_iter()
                        .collect();
                    self.dismissed_hydrated = true;
                    (self.flags[0], self.flags[1], self.status_error) = (false, has_tok, err);
                    (self.pub_sub, self.cursors.1) = (pair, None);
                    if let Some(id_pair) = pinned {
                        self.pending_identity_persist = Some(id_pair);
                    }
                }
                CtrlEvent::Configured(_, pair, _, _, _) => stop_old_pair(pair),
                CtrlEvent::AwayPairStarted(g, sub_opt, endpoint, err) if g == self.cfg_gen.2 => {
                    self.flags[0] = false;
                    self.inputs.1.clear();
                    if let Some(pending) = &mut self.away.pending_pair {
                        pending.endpoint = endpoint;
                    }
                    if let Some(msg) = err {
                        self.away.pending_pair = None;
                        self.away.draft.form_error = Some(msg);
                    } else {
                        self.dismissed = sub_opt
                            .as_ref()
                            .map(SyncSubscriber::dismissed_panels)
                            .unwrap_or_default()
                            .into_iter()
                            .collect();
                        self.dismissed_hydrated = true;
                        (self.pub_sub, self.cursors.1) = ((None, sub_opt), None);
                    }
                }
                CtrlEvent::AwayPairStarted(_, sub_opt, _, _) => stop_old_pair((None, sub_opt)),
                CtrlEvent::TokenSaved(g, maybe_pub, err) => {
                    if g == self.cfg_gen.2 {
                        if let Some(msg) = err {
                            self.status_error = Some(msg);
                        } else {
                            self.flags[1] = true;
                        }
                        if let Some(p) = maybe_pub
                            && self.pub_sub.0.is_none()
                        {
                            self.pub_sub.0 = Some(p);
                            self.cursors.1 = None;
                        }
                    }
                }
                CtrlEvent::FallbackPublisherStarted(g, maybe_pub, err) => {
                    if g == self.cfg_gen.2 {
                        if let Some(msg) = err {
                            self.status_error = Some(msg);
                        }
                        if let Some(p) = maybe_pub
                            && self.pub_sub.0.is_none()
                        {
                            self.pub_sub.0 = Some(p);
                            self.cursors.1 = None;
                        }
                    }
                }
                CtrlEvent::Home(home_evt) => self.handle_home_event(home_evt),
            }
        }
    }
}

impl Drop for SyncController {
    fn drop(&mut self) {
        actions::release_away_fit_leases_with_sub(self.pub_sub.1.as_ref(), &mut self.away_fitted_panels);
        let old = (self.pub_sub.0.take(), self.pub_sub.1.take());
        let old_home = self.take_home_service();
        if let Some(tx) = self.worker.0.take() {
            let _ = tx.send((None, CtrlOp::Shutdown(old, old_home, sync_channel(1).0)));
        }
    }
}

fn stop_old_pair((a, b): OldPair) {
    let d = Duration::from_millis(800);
    let _ = (a.map(|mut p| p.shutdown(d)), b.map(|mut s| s.shutdown(d)));
}

fn run_ctrl_worker(cmd_rx: &Receiver<(Option<Context>, CtrlOp)>, evt_tx: &Sender<CtrlEvent>) {
    SyncConfig::warm_machine_id_cache();
    while let Ok((ctx, op)) = cmd_rx.recv() {
        match op {
            CtrlOp::Configure(g, old, root, cfg, pairing) => {
                stop_old_pair(old);
                let (pair, has_tok, err, pinned) = start_pair(&root, &cfg, pairing);
                let _ = evt_tx.send(CtrlEvent::Configured(g, pair, has_tok, err, pinned));
            }
            CtrlOp::PairAwayHome(g, old, root, cfg, req) => {
                stop_old_pair(old);
                let (sub_opt, outcome, err) = start_away_pair(&root, &cfg, &req, AWAY_SUBSCRIBER_TIMING);
                let _ = evt_tx.send(CtrlEvent::AwayPairStarted(g, sub_opt, outcome, err));
            }
            CtrlOp::SaveToken(g, root, token, maybe_pub_cfg) => {
                let mut err = Config::write_sync_token(&root, false, &token)
                    .err()
                    .map(|e| e.to_string());
                let started_pub =
                    maybe_pub_cfg.and_then(|cfg| match start_publisher_for_config(&root, &cfg, &token, true) {
                        Ok(p) => Some(p),
                        Err(e) => {
                            err.get_or_insert(e);
                            None
                        }
                    });
                let _ = evt_tx.send(CtrlEvent::TokenSaved(g, started_pub, err));
            }
            CtrlOp::SaveHomeToken(g, root, home_id, token) => {
                let err = Config::write_home_sync_token(&root, &home_id, &token)
                    .err()
                    .map(|e| e.to_string());
                let _ = evt_tx.send(CtrlEvent::TokenSaved(g, None, err));
            }
            CtrlOp::StartFallbackPublisher(g, root, cfg) => {
                let (started_pub, err) = match Config::read_sync_token(&root, false) {
                    Ok(Some(tok)) => match start_publisher_for_config(&root, &cfg, &tok, true) {
                        Ok(p) => (Some(p), None),
                        Err(e) => (None, Some(e)),
                    },
                    Ok(None) => (None, None),
                    Err(e) => (None, Some(e.to_string())),
                };
                let _ = evt_tx.send(CtrlEvent::FallbackPublisherStarted(g, started_pub, err));
            }
            CtrlOp::Unpair(g, old, root) => {
                stop_old_pair(old);
                let msg = Config::delete_sync_token(&root, false).err().map(|e| e.to_string());
                let _ = evt_tx.send(CtrlEvent::Configured(g, (None, None), false, msg, None));
            }
            CtrlOp::Home(home_op) => {
                if let Some(evt) = execute_home_worker_op(home_op) {
                    let _ = evt_tx.send(CtrlEvent::Home(evt));
                }
            }
            CtrlOp::UnpairAwayHome(g, old, root, home_id, next_cfg) => {
                stop_old_pair(old);
                let (pair, has_tok, err, pinned) = away_ctrl::run_unpair_away_home(&root, &home_id, &next_cfg);
                let _ = evt_tx.send(CtrlEvent::Configured(g, pair, has_tok, err, pinned));
            }
            CtrlOp::StopOnly(old) => stop_old_pair(old),
            CtrlOp::Shutdown(old, old_home, ack) => {
                stop_old_pair(old);
                stop_home_arc(old_home);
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

fn start_publisher_for_config(
    root: &Path,
    cfg: &Config,
    tok: &str,
    stop_on_identity_mismatch: bool,
) -> Result<SyncPublisher, String> {
    let sc = &cfg.sync;
    let url = sc.effective_hub_url();
    let (nid, did, name) = sc.effective_identity();
    let env_d = std::env::var("HORIZON_SYNC_NODE_DEVICE_ID").ok();
    let p_dev = env_d.filter(|s| !s.trim().is_empty()).unwrap_or(did);
    let mut p_cfg = SyncPublisherConfig::new(&url, tok, &p_dev, &nid, &name);
    (p_cfg.poll_interval, p_cfg.reconnect_min, p_cfg.reconnect_max) = (POLL_STEP, RECONN_MIN, RECONN_MAX);
    p_cfg.stop_on_identity_mismatch = stop_on_identity_mismatch;
    p_cfg.device_mirror = sc.device_mirror;
    p_cfg.horizon_root = Some(root.to_path_buf());
    p_cfg.enable_conversation_sync = cfg.features.conversation_view;
    SyncPublisher::start(p_cfg).map_err(|e| e.to_string())
}

pub(super) type StartPairResult = (OldPair, bool, Option<String>, Option<(String, String)>);

fn preserve_legacy_paired_identity(cfg: &Config) -> (Config, Option<(String, String)>) {
    let (node_env, dev_env) = SyncConfig::identity_env_overrides();
    let need_node = !node_env && cfg.sync.node_id.trim().is_empty();
    let need_dev = !dev_env && cfg.sync.device_id.trim().is_empty();
    if !need_node && !need_dev {
        return (cfg.clone(), None);
    }
    let (legacy_node, legacy_dev) = cfg.sync.legacy_default_identity();
    let mut pinned = cfg.clone();
    if need_node {
        pinned.sync.node_id = legacy_node;
    }
    if need_dev {
        pinned.sync.device_id = legacy_dev;
    }
    let pair = (pinned.sync.node_id.clone(), pinned.sync.device_id.clone());
    (pinned, Some(pair))
}

/// A device with full access shows the same panels as its home: each
/// subscriber start reopens the mirrors hidden here, those that an older
/// build hid and those closed while the home was offline. Each path that
/// starts a subscriber from the saved configuration calls this.
pub(super) fn reopen_hidden_mirrors_on_full_device(sub: &SyncSubscriber, role: SyncDeviceRole) {
    if role == SyncDeviceRole::Full {
        let _ = sub.reopen_all_panels();
    }
}

fn start_pair(root: &Path, cfg: &Config, code: Option<Zeroizing<String>>) -> StartPairResult {
    SyncConfig::warm_machine_id_cache();
    match cfg.sync.mode {
        SyncMode::Away => return away_ctrl::start_away_configured_pair(root, cfg),
        SyncMode::Home => return ((None, None), false, None, None),
        SyncMode::Off => {}
    }
    let sc = &cfg.sync;
    let url = sc.effective_hub_url();
    if !sc.effective_enabled() || url.is_empty() {
        let saved = Config::read_sync_token(root, false).ok().flatten();
        return ((None, None), saved.is_some(), None, None);
    }
    let sub_res = Config::read_sync_token(root, false);
    let (sub_tok, pub_tok) = match sub_res.and_then(|s| Ok((s, Config::read_sync_token(root, true)?))) {
        Ok(pair) => pair,
        Err(e) => return ((None, None), false, Some(e.to_string()), None),
    };
    let c_opt = code.filter(|c| !c.trim().is_empty());
    let has_tok = sub_tok.is_some() || pub_tok.is_some();
    let (eff_cfg, pinned_id) = if has_tok && c_opt.is_none() {
        preserve_legacy_paired_identity(cfg)
    } else {
        (cfg.clone(), None)
    };
    let eff_sc = &eff_cfg.sync;
    let (nid, did, name) = eff_sc.effective_identity();
    let (mut err, mut p_out, mut s_out) = (None, None, None);
    let allow_publish = eff_sc.publish_local && eff_sc.device_role() == SyncDeviceRole::Full;
    let fb_pub = (!eff_sc.subscribe_remote && c_opt.is_none())
        .then_some(sub_tok.as_ref())
        .flatten();
    if let Some(tok) = pub_tok.as_ref().or(fb_pub).filter(|_| allow_publish) {
        p_out = start_publisher_for_config(root, &eff_cfg, tok, false)
            .inspect_err(|e| err = Some(e.clone()))
            .ok();
    }
    if eff_sc.subscribe_remote {
        let c_auth = c_opt.map(|c| SyncSubscriberAuth::pairing_code(c.trim()));
        if let Some(auth) = c_auth.or_else(|| sub_tok.as_ref().map(|t| SyncSubscriberAuth::bearer(t))) {
            let db = root.join(format!("sync-cache-{did}.sqlite"));
            let mut s_cfg = SyncSubscriberConfig::new(&url, auth, db, &did, &name, eff_sc.device_role());
            s_cfg.horizon_root = Some(root.to_path_buf());
            s_cfg.allow_browser_video_h264 = horizon_core::sync::browser_video_codec_allows_h264(eff_sc.device_mirror);
            if allow_publish {
                s_cfg.node_id.clone_from(&nid);
            }
            (s_cfg.poll_interval, s_cfg.reconnect_min, s_cfg.reconnect_max) = (POLL_STEP, RECONN_MIN, RECONN_MAX);
            s_cfg.enable_conversation_sync = eff_cfg.features.conversation_view;
            let r = SyncSubscriber::start(s_cfg);
            s_out = r.inspect_err(|e| err = Some(e.to_string())).ok();
            if let Some(sub) = &s_out {
                reopen_hidden_mirrors_on_full_device(sub, eff_sc.device_role());
            }
        }
    } else if c_opt.is_some() {
        err = Some("Enable Mirror remote while redeeming a pairing code".into());
    }
    ((p_out, s_out), has_tok, err, pinned_id)
}

impl HorizonApp {
    pub(super) fn poll_sync(&mut self, ctx: &Context, had_panel_output: bool) -> bool {
        if !self.sync.flags[3] {
            self.sync.away.stop_popover_polls();
        }
        if let Some(changed) = self.poll_home_mode(ctx, had_panel_output) {
            return changed;
        }
        let sc = &self.template_config.sync;
        let active_cfg = sc.effective_enabled() && sc.mode != SyncMode::Home && sc.is_configured();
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
            self.reset_sync_session_state(s_key);
        }
        let fp = cfg.sync.fingerprint();
        if self.sync.away.pending_pair.is_none() && self.sync.cfg_gen.1 != Some(fp) {
            if !active_cfg || (cfg.sync.mode == SyncMode::Off && !cfg.sync.subscribe_remote) {
                self.sync.clear_mirrors(&mut self.board);
                self.sync.cached_summary = None;
                self.sync.board_mode.reset_to_local();
                self.sync.had_live_remote_session = false;
            }
            if active_cfg || self.sync.has_active_runtime() {
                self.sync.dispatch_configure(&cfg, None, ctx);
            } else {
                self.sync.cfg_gen.1 = Some(fp);
            }
        }
        self.sync.drain_events();
        self.poll_away_pair_progress(ctx);
        if let Some((nid, did)) = self.sync.pending_identity_persist.take() {
            let mut next = self.template_config.clone();
            if next.sync.node_id.trim().is_empty() {
                next.sync.node_id = nid;
            }
            if next.sync.device_id.trim().is_empty() {
                next.sync.device_id = did;
            }
            self.sync.cfg_gen.1 = Some(next.sync.fingerprint());
            self.template_config = next.clone();
            self.sync.draft = SyncDraft::from_config(&next);
            self.settings_io.save_config(self.config_path.clone(), next);
        }
        let cfg = self.template_config.clone();
        self.capture_current_board_mode_view();
        let mut changed = self.reap_closed_sync_mirrors();
        changed |= self.poll_inbound_board_actions(ctx);
        if self.sync.pub_sub.0.is_some() && self.startup_receiver.is_none() {
            match (self.next_sync_catalog(), &self.sync.pub_sub.0) {
                (Some(cat), Some(p)) => p.set_catalog(cat),
                (None, Some(p)) if had_panel_output => p.notify_output(),
                _ => {}
            }
        }
        changed |= self.poll_sync_sub(&cfg, ctx);
        self.advance_pending_home_start(ctx, Instant::now(), None);
        self.advance_mirror_file_uploads(ctx);
        self.advance_mirror_file_opens(ctx);
        if self.sync.notice.as_ref().is_some_and(|(_, u)| Instant::now() >= *u) {
            self.sync.notice = None;
        }
        if self.sync.flags[0]
            || self.sync.pub_sub.0.is_some()
            || self.sync.pub_sub.1.is_some()
            || self.sync.pending_home_start.is_pending()
        {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        changed
    }

    fn reset_sync_session_state(&mut self, s_key: (Option<String>, bool)) {
        self.sync.session_key = Some(s_key);
        let had_remote = !self.sync.remote_state.is_empty();
        (
            self.sync.ws_map,
            self.sync.ws_owners,
            self.sync.panels,
            self.sync.origins,
            self.sync.remote_state,
            self.sync.prompt_replies,
        ) = Default::default();
        self.sync.remote_owner_link_count = 0;
        self.sync.owner_links.clear();
        self.sync.owner_links_dirty = false;
        self.sync.published_owners.clear();
        if had_remote {
            self.sync.remote_attention_version = self.sync.remote_attention_version.wrapping_add(1);
            self.attention.bump_version();
        }
        self.sync.board_mode.reset_to_local();
        self.sync.pending_home_start.clear();
        self.sync.had_live_remote_session = false;
        self.sync.dismissed = self
            .sync
            .pub_sub
            .1
            .as_ref()
            .map(SyncSubscriber::dismissed_panels)
            .unwrap_or_default()
            .into_iter()
            .collect();
        self.sync.dismissed_hydrated = self.sync.pub_sub.1.is_some();
        (
            self.sync.visible,
            self.sync.browser_watches,
            self.sync.device_watches,
            self.sync.conversation_subs,
            self.sync.cursors.2,
        ) = Default::default();
    }

    pub(super) fn retry_sync_connection(&mut self, ctx: &Context) {
        if let Some(sub) = &self.sync.pub_sub.1 {
            sub.retry_now();
            ctx.request_repaint();
            return;
        }
        if self.template_config.sync.effective_enabled() && self.template_config.sync.is_configured() {
            let cfg = self.template_config.clone();
            self.sync.dispatch_configure(&cfg, None, ctx);
        }
    }

    pub(super) fn reap_closed_sync_mirrors(&mut self) -> bool {
        let att_before = self.sync.remote_attention_version();
        let changed = self.sync.reap_closed(&mut self.board);
        if changed {
            self.prune_stale_detached_sync_workspaces();
            if self.sync.remote_attention_version() != att_before {
                self.attention.bump_version();
            }
            self.sync_visible_and_paged_mirrors();
        }
        changed
    }

    pub(super) fn prune_stale_detached_sync_workspaces(&mut self) {
        self.detached_workspaces
            .retain(|local_id, _| self.board.workspace_id_by_local_id(local_id).is_some());
        self.pending_detached_window_position_restore
            .retain(|local_id| self.detached_workspaces.contains_key(local_id));
        for state in self.detached_workspaces.values_mut() {
            state
                .panel_screen_rects
                .retain(|panel_id, _| self.board.panel(*panel_id).is_some());
        }
    }
}

#[cfg(test)]
mod tests;
