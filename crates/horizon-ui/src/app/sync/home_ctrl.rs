//! Off-UI-thread Home service worker execution and `SyncController` / `HorizonApp` dispatch (`W10`).

mod state;

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::sync::{SyncDeviceRole, SyncHomeConfig, SyncHomeService, SyncInputOutcome};
use horizon_core::{Config, SyncConfig, SyncMode};

pub(in crate::app::sync) use self::state::{
    ActiveHomeCode, HomeStartOverrides, HomeStartedPayload, HomeUiState, HomeWorkerEvent, HomeWorkerOp,
    display_home_address, format_home_device_last_seen,
};
use self::state::{
    FLAG_AUTO_STARTED, FLAG_CONFIRM_STOP, FLAG_CREATING_CODE, FLAG_PENDING_OUTPUT, FLAG_REFRESHING,
    FLAG_SERVICE_ONLINE, FLAG_SHOW_ADD, FLAG_STARTING,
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
            explicit_setup,
            overrides,
        } => {
            stop_old_pair(old_pair);
            stop_home_arc(old_home);
            let result = start_home_on_worker(&root, &cfg, explicit_setup, &overrides);
            Some(HomeWorkerEvent::Started { generation, result })
        }
        HomeWorkerOp::CreateCode {
            generation,
            service,
            role,
        } => {
            let result = create_code_on_worker(&service, role);
            Some(HomeWorkerEvent::CodeCreated { generation, result })
        }
        HomeWorkerOp::Refresh { generation, service } => {
            let result = {
                let guard = service.lock().unwrap_or_else(PoisonError::into_inner);
                HomeStatusView::from_service(&guard)
            };
            Some(HomeWorkerEvent::Refreshed { generation, result })
        }
        HomeWorkerOp::Revoke {
            generation,
            service,
            device_id,
        } => {
            let result = {
                let guard = service.lock().unwrap_or_else(PoisonError::into_inner);
                guard
                    .revoke(&device_id)
                    .map_err(|e| e.to_string())
                    .and_then(|_| HomeStatusView::from_service(&guard))
            };
            Some(HomeWorkerEvent::Revoked {
                generation,
                device_id,
                result,
            })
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
    explicit_setup: bool,
    overrides: &HomeStartOverrides,
) -> Result<HomeStartedPayload, String> {
    SyncConfig::warm_machine_id_cache();
    let (node_id, _did, display_name) = cfg.sync.effective_identity();
    let mut home_cfg = SyncHomeConfig::new(root.to_path_buf(), node_id, display_name)
        .with_port(overrides.port)
        .with_allow_panel_file_fetch(cfg.sync.allow_panel_file_fetch)
        .with_agent_models(true);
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
    let initial_code = if explicit_setup || status.devices.is_empty() {
        let issued = service.create_code(SyncDeviceRole::Full).map_err(|e| e.to_string())?;
        Some(ActiveHomeCode::from_issued(&status, issued, &status.devices))
    } else {
        None
    };
    Ok((Arc::new(Mutex::new(service)), status, initial_code))
}

fn create_code_on_worker(
    service: &Arc<Mutex<SyncHomeService>>,
    role: SyncDeviceRole,
) -> Result<(HomeStatusView, ActiveHomeCode), String> {
    let guard = service.lock().unwrap_or_else(PoisonError::into_inner);
    let baseline = guard.devices().map_err(|e| e.to_string())?;
    let issued = guard.create_code(role).map_err(|e| e.to_string())?;
    let status = HomeStatusView::from_service(&guard)?;
    let code = ActiveHomeCode::from_issued(&status, issued, &baseline);
    Ok((status, code))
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
                    if let Ok((svc, _, _)) = result {
                        let _ = self.send_op(None, CtrlOp::Home(HomeWorkerOp::Stop { service: svc }));
                    }
                    return;
                }
                self.home.set(FLAG_STARTING, false);
                self.home.set(FLAG_CREATING_CODE, false);
                match result {
                    Ok((service, status, code)) => {
                        self.status_error = None;
                        self.home.set(FLAG_SERVICE_ONLINE, true);
                        self.home.last_service_error = None;
                        self.home.set(FLAG_SHOW_ADD, code.is_some());
                        self.home.set_active_code(code);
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
            HomeWorkerEvent::CodeCreated { generation, result } => {
                if self.home.code_gen.is_none_or(|g| g == generation) {
                    self.home.code_gen = None;
                    self.home.set(FLAG_CREATING_CODE, false);
                }
                if generation == self.cfg_gen.2 {
                    self.home.set(FLAG_CREATING_CODE, false);
                    match result {
                        Ok((status, code)) => {
                            self.status_error = None;
                            self.home.selected_role = code.role;
                            self.home.set_active_code(Some(code));
                            self.home.copied_until = None;
                            self.home.set(FLAG_SHOW_ADD, true);
                            self.home.snapshot = Some(status);
                            self.home.last_refresh = Some(Instant::now());
                        }
                        Err(err) => {
                            self.status_error = Some(err);
                            self.home.sync_selected_role_to_active_code();
                        }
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
            HomeWorkerEvent::Revoked {
                generation,
                device_id,
                result,
            } => {
                self.home.revoking_ids.remove(&device_id);
                if generation == self.cfg_gen.2 {
                    match result {
                        Ok(status) => {
                            self.status_error = None;
                            self.home.apply_snapshot(status);
                        }
                        Err(err) => {
                            self.status_error = Some(err);
                            self.home.last_refresh = None;
                        }
                    }
                }
            }
        }
    }

    pub(in crate::app::sync) fn dispatch_start_home(
        &mut self,
        root: &Path,
        cfg: &Config,
        explicit_setup: bool,
        ctx: &Context,
    ) {
        self.cfg_gen.2 = self.cfg_gen.2.wrapping_add(1);
        self.cfg_gen.0 = root.to_path_buf();
        self.cfg_gen.1 = Some(cfg.sync.fingerprint());
        self.status_error = None;
        self.home.clear_inflight_flags();
        self.home.start_gen = Some(self.cfg_gen.2);
        self.home.set(FLAG_STARTING, true);
        self.home.set(FLAG_CONFIRM_STOP, false);
        self.home.set(FLAG_AUTO_STARTED, true);
        if explicit_setup {
            self.home.selected_role = SyncDeviceRole::Full;
            self.home.set(FLAG_SHOW_ADD, true);
        }
        let old_pair = (self.pub_sub.0.take(), self.pub_sub.1.take());
        let old_home = self.home_service.take();
        let op = HomeWorkerOp::Start {
            generation: self.cfg_gen.2,
            old_pair,
            old_home,
            root: root.to_path_buf(),
            cfg: Box::new(cfg.clone()),
            explicit_setup,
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

    pub(in crate::app::sync) fn dispatch_create_home_code(&mut self, role: SyncDeviceRole, ctx: &Context) {
        let Some(service) = self.home_service.as_ref().map(Arc::clone) else {
            return;
        };
        self.home.selected_role = role;
        self.home.copied_until = None;
        self.home.pairing_qr.clear();
        self.home.code_gen = Some(self.cfg_gen.2);
        self.home.set(FLAG_CREATING_CODE, true);
        self.home.set(FLAG_SHOW_ADD, true);
        let op = HomeWorkerOp::CreateCode {
            generation: self.cfg_gen.2,
            service,
            role,
        };
        if !self.send_op(Some(ctx), CtrlOp::Home(op)) {
            self.home.code_gen = None;
            self.home.set(FLAG_CREATING_CODE, false);
            self.home.sync_selected_role_to_active_code();
        }
    }

    pub(in crate::app::sync) fn dispatch_revoke_home_device(&mut self, device_id: String, ctx: &Context) {
        let Some(service) = self.home_service.as_ref().map(Arc::clone) else {
            return;
        };
        let op = HomeWorkerOp::Revoke {
            generation: self.cfg_gen.2,
            service,
            device_id: device_id.clone(),
        };
        if self.send_op(Some(ctx), CtrlOp::Home(op)) {
            if let Some(snap) = &mut self.home.snapshot {
                snap.devices.retain(|d| d.device_id != device_id);
            }
            self.home.revoking_ids.insert(device_id);
        }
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
        self.sync.dispatch_start_home(&root, &next, true, ctx);
    }

    pub(in crate::app::sync) fn stop_guided_home_mode(&mut self, ctx: &Context) {
        self.sync.cfg_gen.2 = self.sync.cfg_gen.2.wrapping_add(1);
        let mut next = self.template_config.clone();
        next.sync.mode = SyncMode::Off;
        self.template_config = next.clone();
        self.sync.cfg_gen.1 = Some(next.sync.fingerprint());
        self.sync.draft = SyncDraft::from_config(&next);
        self.sync.draft.popover_view = SyncPopoverView::ChooseRole;
        self.sync.status_error = None;
        self.sync.home.reset_after_stop();
        self.settings_io.save_config(self.config_path.clone(), next);
        if let Some(service) = self.sync.home_service.take() {
            let _ = self
                .sync
                .send_op(Some(ctx), CtrlOp::Home(HomeWorkerOp::Stop { service }));
        }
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
        self.sync.home.prune_expired_qr(Instant::now());
        if configured_home
            && self.sync.home_service.is_none()
            && !self.sync.home.is_starting()
            && !self.sync.home.has(FLAG_AUTO_STARTED)
        {
            let root = self.session_store.home().root().to_path_buf();
            let cfg = self.template_config.clone();
            self.sync.dispatch_start_home(&root, &cfg, false, ctx);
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
