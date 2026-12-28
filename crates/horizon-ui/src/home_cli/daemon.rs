//! Foreground `horizon home run` daemon orchestrating `HeadlessHomeRunner`, `SyncHomeService`,
//! Unix signal handling, and the local Unix domain socket control server.

use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use horizon_core::restart_drain::{NoticeStore, RestartDrain, WakeList};
use horizon_core::sync::{DEFAULT_HUB_PORT, SyncHomeConfig, SyncHomeService};
use horizon_core::{Config, HorizonHome, SessionStore, SyncConfig};
use tokio::sync::oneshot;

use super::ipc::{ControlIpcError, ControlRequest, ControlServer, send_control_request};
use crate::app::headless::{HeadlessHomeOptions, HeadlessHomeRunner, HeadlessStopHandle};

pub(crate) struct HomeDaemonOptions {
    pub port: u16,
    pub tailnet_ips: Option<Vec<IpAddr>>,
    pub device_name: Option<String>,
    pub dns_name: Option<String>,
    pub share_desktop: Option<String>,
    pub install_signal_handlers: bool,
    pub ready_tx: Option<SyncSender<Result<(), String>>>,
}

impl Default for HomeDaemonOptions {
    fn default() -> Self {
        Self {
            port: DEFAULT_HUB_PORT,
            tailnet_ips: None,
            device_name: None,
            dns_name: None,
            share_desktop: None,
            install_signal_handlers: false,
            ready_tx: None,
        }
    }
}

/// How the home loop ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HomeDaemonExit {
    /// A stop request or a signal ended the home.
    Stopped,
    /// A restart drain ended; the caller starts the home again.
    Restart,
}

pub(crate) fn run_home_daemon(
    horizon_home: &HorizonHome,
    config_path: PathBuf,
    mut config: Config,
    mut options: HomeDaemonOptions,
) -> Result<HomeDaemonExit, String> {
    let ready_tx = options.ready_tx.take();
    let result = start_and_drive_home_daemon(horizon_home, config_path, &mut config, options, ready_tx.as_ref());
    if let Err(ref err) = result
        && let Some(tx) = ready_tx
    {
        let _ = tx.send(Err(err.clone()));
    }
    result
}

fn check_control_socket(horizon_home: &HorizonHome) -> Result<(), String> {
    match send_control_request(horizon_home, &ControlRequest::Status) {
        Ok(_) => Err(ControlIpcError::AlreadyRunning.to_string()),
        Err(ControlIpcError::UnsafePath(reason)) => Err(format!("unsafe control socket path: {reason}")),
        Err(
            ControlIpcError::NotRunning
            | ControlIpcError::AlreadyRunning
            | ControlIpcError::Remote(_)
            | ControlIpcError::Transport(_),
        ) => Ok(()),
    }
}

fn start_and_drive_home_daemon(
    horizon_home: &HorizonHome,
    config_path: PathBuf,
    config: &mut Config,
    options: HomeDaemonOptions,
    ready_tx: Option<&SyncSender<Result<(), String>>>,
) -> Result<HomeDaemonExit, String> {
    check_control_socket(horizon_home)?;

    SyncConfig::warm_machine_id_cache();
    let (node_id, _device_id, display_name) = config.sync.effective_identity();
    if config.sync.node_id.trim().is_empty() && !SyncConfig::identity_env_overrides().0 {
        config.sync.node_id.clone_from(&node_id);
        if let Err(error) = Config::save(&config_path, config) {
            tracing::warn!(%error, "could not persist generated home node_id to settings store");
        }
    }

    let allow_files = config.sync.allow_panel_file_fetch;
    let device_mirror = config.sync.device_mirror;
    let enable_conversation_sync = config.features.conversation_view;
    let session_store = SessionStore::new(horizon_home.clone(), config_path.clone());
    // This start fulfils a restart that an earlier process of this home announced.
    // The restore can start the relaunched panels inside the bootstrap, so the
    // seed wake gets the list before it.
    let notices = NoticeStore::new(horizon_home.root());
    let wake = take_fresh_wake(&notices);
    let runner_options = HeadlessHomeOptions {
        restart_seed_panels: wake.as_ref().map(|wake| wake.panels.clone()).unwrap_or_default(),
        ..HeadlessHomeOptions::default()
    };
    let mut runner = HeadlessHomeRunner::bootstrap(config, config_path, session_store, runner_options)
        .map_err(|error| error.to_string())?;

    runner.app_mut().publish_story_presets();
    let mut home_cfg = SyncHomeConfig::new(horizon_home.root().to_path_buf(), node_id, display_name)
        .with_port(options.port)
        .with_allow_panel_file_fetch(allow_files)
        .with_network_proxy_port(config.sync.network_proxy_port)
        .with_agent_models(true)
        .with_device_mirror(device_mirror)
        .with_client_software(horizon_core::sync::CLIENT_SOFTWARE_HOME)
        .with_story_pull_requests(runner.app_mut().story_pull_request_sink())
        .with_story_feed(runner.app_mut().story_feed())
        .with_story_actions(runner.app_mut().story_actions());
    home_cfg.enable_conversation_sync = enable_conversation_sync;
    if let Some(ips) = options.tailnet_ips {
        home_cfg = home_cfg.with_tailnet_ips(ips);
    }
    if let Some(dev_name) = options.device_name {
        home_cfg = home_cfg.with_tailnet_metadata(dev_name, options.dns_name);
    } else if options.dns_name.is_some() {
        home_cfg.tailnet_dns_name = options.dns_name;
    }

    let home_service = Arc::new(Mutex::new(
        SyncHomeService::start(home_cfg).map_err(|error| error.to_string())?,
    ));
    runner.app_mut().attach_sync_home_service(Arc::clone(&home_service));
    let stop_on_hangup = options.share_desktop.is_some();
    #[cfg(target_os = "linux")]
    if let Some(output) = options.share_desktop {
        runner.app_mut().share_desktop(output)?;
    }

    let drain = RestartDrain::new();
    let mut ipc_server = ControlServer::bind(
        horizon_home,
        Arc::clone(&home_service),
        runner.stop_handle(),
        drain.clone(),
    )
    .map_err(|e| e.to_string())?;
    if let Err(error) = notices.clear() {
        tracing::warn!(%error, "could not remove an earlier restart notice");
    }
    let stop = runner.stop_handle();
    runner.app_mut().attach_restart_drain(drain.clone(), stop);
    runner.app_mut().schedule_restart_wake(wake);

    let _ = runner.step_tick();
    let signal_guard = if options.install_signal_handlers {
        Some(spawn_signal_watcher(runner.stop_handle(), stop_on_hangup)?)
    } else {
        None
    };

    if let Some(tx) = ready_tx {
        let _ = tx.send(Ok(()));
    }

    runner.run();
    drop(signal_guard);
    ipc_server.shutdown();
    // A stop during a drain ends the planned restart too, so no agent may get
    // the notice after this point.
    if let Err(error) = notices.clear() {
        tracing::warn!(%error, "could not remove the restart notice at the end of the home loop");
    }
    let Some(cause) = drain.restart_cause() else {
        return Ok(HomeDaemonExit::Stopped);
    };
    let wake = WakeList {
        restarted_at_ms: now_ms(),
        panels: drain.workers(),
        still_working: drain.still_working(),
    };
    if !wake.panels.is_empty()
        && let Err(error) = notices.write_wake(&wake)
    {
        tracing::warn!(%error, "could not save the agent panels to wake after the restart");
    }
    tracing::info!(
        ?cause,
        wake = wake.panels.len(),
        "restarting Horizon home after the drain"
    );
    Ok(HomeDaemonExit::Restart)
}

/// The agent panels that the previous process of this home asked to wake,
/// when its restart ended recently.
fn take_fresh_wake(notices: &NoticeStore) -> Option<WakeList> {
    match notices.take_wake() {
        Ok(Some(wake)) if wake.is_fresh(now_ms()) => Some(wake),
        Ok(Some(_)) => {
            tracing::warn!("the restart took too long; the agent panels are not woken");
            None
        }
        Ok(None) => None,
        Err(error) => {
            tracing::warn!(%error, "could not read the agent panels to wake after the restart");
            None
        }
    }
}

fn now_ms() -> u64 {
    u64::try_from(horizon_core::current_unix_millis()).unwrap_or(0)
}

struct SignalWatcherGuard {
    cancel_tx: Option<oneshot::Sender<()>>,
    handle: Option<JoinHandle<()>>,
}

impl Drop for SignalWatcherGuard {
    fn drop(&mut self) {
        if let Some(tx) = self.cancel_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn spawn_signal_watcher(stop_handle: HeadlessStopHandle, stop_on_hangup: bool) -> Result<SignalWatcherGuard, String> {
    let (cancel_tx, cancel_rx) = oneshot::channel();
    let handle = std::thread::Builder::new()
        .name("horizon-home-signals".into())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_io().build() else {
                return;
            };
            rt.block_on(wait_for_termination_signal(stop_handle, cancel_rx, stop_on_hangup));
        })
        .map_err(|error| format!("failed to spawn signal watcher: {error}"))?;
    Ok(SignalWatcherGuard {
        cancel_tx: Some(cancel_tx),
        handle: Some(handle),
    })
}

async fn wait_for_termination_signal(
    stop_handle: HeadlessStopHandle,
    mut cancel_rx: oneshot::Receiver<()>,
    stop_on_hangup: bool,
) {
    use tokio::signal::unix::{SignalKind, signal};

    let Ok(mut sigterm) = signal(SignalKind::terminate()) else {
        return;
    };
    let Ok(mut sigint) = signal(SignalKind::interrupt()) else {
        return;
    };
    // A detached home survives logout. A foreground desktop share ends with its terminal.
    let mut sighup = signal(SignalKind::hangup()).ok();

    loop {
        tokio::select! {
            _ = &mut cancel_rx => break,
            _ = sigterm.recv() => {
                tracing::info!("received SIGTERM; stopping Horizon home");
                stop_handle.stop();
                break;
            }
            _ = sigint.recv() => {
                tracing::info!("received SIGINT; stopping Horizon home");
                stop_handle.stop();
                break;
            }
            Some(()) = async {
                match &mut sighup {
                    Some(hup) => hup.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                if stop_on_hangup {
                    stop_handle.stop();
                    break;
                }
                tracing::debug!("ignoring SIGHUP in Horizon home daemon");
            }
        }
    }
}
