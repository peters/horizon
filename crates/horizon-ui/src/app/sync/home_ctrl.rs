//! Off-UI-thread Home service worker execution and `SyncController` / `HorizonApp` dispatch (`W10a`).

mod state;

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::sync::{SyncHomeConfig, SyncHomeService, SyncInputOutcome};
use horizon_core::{Config, SyncConfig, SyncMode};

use self::state::{FLAG_AUTO_STARTED, FLAG_PENDING_OUTPUT, FLAG_REFRESHING, FLAG_SERVICE_ONLINE, FLAG_STARTING};
pub(in crate::app::sync) use self::state::{
    HomeStartOverrides, HomeStartedPayload, HomeUiState, HomeWorkerEvent, HomeWorkerOp,
};
use super::ui::{SyncDraft, SyncPopoverView};
use super::{CtrlOp, POLL_STEP, RECONN_MAX, RECONN_MIN, SyncController, stop_old_pair};
use crate::app::HorizonApp;
use crate::home_cli::format::HomeStatusView;

const POPOVER_REFRESH_INTERVAL: Duration = Duration::from_millis(700);
const BACKGROUND_REFRESH_INTERVAL: Duration = Duration::from_secs(2);
const HOME_STOP_TIMEOUT: Duration = Duration::from_millis(800);

pub(super) fn stop_home_arc(service: Option<Arc<Mutex<SyncHomeService>>>) {
    if let Some(svc) = service {
        svc.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .stop(HOME_STOP_TIMEOUT);
    }
}

pub(super) fn execute_home_worker_op(op: HomeWorkerOp) -> Option<HomeWorkerEvent> {
    match op {
        HomeWorkerOp::Start {
            generation,
            old_pair,
            old_home,
            root,
            cfg,
            overrides,
        } => {
            stop_old_pair(old_pair);
            stop_home_arc(old_home);
            let result = start_home_on_worker(&root, &cfg, &overrides);
            Some(HomeWorkerEvent::Started { generation, result })
        }
        HomeWorkerOp::Refresh { generation, service } => {
            let result = {
                let guard = service.lock().unwrap_or_else(PoisonError::into_inner);
                HomeStatusView::from_service(&guard)
            };
            Some(HomeWorkerEvent::Refreshed { generation, result })
        }
        HomeWorkerOp::Stop { service } => {
            stop_home_arc(Some(service));
            None
        }
        HomeWorkerOp::CompleteBoardAction {
            service,
            device_id,
            input_seq,
            outcome,
            detail,
        } => {
            service
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .complete_board_action(&device_id, input_seq, outcome, &detail);
            None
        }
    }
}

fn start_home_on_worker(
    root: &Path,
    cfg: &Config,
    overrides: &HomeStartOverrides,
) -> Result<HomeStartedPayload, String> {
    SyncConfig::warm_machine_id_cache();
    let (node_id, _did, display_name) = cfg.sync.effective_identity();
    let mut home_cfg = SyncHomeConfig::new(root.to_path_buf(), node_id, display_name).with_port(overrides.port);
    (home_cfg.poll_interval, home_cfg.reconnect_min, home_cfg.reconnect_max) = (POLL_STEP, RECONN_MIN, RECONN_MAX);
    if let Some(ips) = &overrides.tailnet_ips {
        home_cfg = home_cfg.with_tailnet_ips(ips.clone());
    }
    if let Some(dev_name) = &overrides.device_name {
        home_cfg = home_cfg.with_tailnet_metadata(dev_name.clone(), overrides.dns_name.clone());
    } else if overrides.dns_name.is_some() {
        home_cfg.tailnet_dns_name.clone_from(&overrides.dns_name);
    }
    let service = SyncHomeService::start(home_cfg).map_err(|e| e.to_string())?;
    let status = HomeStatusView::from_service(&service)?;
    Ok((Arc::new(Mutex::new(service)), status))
}

impl SyncController {
    #[must_use]
    pub(in crate::app::sync) fn is_home_mode_active(&self, cfg: &Config) -> bool {
        cfg.sync.mode == SyncMode::Home || self.home_service.is_some() || self.home.is_starting()
    }

    pub(super) fn handle_home_event(&mut self, event: HomeWorkerEvent) {
        match event {
            HomeWorkerEvent::Started { generation, result } => {
                if self.home.start_gen.is_none_or(|g| g == generation) {
                    self.home.start_gen = None;
                    self.home.set(FLAG_STARTING, false);
                }
                if generation != self.cfg_gen.2 {
                    if let Ok((svc, _)) = result {
                        let _ = self.send_op(None, CtrlOp::Home(HomeWorkerOp::Stop { service: svc }));
                    }
                    return;
                }
                self.home.set(FLAG_STARTING, false);
                match result {
                    Ok((service, status)) => {
                        self.status_error = None;
                        self.home.set(FLAG_SERVICE_ONLINE, true);
                        self.home.last_service_error = None;
                        self.home.snapshot = Some(status);
                        self.home.last_refresh = Some(Instant::now());
                        self.cursors.1 = None;
                        self.home_service = Some(service);
                    }
                    Err(err) => {
                        self.home.set(FLAG_SERVICE_ONLINE, false);
                        self.status_error = Some(err);
                    }
                }
            }
            HomeWorkerEvent::Refreshed { generation, result } => {
                if self.home.refresh_gen.is_none_or(|g| g == generation) {
                    self.home.refresh_gen = None;
                    self.home.set(FLAG_REFRESHING, false);
                }
                if generation == self.cfg_gen.2 {
                    self.home.set(FLAG_REFRESHING, false);
                    if let Ok(status) = result {
                        self.home.apply_snapshot(status);
                    }
                }
            }
        }
    }

    pub(in crate::app::sync) fn dispatch_start_home(&mut self, root: &Path, cfg: &Config, ctx: &Context) {
        self.cfg_gen.2 = self.cfg_gen.2.wrapping_add(1);
        self.cfg_gen.0 = root.to_path_buf();
        self.cfg_gen.1 = Some(cfg.sync.fingerprint());
        self.status_error = None;
        self.home.clear_inflight_flags();
        self.home.start_gen = Some(self.cfg_gen.2);
        self.home.set(FLAG_STARTING, true);
        self.home.set(FLAG_AUTO_STARTED, true);
        let old_pair = (self.pub_sub.0.take(), self.pub_sub.1.take());
        let old_home = self.home_service.take();
        let op = HomeWorkerOp::Start {
            generation: self.cfg_gen.2,
            old_pair,
            old_home,
            root: root.to_path_buf(),
            cfg: Box::new(cfg.clone()),
            overrides: self.home.start_overrides.clone(),
        };
        if !self.send_op(Some(ctx), CtrlOp::Home(op)) {
            self.home.start_gen = None;
            self.home.set(FLAG_STARTING, false);
        }
    }

    pub(in crate::app::sync) fn dispatch_complete_home_board_action(
        &mut self,
        service: Arc<Mutex<SyncHomeService>>,
        device_id: String,
        input_seq: u64,
        outcome: SyncInputOutcome,
        detail: String,
    ) {
        let op = HomeWorkerOp::CompleteBoardAction {
            service,
            device_id,
            input_seq,
            outcome,
            detail,
        };
        let _ = self.send_op(None, CtrlOp::Home(op));
    }
}

impl HorizonApp {
    pub(crate) fn attach_sync_home_service(&mut self, service: Arc<Mutex<SyncHomeService>>) {
        self.sync.clear_mirrors(&mut self.board);
        let old = (self.sync.pub_sub.0.take(), self.sync.pub_sub.1.take());
        stop_old_pair(old);
        self.sync.cursors.1 = None;
        self.sync.home.set(FLAG_SERVICE_ONLINE, true);
        self.sync.home.set(FLAG_AUTO_STARTED, true);
        self.sync.home_service = Some(service);
    }

    pub(in crate::app::sync) fn start_guided_home_mode(&mut self, ctx: &Context) {
        let mut next = self.template_config.clone();
        next.sync.enabled = true;
        next.sync.mode = SyncMode::Home;
        if next.sync.node_id.trim().is_empty() && !SyncConfig::identity_env_overrides().0 {
            let (nid, _, _) = next.sync.effective_identity();
            next.sync.node_id = nid;
        }
        self.sync.clear_mirrors(&mut self.board);
        self.sync.cached_summary = None;
        self.sync.board_mode.reset_to_local();
        self.template_config = next.clone();
        self.sync.draft = SyncDraft::from_config(&next);
        self.sync.draft.popover_view = SyncPopoverView::Home;
        self.sync.cursors.0 = self.sync.cursors.0.max(1);
        self.sync.flags[4] = true;
        self.settings_io.save_config(self.config_path.clone(), next.clone());
        let root = self.session_store.home().root().to_path_buf();
        self.sync.dispatch_start_home(&root, &next, ctx);
    }

    pub(super) fn poll_home_mode(&mut self, ctx: &Context, had_panel_output: bool) -> Option<bool> {
        let configured_home =
            self.template_config.sync.effective_enabled() && self.template_config.sync.mode == SyncMode::Home;
        if !configured_home && self.sync.home_service.is_none() && !self.sync.home.is_starting() {
            return None;
        }
        if !self.sync.flags[4] {
            let view = self.sync.draft.popover_view;
            self.sync.cfg_gen.0 = self.session_store.home().root().to_path_buf();
            (self.sync.cursors.0, self.sync.draft, self.sync.flags[4]) =
                (1, SyncDraft::from_config(&self.template_config), true);
            self.sync.draft.popover_view = view;
        }
        self.sync.drain_events();
        if configured_home
            && self.sync.home_service.is_none()
            && !self.sync.home.is_starting()
            && !self.sync.home.has(FLAG_AUTO_STARTED)
        {
            let root = self.session_store.home().root().to_path_buf();
            let cfg = self.template_config.clone();
            self.sync.dispatch_start_home(&root, &cfg, ctx);
        }
        let s_key = (
            self.active_session.as_ref().map(|s| s.session_id.clone()),
            self.startup_receiver.is_some(),
        );
        if self.sync.session_key.as_ref() != Some(&s_key) {
            self.sync.session_key = Some(s_key);
            self.sync.cursors.1 = None;
        }
        let mut changed = self.poll_inbound_board_actions(ctx);
        if self.sync.home_service.is_some() && self.startup_receiver.is_none() {
            if let Some(cat) = self.next_sync_catalog() {
                self.sync.home.pending_catalog = Some(cat);
                changed = true;
            } else if had_panel_output {
                self.sync.home.set(FLAG_PENDING_OUTPUT, true);
            }
        }
        if let Some(home) = self.sync.home_service.clone() {
            if let Ok(svc) = home.try_lock() {
                self.sync.home.set(FLAG_SERVICE_ONLINE, svc.is_online());
                self.sync.home.last_service_error = svc.last_error();
                if let Some(cat) = self.sync.home.pending_catalog.take() {
                    svc.set_catalog(cat);
                    self.sync.home.set(FLAG_PENDING_OUTPUT, false);
                } else if self.sync.home.has(FLAG_PENDING_OUTPUT) {
                    svc.notify_output();
                    self.sync.home.set(FLAG_PENDING_OUTPUT, false);
                }
            }
            let interval = [BACKGROUND_REFRESH_INTERVAL, POPOVER_REFRESH_INTERVAL][usize::from(self.sync.flags[3])];
            let due = self.sync.home.snapshot.is_none()
                || self
                    .sync
                    .home
                    .last_refresh
                    .is_none_or(|last| last.elapsed() >= interval);
            if due && !self.sync.home.has(FLAG_REFRESHING) {
                self.sync.home.refresh_gen = Some(self.sync.cfg_gen.2);
                self.sync.home.set(FLAG_REFRESHING, true);
                let op = HomeWorkerOp::Refresh {
                    generation: self.sync.cfg_gen.2,
                    service: home,
                };
                let notify = self.sync.flags[3].then_some(ctx);
                if !self.sync.send_op(notify, CtrlOp::Home(op)) {
                    self.sync.home.refresh_gen = None;
                    self.sync.home.set(FLAG_REFRESHING, false);
                }
            }
        }
        ctx.request_repaint_after(Duration::from_millis(250));
        Some(changed)
    }
}
