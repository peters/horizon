//! `SyncController` / `HorizonApp` Home mode orchestration, Tailscale probe/recovery dispatch, and polling (`W10`).

mod agent_notice_alerts;
#[cfg(target_os = "linux")]
mod desktop;
mod plain_question_alerts;
mod state;
mod worker;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::push_alerts::{PromptInput, PromptKindLabel};
use horizon_core::sync::{
    AgentModelReader, HomeTailnetDiscovery, SyncDeviceRole, SyncHomeService, SyncInputOutcome, SyncPublisher,
    TailscaleRecoveryAction, TailscaleRecoveryOutcome,
};
use horizon_core::{BlockedCause, Config, SyncConfig, SyncMode, current_unix_millis};

#[cfg(test)]
pub(in crate::app::sync) use self::state::HomeStartOverrides;
pub(in crate::app::sync) use self::state::{
    ActiveHomeCode, HomeStartedPayload, HomeUiState, HomeWorkerEvent, HomeWorkerOp, PreviousAwayBoardSnapshot,
    display_home_address, format_home_device_last_seen,
};
use self::state::{
    FLAG_AUTO_STARTED, FLAG_CONFIRM_STOP, FLAG_CREATING_CODE, FLAG_PENDING_OUTPUT, FLAG_REFRESHING,
    FLAG_SERVICE_ONLINE, FLAG_SHOW_ADD, FLAG_STARTING,
};
pub(super) use self::worker::{execute_home_worker_op, stop_home_arc};
use super::ui::{SyncDraft, SyncPopoverView};
use super::{CtrlOp, SyncController, stop_old_pair};
use crate::app::HorizonApp;
use crate::home_cli::format::HomeStatusView;

const POPOVER_REFRESH_INTERVAL: Duration = Duration::from_millis(700);
const BACKGROUND_REFRESH_INTERVAL: Duration = Duration::from_secs(2);
const POPOVER_TAILSCALE_PROBE_INTERVAL: Duration = Duration::from_millis(2_500);
const BACKGROUND_TAILSCALE_PROBE_INTERVAL: Duration = Duration::from_secs(6);

impl SyncController {
    pub(in crate::app::sync) fn install_standalone_publisher(&mut self, publisher: Option<SyncPublisher>) {
        self.pub_sub.0 = publisher;
        self.cursors.1 = None;
        self.home.published_pr_links = None;
    }

    pub(in crate::app::sync) fn install_home_service(
        &mut self,
        service: Arc<Mutex<SyncHomeService>>,
        model_reader: Option<AgentModelReader>,
    ) {
        if model_reader.is_some() {
            self.local_agent_models = None;
        }
        self.home_agent_models = model_reader;
        self.home.published_pr_links = None;
        self.home_service = Some(service);
    }

    pub(in crate::app::sync) fn take_home_service(&mut self) -> Option<Arc<Mutex<SyncHomeService>>> {
        self.home_agent_models = None;
        self.home.published_pr_links = None;
        #[cfg(target_os = "linux")]
        if self.home.desktop.take().is_some() {
            self.home.pending_catalog = None;
        }
        self.home_service.take()
    }

    #[must_use]
    pub(in crate::app::sync) fn is_home_mode_active(&self, cfg: &Config) -> bool {
        cfg.sync.mode == SyncMode::Home || self.home_service.is_some() || self.home.is_starting()
    }

    #[cfg(test)]
    #[must_use]
    pub(in crate::app) const fn has_home_snapshot(&self) -> bool {
        self.home.snapshot.is_some()
    }

    #[cfg(test)]
    #[must_use]
    pub(in crate::app) fn has_published_agent_why(&self) -> bool {
        self.published.agent_why.has_any()
    }

    #[cfg(test)]
    pub(in crate::app) fn set_test_standalone_publisher(&mut self, publisher: Option<SyncPublisher>) {
        self.install_standalone_publisher(publisher);
    }

    #[cfg(test)]
    pub(in crate::app) fn take_test_home_service(&mut self) -> Option<Arc<Mutex<SyncHomeService>>> {
        self.take_home_service()
    }

    #[cfg(test)]
    #[must_use]
    pub(in crate::app) fn test_standalone_pr_links_snapshot(
        &self,
    ) -> Arc<std::collections::HashMap<String, horizon_core::agent_work::SessionLinkedPullRequests>> {
        self.pub_sub
            .0
            .as_ref()
            .map_or_else(Arc::default, SyncPublisher::linked_pull_requests_snapshot)
    }

    #[cfg(test)]
    pub(in crate::app) fn disable_home_tailscale_probe_for_test(&mut self) {
        self.home.start_overrides.port = 0;
        self.home.start_overrides.tailnet_ips = Some(Vec::new());
    }

    pub(super) fn handle_home_event(&mut self, event: HomeWorkerEvent) {
        match event {
            HomeWorkerEvent::Started { generation, result } => self.handle_home_started(generation, result),
            HomeWorkerEvent::CodeCreated { generation, result } => self.handle_home_code_created(generation, result),
            HomeWorkerEvent::Refreshed { generation, result } => {
                if self.home.refresh_gen.is_none_or(|g| g == generation) {
                    self.home.refresh_gen = None;
                    self.home.set(FLAG_REFRESHING, false);
                }
                if generation == self.cfg_gen.2 {
                    self.home.set(FLAG_REFRESHING, false);
                    if let Ok(status) = result {
                        self.home.apply_snapshot(*status);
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
                            self.home.apply_snapshot(*status);
                        }
                        Err(err) => {
                            self.status_error = Some(err);
                            self.home.last_refresh = None;
                        }
                    }
                }
            }
            HomeWorkerEvent::TailscaleProbed { generation, discovery } => {
                self.handle_tailscale_probed(generation, discovery);
            }
            HomeWorkerEvent::TailscaleRecovered { generation, outcome } => {
                self.handle_tailscale_recovered(generation, outcome);
            }
        }
    }

    fn handle_home_started(&mut self, generation: u64, result: Result<Box<HomeStartedPayload>, String>) {
        if self.home.start_gen.is_none_or(|g| g == generation) {
            self.home.start_gen = None;
            self.home.set(FLAG_STARTING, false);
        }
        if generation != self.cfg_gen.2 {
            if let Ok(payload) = result {
                let _ = self.send_op(
                    None,
                    CtrlOp::Home(HomeWorkerOp::Stop {
                        service: payload.service,
                    }),
                );
            }
            return;
        }
        self.home.set(FLAG_STARTING, false);
        self.home.set(FLAG_CREATING_CODE, false);
        match result {
            Ok(payload) => {
                let HomeStartedPayload {
                    service,
                    model_reader,
                    mut status,
                    initial_code: code,
                } = *payload;
                self.status_error = None;
                self.home.set(FLAG_SERVICE_ONLINE, true);
                self.home.last_service_error = None;
                self.home.pending_away_rollback = false;
                self.home.probed_tailscale_status = None;
                self.home.pending_tailnet_rebind = false;
                self.home.preserve_probed_status(&mut status);
                if status.tailnet_reachable {
                    self.home.prev_away_config = None;
                    self.home.last_rebind_ips = None;
                    self.home.tailscale_manual_hint = None;
                    self.home.tailscale_pending_open_url = None;
                }
                self.home.set(FLAG_SHOW_ADD, code.is_some());
                self.home.set_active_code(code);
                self.home.snapshot = Some(status);
                let now = Instant::now();
                self.home.last_refresh = Some(now);
                self.home.tailscale_last_probe = Some(now);
                self.cursors.1 = None;
                self.install_home_service(service, model_reader);
            }
            Err(err) => {
                self.home.set(FLAG_SERVICE_ONLINE, false);
                self.status_error = Some(err);
                if self.home.prev_away_config.is_some() && self.home_service.is_none() {
                    self.home.pending_away_rollback = true;
                }
            }
        }
    }

    fn handle_home_code_created(
        &mut self,
        generation: u64,
        result: Result<Box<(HomeStatusView, ActiveHomeCode)>, String>,
    ) {
        if self.home.code_gen.is_none_or(|g| g == generation) {
            self.home.code_gen = None;
            self.home.set(FLAG_CREATING_CODE, false);
        }
        if generation != self.cfg_gen.2 {
            return;
        }
        self.home.set(FLAG_CREATING_CODE, false);
        match result {
            Ok(payload) => {
                let (mut status, code) = *payload;
                self.status_error = None;
                self.home.preserve_probed_status(&mut status);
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

    fn handle_tailscale_probed(&mut self, generation: u64, discovery: HomeTailnetDiscovery) {
        if self.home.probe_gen.is_none_or(|g| g == generation) {
            self.home.probe_gen = None;
            self.home.tailscale_probing = false;
        }
        if generation == self.cfg_gen.2 {
            self.home.tailscale_probing = false;
            self.home.apply_tailscale_probe(discovery);
        }
    }

    fn handle_tailscale_recovered(&mut self, generation: u64, outcome: TailscaleRecoveryOutcome) {
        if self.home.recover_gen.is_none_or(|g| g == generation) {
            self.home.recover_gen = None;
            self.home.tailscale_recovering = false;
        }
        if generation == self.cfg_gen.2 {
            self.home.tailscale_recovering = false;
            self.home.apply_tailscale_recovery(outcome);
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
        self.cfg_gen.1 = Some(cfg.sync_runtime_fingerprint());
        self.status_error = None;
        self.home.clear_inflight_flags();
        self.home.start_gen = Some(self.cfg_gen.2);
        self.home.sends_conversations = Some(cfg.features.conversation_view);
        self.home.set(FLAG_STARTING, true);
        self.home.set(FLAG_CONFIRM_STOP, false);
        self.home.set(FLAG_AUTO_STARTED, true);
        if explicit_setup {
            self.home.selected_role = SyncDeviceRole::Full;
            self.home.set(FLAG_SHOW_ADD, true);
        }
        let old_pair = (self.pub_sub.0.take(), self.pub_sub.1.take());
        let old_home = self.take_home_service();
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

    pub(in crate::app::sync) fn dispatch_probe_tailscale(&mut self, ctx: &Context) {
        if self.home.tailscale_probing || self.home.is_starting() {
            return;
        }
        let generation = self.cfg_gen.2;
        self.home.probe_gen = Some(generation);
        self.home.tailscale_probing = true;
        self.home.tailscale_last_probe = Some(Instant::now());
        let notify = self.flags[3].then_some(ctx);
        if !self.send_op(notify, CtrlOp::Home(HomeWorkerOp::ProbeTailscale { generation })) {
            self.home.probe_gen = None;
            self.home.tailscale_probing = false;
        }
    }

    pub(in crate::app::sync) fn dispatch_recover_tailscale(&mut self, action: TailscaleRecoveryAction, ctx: &Context) {
        if self.home.tailscale_recovering {
            return;
        }
        let generation = self.cfg_gen.2;
        self.home.recover_gen = Some(generation);
        self.home.tailscale_recovering = true;
        self.home.tailscale_manual_hint = None;
        self.home.tailscale_pending_open_url = None;
        let op = HomeWorkerOp::RecoverTailscale { generation, action };
        if !self.send_op(Some(ctx), CtrlOp::Home(op)) {
            self.home.recover_gen = None;
            self.home.tailscale_recovering = false;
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
        let model_reader = service.try_lock().ok().and_then(|svc| svc.agent_model_reader());
        self.sync.install_home_service(service, model_reader);
    }

    pub(crate) fn request_local_home_from_welcome(&mut self, ctx: &Context) {
        if self.template_config.sync.mode == SyncMode::Away && !self.template_config.sync.homes.is_empty() {
            self.sync.flags[3] = true;
            self.sync.draft.popover_view = SyncPopoverView::ConnectedAway;
            self.sync.away.confirm_start_local_home = true;
            ctx.request_repaint();
            return;
        }
        self.open_or_start_local_home(ctx);
    }

    pub(crate) fn open_or_start_local_home(&mut self, ctx: &Context) {
        self.sync.flags[3] = true;
        if self.sync.is_home_mode_active(&self.template_config) {
            self.sync.draft.popover_view = SyncPopoverView::Home;
            return;
        }
        self.capture_previous_away_snapshot();
        self.start_guided_home_mode(ctx);
    }

    fn capture_previous_away_snapshot(&mut self) {
        let sc = &self.template_config.sync;
        if sc.mode == SyncMode::Away && (sc.active_home().is_some() || !sc.hub_url.trim().is_empty()) {
            self.sync.home.prev_away_config = Some(PreviousAwayBoardSnapshot {
                enabled: sc.enabled,
                mode: sc.mode,
                active_home_id: sc.active_home_id.clone(),
            });
        } else {
            self.sync.home.prev_away_config = None;
        }
    }

    pub(in crate::app::sync) fn start_guided_home_mode(&mut self, ctx: &Context) {
        if self.sync.home.prev_away_config.is_none() {
            self.capture_previous_away_snapshot();
        }
        let mut next = self.template_config.clone();
        next.sync.enabled = true;
        next.sync.mode = SyncMode::Home;
        if next.sync.node_id.trim().is_empty() && !SyncConfig::identity_env_overrides().0 {
            let (nid, _, _) = next.sync.effective_identity();
            next.sync.node_id = nid;
        }
        self.sync.away.pending_pair = None;
        self.sync.away.stop_popover_polls();
        self.sync.clear_mirrors(&mut self.board);
        self.sync.cached_summary = None;
        self.sync.had_live_remote_session = false;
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

    pub(in crate::app::sync) fn cancel_or_rollback_home_setup(&mut self, ctx: &Context) {
        if self.sync.home.prev_away_config.is_some() {
            self.rollback_home_to_previous_away(ctx, false);
        } else {
            self.stop_guided_home_mode(ctx);
        }
    }

    fn rollback_home_to_previous_away(&mut self, ctx: &Context, keep_error: bool) {
        self.sync.home.pending_away_rollback = false;
        let Some(prev) = self.sync.home.prev_away_config.take() else {
            return;
        };
        let saved_error = keep_error.then(|| self.sync.status_error.clone()).flatten();
        let mut next = self.template_config.clone();
        next.sync.enabled = prev.enabled;
        next.sync.mode = prev.mode;
        next.sync.active_home_id = prev.active_home_id;
        self.template_config = next.clone();
        self.sync.draft = SyncDraft::from_config(&next);
        self.sync.draft.popover_view = SyncPopoverView::Auto;
        self.sync.home.reset_after_stop();
        if let Some(service) = self.sync.take_home_service() {
            let _ = self
                .sync
                .send_op(Some(ctx), CtrlOp::Home(HomeWorkerOp::Stop { service }));
        }
        self.settings_io.save_config(self.config_path.clone(), next.clone());
        if self.sync.cfg_gen.0.as_os_str().is_empty() {
            self.sync.cfg_gen.0 = self.session_store.home().root().to_path_buf();
        }
        if next.sync.mode == SyncMode::Away
            && (next.sync.active_home().is_some() || !next.sync.hub_url.trim().is_empty())
        {
            self.sync.dispatch_configure(&next, None, ctx);
        } else {
            self.sync.cfg_gen.2 = self.sync.cfg_gen.2.wrapping_add(1);
            self.sync.cfg_gen.1 = Some(next.sync_runtime_fingerprint());
        }
        self.sync.status_error = saved_error;
        ctx.request_repaint();
    }

    pub(in crate::app::sync) fn stop_guided_home_mode(&mut self, ctx: &Context) {
        self.sync.cfg_gen.2 = self.sync.cfg_gen.2.wrapping_add(1);
        let mut next = self.template_config.clone();
        next.sync.mode = SyncMode::Off;
        self.template_config = next.clone();
        self.sync.cfg_gen.1 = Some(next.sync_runtime_fingerprint());
        self.sync.draft = SyncDraft::from_config(&next);
        self.sync.draft.popover_view = if next.sync.homes.is_empty() {
            SyncPopoverView::ChooseRole
        } else {
            SyncPopoverView::Auto
        };
        self.sync.status_error = None;
        self.sync.home.reset_after_stop();
        self.settings_io.save_config(self.config_path.clone(), next);
        if let Some(service) = self.sync.take_home_service() {
            let _ = self
                .sync
                .send_op(Some(ctx), CtrlOp::Home(HomeWorkerOp::Stop { service }));
        }
    }

    pub(in crate::app::sync) fn rebind_home_for_tailnet(&mut self, ctx: &Context) {
        self.sync.home.pending_tailnet_rebind = false;
        if self.template_config.sync.mode != SyncMode::Home || self.sync.home.is_starting() {
            return;
        }
        let want_code =
            self.sync.home.show_add_device() || self.sync.home.snapshot.as_ref().is_none_or(|s| s.devices.is_empty());
        let root = self.session_store.home().root().to_path_buf();
        let cfg = self.template_config.clone();
        self.sync.dispatch_start_home(&root, &cfg, want_code, ctx);
    }

    pub(in crate::app::sync) fn retry_home_tailscale(&mut self, ctx: &Context) {
        self.sync.status_error = None;
        self.sync.home.last_service_error = None;
        self.sync.home.tailscale_manual_hint = None;
        self.sync.home.tailscale_pending_open_url = None;
        self.sync.home.tailscale_last_probe = None;
        self.sync.home.probed_tailscale_status = None;
        self.sync.home.last_rebind_ips = None;
        self.sync.home.pending_tailnet_rebind = false;
        if self.sync.home.is_starting() {
            return;
        }
        let want_code =
            self.sync.home.show_add_device() || self.sync.home.snapshot.as_ref().is_none_or(|s| s.devices.is_empty());
        let root = self.session_store.home().root().to_path_buf();
        let cfg = self.template_config.clone();
        self.sync.dispatch_start_home(&root, &cfg, want_code, ctx);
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
        if self.sync.home.pending_away_rollback {
            self.rollback_home_to_previous_away(ctx, true);
            return Some(false);
        }
        if self.sync.home.pending_tailnet_rebind {
            self.rebind_home_for_tailnet(ctx);
        }
        let sends = self.template_config.features.conversation_view;
        if configured_home
            && self.sync.home_service.is_some()
            && self
                .sync
                .home
                .sends_conversations
                .is_some_and(|started| started != sends)
        {
            self.rebind_home_for_tailnet(ctx);
        }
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
            if let Some(cat) = self.next_home_catalog() {
                self.sync.home.pending_catalog = Some(cat);
                changed = true;
            } else if had_panel_output {
                self.sync.home.set(FLAG_PENDING_OUTPUT, true);
            }
        }
        self.poll_home_service_and_tailscale(ctx);
        ctx.request_repaint_after(Duration::from_millis(250));
        Some(changed)
    }

    fn poll_home_service_and_tailscale(&mut self, ctx: &Context) {
        let Some(home) = self.sync.home_service.clone() else {
            return;
        };
        if let Ok(svc) = home.try_lock() {
            if self.sync.home_agent_models.is_none()
                && let Some(reader) = svc.agent_model_reader()
            {
                self.sync.home_agent_models = Some(reader);
                self.sync.local_agent_models = None;
            }
            self.sync.home.set(FLAG_SERVICE_ONLINE, svc.is_online());
            self.sync.home.last_service_error = svc.last_error();
            self.sync.home.update_live_health(svc.home_health());
            if let Some(cat) = self.sync.home.pending_catalog.take() {
                svc.set_catalog(cat);
                self.sync.home.set(FLAG_PENDING_OUTPUT, false);
            } else if self.sync.home.has(FLAG_PENDING_OUTPUT) {
                svc.notify_output();
                self.sync.home.set(FLAG_PENDING_OUTPUT, false);
            }
        }
        self.sync_linked_pull_requests();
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
        self.poll_home_tailscale_if_needed(ctx);
    }

    pub(super) fn sync_standalone_publisher(&mut self, had_panel_output: bool) {
        self.sync_linked_pull_requests();
        match (self.next_sync_catalog(), &self.sync.pub_sub.0) {
            (Some(cat), Some(p)) => p.set_catalog(cat),
            (None, Some(p)) if had_panel_output => p.notify_output(),
            _ => {}
        }
    }

    fn poll_home_tailscale_if_needed(&mut self, ctx: &Context) {
        let needs_probe = self.sync.home.snapshot.as_ref().is_some_and(|s| !s.tailnet_reachable)
            && !self.sync.home.tailscale_probe_disabled()
            && !self.sync.home.tailscale_probing
            && !self.sync.home.is_starting();
        if !needs_probe {
            return;
        }
        let interval =
            [BACKGROUND_TAILSCALE_PROBE_INTERVAL, POPOVER_TAILSCALE_PROBE_INTERVAL][usize::from(self.sync.flags[3])];
        let due = self
            .sync
            .home
            .tailscale_last_probe
            .is_none_or(|last| last.elapsed() >= interval);
        if due {
            self.sync.dispatch_probe_tailscale(ctx);
        }
    }

    /// Pushes changed linked pull requests to the active home service or
    /// standalone publisher across windowed, headless, and undrawn passes.
    pub(in crate::app) fn sync_linked_pull_requests(&mut self) {
        let pr_links = self.attention.linked_pull_requests();
        if self
            .sync
            .home
            .published_pr_links
            .as_ref()
            .is_some_and(|prev| Arc::ptr_eq(prev, pr_links))
        {
            return;
        }
        let pushed = if let Some(home) = self.sync.home_service.as_ref() {
            home.try_lock()
                .is_ok_and(|svc| svc.try_set_linked_pull_requests(Arc::clone(pr_links)))
        } else if let Some(pub_ref) = &self.sync.pub_sub.0 {
            pub_ref.try_set_linked_pull_requests(Arc::clone(pr_links))
        } else {
            false
        };
        if pushed {
            self.sync.home.published_pr_links = Some(Arc::clone(pr_links));
        }
    }

    /// Feeds local input presence, open `NeedsYou` prompts and the messages that agents sent to the active
    /// home push-alert runtime across windowed, headless, and undrawn passes.
    pub(in crate::app) fn sync_push_alerts(&self, ctx: &Context) {
        let Some(home) = self.sync.home_service.as_ref() else {
            return;
        };
        let Ok(svc) = home.try_lock() else {
            return;
        };
        let had_local_input = ctx.input(|input| {
            input.raw.events.iter().any(|event| {
                matches!(
                    event,
                    egui::Event::Key { pressed: true, .. }
                        | egui::Event::PointerButton { pressed: true, .. }
                        | egui::Event::PointerMoved(_)
                        | egui::Event::MouseWheel { .. }
                        | egui::Event::Text(_)
                )
            })
        });
        if had_local_input {
            let epoch = u64::try_from(current_unix_millis().max(0)).unwrap_or(0) / 1_000;
            svc.record_local_input(epoch);
        }
        if self.startup_receiver.is_some() || self.attention.reads() {
            return;
        }
        let stamp = self.push_alert_prompt_stamp();
        svc.sync_push_prompts(stamp, || self.collect_push_alert_prompts());
        svc.sync_agent_notices(self.agent_notice_stamp(), || self.collect_agent_notices());
    }

    pub(in crate::app) fn push_alert_prompt_stamp(&self) -> u64 {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};

        let mut hasher = DefaultHasher::new();
        self.attention.version().hash(&mut hasher);
        let board = self.attention.board();
        for panel in &self.board.panels {
            if !panel.kind.is_agent() || self.sync.is_mirror_panel(panel.id) || panel.child_exited() {
                continue;
            }
            if let Some(prompt_id) = board.needs_you_prompt_id(&panel.local_id) {
                0u8.hash(&mut hasher);
                panel.local_id.hash(&mut hasher);
                prompt_id.hash(&mut hasher);
                (board.needs_you_cause(&panel.local_id) == Some(BlockedCause::Permission)).hash(&mut hasher);
                panel.title.hash(&mut hasher);
                if let Some(ws_name) = self
                    .board
                    .panel_workspace_id(panel.id)
                    .and_then(|ws| self.board.workspace(ws))
                    .map(|ws| ws.name.as_str())
                {
                    ws_name.hash(&mut hasher);
                }
            } else {
                self.hash_plain_question_alert_stamp(panel, &mut hasher);
            }
        }
        let stamp = hasher.finish();
        if stamp == u64::MAX { u64::MAX - 1 } else { stamp }
    }

    pub(in crate::app) fn collect_push_alert_prompts(&self) -> Vec<PromptInput> {
        let board = self.attention.board();
        let mut prompts = Vec::new();
        for panel in &self.board.panels {
            if !panel.kind.is_agent() || self.sync.is_mirror_panel(panel.id) || panel.child_exited() {
                continue;
            }
            if let Some(prompt_id) = board.needs_you_prompt_id(&panel.local_id) {
                let kind = match board.needs_you_cause(&panel.local_id) {
                    Some(BlockedCause::Permission) => PromptKindLabel::Permission,
                    Some(BlockedCause::Question) | None => PromptKindLabel::Question,
                };
                let workspace_label = self
                    .board
                    .panel_workspace_id(panel.id)
                    .and_then(|ws| self.board.workspace(ws))
                    .map(|ws| ws.name.clone());
                prompts.push(PromptInput {
                    prompt_id: prompt_id.to_owned(),
                    panel_id: panel.local_id.clone(),
                    panel_label: self.sidebar_panel_label(panel, &panel.title),
                    workspace_label,
                    kind,
                    question: None,
                });
            } else if let Some(input) = self.collect_plain_question_alert(panel) {
                prompts.push(input);
            }
        }
        prompts
    }
}

impl SyncController {
    /// Whether a model switch job is currently active for `panel_id`.
    pub(in crate::app) fn has_active_model_switch(&self, panel_id: horizon_core::PanelId) -> bool {
        self.model_switches.iter().any(|job| job.panel_id() == panel_id)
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
}
