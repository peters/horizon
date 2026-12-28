//! Off-UI-thread Home service lifecycle, pairing code creation, and Tailscale probing/recovery.

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use horizon_core::stories::{StoryActionHandle, StoryFeed, StoryPullRequestSink};
use horizon_core::sync::{
    SyncDeviceRole, SyncHomeConfig, SyncHomeService, discover_home_tailnet, run_tailscale_recovery,
};
use horizon_core::{Config, SyncConfig};

use super::state::{ActiveHomeCode, HomeStartOverrides, HomeStartedPayload, HomeWorkerEvent, HomeWorkerOp};
use crate::app::sync::{POLL_STEP, RECONN_MAX, RECONN_MIN, stop_old_pair};
use crate::home_cli::format::HomeStatusView;

const HOME_STOP_TIMEOUT: Duration = Duration::from_millis(800);

pub(in crate::app::sync) fn stop_home_arc(service: Option<Arc<Mutex<SyncHomeService>>>) {
    if let Some(svc) = service {
        svc.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .stop(HOME_STOP_TIMEOUT);
    }
}

pub(in crate::app::sync) fn execute_home_worker_op(op: HomeWorkerOp) -> Option<HomeWorkerEvent> {
    match op {
        HomeWorkerOp::Start {
            generation,
            old_pair,
            old_home,
            root,
            cfg,
            explicit_setup,
            overrides,
            story_pull_requests,
            story_feed,
            story_actions,
        } => {
            stop_old_pair(old_pair);
            stop_home_arc(old_home);
            let result = start_home_on_worker(
                &root,
                &cfg,
                explicit_setup,
                &overrides,
                (story_pull_requests, story_feed, story_actions),
            )
            .map(Box::new);
            Some(HomeWorkerEvent::Started { generation, result })
        }
        HomeWorkerOp::CreateCode {
            generation,
            service,
            role,
        } => {
            let result = create_code_on_worker(&service, role).map(Box::new);
            Some(HomeWorkerEvent::CodeCreated { generation, result })
        }
        HomeWorkerOp::Refresh { generation, service } => {
            let result = {
                let guard = service.lock().unwrap_or_else(PoisonError::into_inner);
                HomeStatusView::from_service(&guard).map(Box::new)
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
                    .map(Box::new)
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
        HomeWorkerOp::ProbeTailscale { generation } => Some(HomeWorkerEvent::TailscaleProbed {
            generation,
            discovery: discover_home_tailnet(),
        }),
        HomeWorkerOp::RecoverTailscale { generation, action } => Some(HomeWorkerEvent::TailscaleRecovered {
            generation,
            outcome: run_tailscale_recovery(action),
        }),
    }
}

fn start_home_on_worker(
    root: &Path,
    cfg: &Config,
    explicit_setup: bool,
    overrides: &HomeStartOverrides,
    stories: (
        Option<StoryPullRequestSink>,
        Option<StoryFeed>,
        Option<StoryActionHandle>,
    ),
) -> Result<HomeStartedPayload, String> {
    let (story_pull_requests, story_feed, story_actions) = stories;
    SyncConfig::warm_machine_id_cache();
    let (node_id, _did, display_name) = cfg.sync.effective_identity();
    let mut home_cfg = SyncHomeConfig::new(root.to_path_buf(), node_id, display_name)
        .with_port(overrides.port)
        .with_allow_panel_file_fetch(cfg.sync.allow_panel_file_fetch)
        .with_network_proxy_port(cfg.sync.network_proxy_port)
        .with_agent_models(true)
        .with_device_mirror(cfg.sync.device_mirror);
    (home_cfg.poll_interval, home_cfg.reconnect_min, home_cfg.reconnect_max) = (POLL_STEP, RECONN_MIN, RECONN_MAX);
    home_cfg.enable_conversation_sync = cfg.features.conversation_view;
    if let Some(ips) = &overrides.tailnet_ips {
        home_cfg = home_cfg.with_tailnet_ips(ips.clone());
    }
    if let Some(status) = &overrides.tailscale_status_override {
        home_cfg = home_cfg.with_tailscale_status_override(status.clone());
    }
    if let Some(dev_name) = &overrides.device_name {
        home_cfg = home_cfg.with_tailnet_metadata(dev_name.clone(), overrides.dns_name.clone());
    } else if overrides.dns_name.is_some() {
        home_cfg.tailnet_dns_name.clone_from(&overrides.dns_name);
    }
    if let Some(sink) = story_pull_requests {
        home_cfg = home_cfg.with_story_pull_requests(sink);
    }
    if let Some(feed) = story_feed {
        home_cfg = home_cfg.with_story_feed(feed);
    }
    if let Some(actions) = story_actions {
        home_cfg = home_cfg.with_story_actions(actions);
    }
    let service = SyncHomeService::start(home_cfg).map_err(|e| e.to_string())?;
    let status = HomeStatusView::from_service(&service)?;
    let initial_code = if explicit_setup || status.devices.is_empty() {
        let issued = service.create_code(SyncDeviceRole::Full).map_err(|e| e.to_string())?;
        Some(ActiveHomeCode::from_issued(&status, issued, &status.devices))
    } else {
        None
    };
    let model_reader = service.agent_model_reader();
    Ok(HomeStartedPayload {
        service: Arc::new(Mutex::new(service)),
        model_reader,
        status,
        initial_code,
    })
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
