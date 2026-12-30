//! CLI parser and command handlers for `horizon home` (`SYNC-51`, screen `H4`).

pub(crate) mod daemon;
pub(crate) mod desktop;
pub(crate) mod desktops;
pub(crate) mod format;
pub(crate) mod ipc;
pub(crate) mod join;
pub(crate) mod network;
pub(crate) mod restart;
pub(crate) mod service;

use std::fs::OpenOptions;
use std::io::IsTerminal as _;
use std::net::IpAddr;
use std::os::unix::fs::OpenOptionsExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use horizon_core::sync::{DEFAULT_HUB_PORT, SyncDeviceRole};
use horizon_core::{HorizonHome, SessionStore, StartupChooser, StartupDecision, StartupPromptReason};

use self::daemon::{HomeDaemonExit, HomeDaemonOptions, run_home_daemon};
use self::desktops::{DesktopsArgs, DesktopsParse, execute_desktops};
use self::format::{
    format_code_output_with_style, format_devices_output_with_pictures, format_home_summary, format_status_output,
};
use self::ipc::{
    ControlIpcError, ControlRequest, ControlResponse, send_control_request, socket_exists_live_or_present,
};
use self::join::{JoinArgs, JoinParse, PairingSecret, execute_join};
use self::network::{NetworkArgs, execute_network};
use self::restart::{RestartArgs, RestartParse, execute_restart};
use self::service::{ServiceActivation, ServiceSpec, activate_user_service, stop_installed_user_service};

const START_READY_TIMEOUT: Duration = Duration::from_secs(10);
const STOP_WAIT_TIMEOUT: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_millis(25);
const NO_SERVICE_ENV: &str = "HORIZON_HOME_NO_SERVICE";

pub(crate) const HOME_USAGE: &str = "\
usage: horizon [--config <path>] home [--no-service] [--port <port>]
       horizon [--config <path>] home status
       horizon [--config <path>] home code [--view-and-approve]
       horizon [--config <path>] home devices
       horizon [--config <path>] home revoke <device>
       horizon [--config <path>] home network
       horizon [--config <path>] home network stop
       horizon [--config <path>] home desktops
       horizon [--config <path>] home desktops allow <computer> [--user <name>]
       horizon [--config <path>] home desktops remove <computer>
       horizon [--config <path>] home stop
       horizon [--config <path>] home restart --drain <duration> [--reason <text>]
       horizon [--config <path>] home restart --cancel
       horizon [--config <path>] home restart --status
       horizon [--config <path>] home join <horizon://pair link> [--name <device-name>] [--replace]
       horizon [--config <path>] home join --home <host[:port]> --code <code> [--name <device-name>] [--replace]
       horizon [--config <path>] home run [--port <port>] [--share-desktop <output>]

Desktop sharing needs a foreground Linux terminal. All paired devices can view the entire named Wayland output.

Network share proxy examples (default 127.0.0.1:8789):
       curl --socks5-hostname 127.0.0.1:8789 http://192.168.10.20/
       ssh -o ProxyCommand='nc -X 5 -x 127.0.0.1:8789 %h %p' user@192.168.10.20";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HomeCommand {
    Start {
        no_service: bool,
        port: Option<u16>,
    },
    Run {
        port: u16,
        tailnet_ips: Option<Vec<IpAddr>>,
        device_name: Option<String>,
        dns_name: Option<String>,
        share_desktop: Option<String>,
    },
    Code {
        view_and_approve: bool,
    },
    Status,
    Devices,
    Revoke {
        target: String,
    },
    Network(NetworkArgs),
    Desktops(DesktopsArgs),
    Stop,
    Restart(RestartArgs),
    Join(JoinArgs),
    Help,
}

impl HomeCommand {
    #[must_use]
    pub(crate) const fn needs_agent_plugins(&self) -> bool {
        matches!(self, Self::Run { .. })
    }
}

#[derive(Default)]
struct HomeArgsParse {
    subcommand: Option<String>,
    no_service: bool,
    port: Option<u16>,
    view_and_approve: bool,
    tailnet_ips: Vec<IpAddr>,
    has_tailnet_ip_flag: bool,
    device_name: Option<String>,
    dns_name: Option<String>,
    share_desktop: Option<String>,
    revoke_target: Option<String>,
    network_stop: bool,
    desktops: DesktopsParse,
    join: JoinParse,
    restart: RestartParse,
}

impl HomeArgsParse {
    fn finish(self) -> Result<HomeCommand, String> {
        match self.subcommand.as_deref() {
            None => Ok(HomeCommand::Start {
                no_service: self.no_service,
                port: self.port,
            }),
            Some("run") => Ok(HomeCommand::Run {
                port: self.port.unwrap_or(DEFAULT_HUB_PORT),
                tailnet_ips: self.has_tailnet_ip_flag.then_some(self.tailnet_ips),
                device_name: self.device_name,
                dns_name: self.dns_name,
                share_desktop: self.share_desktop,
            }),
            Some("status") => Ok(HomeCommand::Status),
            Some("code") => Ok(HomeCommand::Code {
                view_and_approve: self.view_and_approve,
            }),
            Some("devices") => Ok(HomeCommand::Devices),
            Some("revoke") => self
                .revoke_target
                .map(|target| HomeCommand::Revoke { target })
                .ok_or_else(|| "horizon home revoke requires <device>".to_owned()),
            Some("network") => Ok(HomeCommand::Network(if self.network_stop {
                NetworkArgs::Stop
            } else {
                NetworkArgs::Status
            })),
            Some("desktops") => self.desktops.finish().map(HomeCommand::Desktops),
            Some("stop") => Ok(HomeCommand::Stop),
            Some("restart") => self.restart.finish().map(HomeCommand::Restart),
            Some("join") => self.join.finish().map(HomeCommand::Join),
            Some(other) => Err(format!("unknown home subcommand '{other}'")),
        }
    }
}

/// Parses arguments following `horizon home`. Also accepts `--config <path>` / `-c <path>`
/// after `home` if `config_path` was not already supplied before `home`.
pub(crate) fn parse_home_args<I>(
    args: &mut std::iter::Peekable<I>,
    config_path: &mut Option<PathBuf>,
) -> Result<HomeCommand, String>
where
    I: Iterator<Item = String>,
{
    let mut parsed = HomeArgsParse::default();
    while let Some(arg) = args.next() {
        let sub = parsed.subcommand.as_deref();
        match arg.as_str() {
            "--help" | "-h" => return Ok(HomeCommand::Help),
            "help" if sub.is_none() => return Ok(HomeCommand::Help),
            "--config" | "-c" => *config_path = Some(PathBuf::from(next_non_flag_value(args, &arg)?)),
            "run" | "status" | "code" | "devices" | "revoke" | "network" | "desktops" | "stop" | "restart" | "join"
                if sub.is_none() =>
            {
                parsed.subcommand = Some(arg);
            }
            _ if sub == Some("desktops") => parsed.desktops.argument(arg, args)?,
            "stop" if sub == Some("network") && !parsed.network_stop => parsed.network_stop = true,
            "--no-service" if sub.is_none() => parsed.no_service = true,
            "--port" if sub.is_none() || sub == Some("run") => {
                let raw = next_non_flag_value(args, "--port")?;
                parsed.port = Some(raw.parse().map_err(|_| format!("invalid --port '{raw}'"))?);
            }
            "--share-desktop" if sub == Some("run") && !parsed.no_service => {
                desktop::parse_output(&mut parsed.share_desktop, next_non_flag_value(args, "--share-desktop")?)?;
            }
            "--tailnet-ip" if sub == Some("run") => {
                let raw = next_non_flag_value(args, "--tailnet-ip")?;
                parsed
                    .tailnet_ips
                    .push(raw.parse().map_err(|_| format!("invalid --tailnet-ip '{raw}'"))?);
                parsed.has_tailnet_ip_flag = true;
            }
            "--device-name" if sub == Some("run") => {
                parsed.device_name = Some(next_non_flag_value(args, "--device-name")?);
            }
            "--dns-name" if sub == Some("run") => parsed.dns_name = Some(next_non_flag_value(args, "--dns-name")?),
            "--view-and-approve" if sub == Some("code") => parsed.view_and_approve = true,
            "--drain" | "--reason" | "--cancel" | "--status" if sub == Some("restart") => {
                parsed.restart.flag(&arg, args)?;
            }
            "--home" | "--code" | "--name" | "--replace" if sub == Some("join") => parsed.join.flag(&arg, args)?,
            val if sub == Some("join") && !val.starts_with('-') && parsed.join.link.is_none() => {
                parsed.join.link = Some(PairingSecret::new(val.to_owned()));
            }
            val if sub == Some("revoke") && !val.starts_with('-') && parsed.revoke_target.is_none() => {
                if val.trim().is_empty() {
                    return Err("horizon home revoke requires a non-empty <device>".into());
                }
                parsed.revoke_target = Some(val.to_owned());
            }
            other => return Err(format!("unexpected argument '{other}' for 'horizon home'")),
        }
    }
    parsed.finish()
}

fn next_non_flag_value<I: Iterator<Item = String>>(args: &mut I, flag: &str) -> Result<String, String> {
    match args.next() {
        Some(value) if !value.trim().is_empty() && !value.starts_with('-') => Ok(value),
        _ => Err(format!("{flag} requires a value")),
    }
}

pub(crate) fn run_home_command(command: &HomeCommand, horizon_home: &HorizonHome, config_path: &Path) -> i32 {
    let outcome = match command {
        HomeCommand::Help => {
            println!("{HOME_USAGE}");
            Ok(())
        }
        HomeCommand::Start { no_service, port } => execute_start(horizon_home, config_path, *no_service, *port),
        HomeCommand::Run {
            port,
            tailnet_ips,
            device_name,
            dns_name,
            share_desktop,
        } => execute_run(
            horizon_home,
            config_path,
            HomeDaemonOptions {
                port: *port,
                tailnet_ips: tailnet_ips.clone(),
                device_name: device_name.clone(),
                dns_name: dns_name.clone(),
                share_desktop: share_desktop.clone(),
                install_signal_handlers: true,
                ready_tx: None,
            },
        ),
        HomeCommand::Status => execute_status(horizon_home),
        HomeCommand::Code { view_and_approve } => execute_code(horizon_home, *view_and_approve),
        HomeCommand::Devices => execute_devices(horizon_home),
        HomeCommand::Revoke { target } => execute_revoke(horizon_home, target),
        HomeCommand::Desktops(args) => execute_desktops(horizon_home, args),
        HomeCommand::Network(args) => execute_network(horizon_home, *args),
        HomeCommand::Stop => execute_stop(horizon_home, config_path),
        HomeCommand::Restart(args) => execute_restart(horizon_home, args),
        HomeCommand::Join(join) => execute_join(horizon_home, config_path, join),
    };
    match outcome {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("error: {error}");
            1
        }
    }
}

fn execute_start(
    horizon_home: &HorizonHome,
    config_path: &Path,
    no_service: bool,
    port: Option<u16>,
) -> Result<(), String> {
    if let Ok(ControlResponse::CodeCreated { status, code }) = send_control_request(
        horizon_home,
        &ControlRequest::CreateCode {
            role: SyncDeviceRole::Full,
        },
    ) {
        let rendered = format_home_summary(&status, &code, None)?;
        print!("{rendered}");
        return Ok(());
    }

    let abs_config_path = service::absolutize_path(config_path, "config path")?;
    let config = crate::load_config(&abs_config_path)?;
    let store = SessionStore::new(horizon_home.clone(), abs_config_path.clone());
    if let Ok(StartupDecision::Choose(StartupChooser {
        reason: StartupPromptReason::LiveConflict,
        ..
    })) = store.prepare_startup(&config)
    {
        return Err(
            "another Horizon window already holds the live session for this HORIZON_HOME; \
             close that window or enable Home in Device Sync there."
                .into(),
        );
    }

    let spec = ServiceSpec::from_environment(horizon_home, &abs_config_path, port)?;
    let skip_service = no_service || env_truthy(NO_SERVICE_ENV);
    let mut spawned_child: Option<Child> = None;
    let service_note = if skip_service {
        spawned_child = Some(spawn_detached_daemon(&spec)?);
        None
    } else {
        match activate_user_service(&spec)? {
            ServiceActivation::Managed { note } => note,
            ServiceActivation::DetachedFallback { note } => {
                spawned_child = Some(spawn_detached_daemon(&spec)?);
                Some(note)
            }
        }
    };

    let (status, code) = wait_for_running_home_and_code(horizon_home, &mut spawned_child, &spec.log_file)?;
    let rendered = format_home_summary(&status, &code, service_note.as_deref())?;
    print!("{rendered}");
    Ok(())
}

fn execute_run(horizon_home: &HorizonHome, config_path: &Path, options: HomeDaemonOptions) -> Result<(), String> {
    if options.share_desktop.is_some() {
        desktop::check_session()?;
    }
    let abs_config_path = service::absolutize_path(config_path, "config path")?;
    let config = crate::load_config(&abs_config_path)?;
    let exit = run_home_daemon(horizon_home, abs_config_path, config, options)?;
    match exit {
        HomeDaemonExit::Stopped => Ok(()),
        HomeDaemonExit::Restart => Err(restart_in_place()),
    }
}

/// Replaces this process with a new `horizon home run` without the temporary
/// desktop share. The process ID stays, so a `systemd --user`
/// unit or a `LaunchAgent` keeps the home, and a new build at the same path
/// starts. Returns only when the start fails.
fn restart_in_place() -> String {
    let program = restart_program();
    let args = desktop::restart_args(std::env::args_os().skip(1));
    let error = Command::new(&program).args(args).exec();
    format!("could not restart Horizon home with {}: {error}", program.display())
}

/// The path of this program. Linux names a replaced program `<path> (deleted)`;
/// the new build is at `<path>`.
fn restart_program() -> PathBuf {
    let program = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("horizon"));
    if !program.exists()
        && let Some(path) = program.to_str().and_then(|path| path.strip_suffix(" (deleted)"))
    {
        return PathBuf::from(path);
    }
    program
}

fn execute_status(horizon_home: &HorizonHome) -> Result<(), String> {
    match send_control_request(horizon_home, &ControlRequest::Status) {
        Ok(ControlResponse::Status(status)) => {
            print!("{}", format_status_output(&status));
            Ok(())
        }
        Ok(_) => Err("unexpected control response for 'horizon home status'".into()),
        Err(error) => Err(error.to_string()),
    }
}

fn execute_code(horizon_home: &HorizonHome, view_and_approve: bool) -> Result<(), String> {
    let role = if view_and_approve {
        SyncDeviceRole::ViewAndApprove
    } else {
        SyncDeviceRole::Full
    };
    match send_control_request(horizon_home, &ControlRequest::CreateCode { role }) {
        Ok(ControlResponse::CodeCreated { status, code }) => {
            let ansi_color = std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
            let rendered = format_code_output_with_style(&status, &code, ansi_color)?;
            print!("{rendered}");
            Ok(())
        }
        Ok(_) => Err("unexpected control response for 'horizon home code'".into()),
        Err(error) => Err(error.to_string()),
    }
}

fn execute_devices(horizon_home: &HorizonHome) -> Result<(), String> {
    match send_control_request(horizon_home, &ControlRequest::Devices) {
        Ok(ControlResponse::Devices {
            home_name,
            devices,
            browser_pictures,
            device_pictures,
            now_ms,
        }) => {
            let rendered =
                format_devices_output_with_pictures(&home_name, &devices, &browser_pictures, &device_pictures, now_ms);
            print!("{rendered}");
            Ok(())
        }
        Ok(_) => Err("unexpected control response for 'horizon home devices'".into()),
        Err(error) => Err(error.to_string()),
    }
}

fn execute_revoke(horizon_home: &HorizonHome, target: &str) -> Result<(), String> {
    match send_control_request(
        horizon_home,
        &ControlRequest::Revoke {
            target: target.to_owned(),
        },
    ) {
        Ok(ControlResponse::Revoked {
            device_id,
            display_name,
        }) => {
            println!("Revoked {display_name} ({device_id}).");
            Ok(())
        }
        Ok(_) => Err("unexpected control response for 'horizon home revoke'".into()),
        Err(error) => Err(error.to_string()),
    }
}

fn execute_stop(horizon_home: &HorizonHome, config_path: &Path) -> Result<(), String> {
    let abs_config_path = service::absolutize_path(config_path, "config path")?;
    let spec = ServiceSpec::for_stop(horizon_home, &abs_config_path)?;
    let service_stopped = stop_installed_user_service(&spec)?;
    let ipc_stopped = match send_control_request(horizon_home, &ControlRequest::Stop) {
        Ok(ControlResponse::Stopped) => true,
        Ok(_) => return Err("unexpected control response for 'horizon home stop'".into()),
        Err(ControlIpcError::NotRunning) => false,
        Err(error) => return Err(error.to_string()),
    };

    if !service_stopped && !ipc_stopped {
        return Err(ControlIpcError::NotRunning.to_string());
    }

    let deadline = Instant::now() + STOP_WAIT_TIMEOUT;
    while Instant::now() < deadline {
        if matches!(
            send_control_request(horizon_home, &ControlRequest::Status),
            Err(ControlIpcError::NotRunning)
        ) && !socket_exists_live_or_present(horizon_home)
        {
            report_stopped(horizon_home);
            return Ok(());
        }
        std::thread::sleep(POLL_INTERVAL);
    }

    if matches!(
        send_control_request(horizon_home, &ControlRequest::Status),
        Err(ControlIpcError::NotRunning)
    ) {
        report_stopped(horizon_home);
        Ok(())
    } else {
        Err("timed out waiting for Horizon home to finish stopping".into())
    }
}

/// Reports the stop and ends the agent programs that the home kept through
/// restarts. Their holders run in scopes of their own, so the stop of the service
/// does not end them, and a stopped home must not leave them behind. This runs
/// after the home is gone: a holder refuses a second client while the home is
/// attached to it.
fn report_stopped(horizon_home: &HorizonHome) {
    println!("Stopped Horizon home.");
    match horizon_core::panel_holder::close_unshown(horizon_home, &std::collections::BTreeSet::new()) {
        Ok(holders) if holders.ended == 0 && holders.alive == 0 => {}
        Ok(holders) => {
            println!("Ended {} kept agent program(s).", holders.ended);
            if holders.alive > 0 {
                eprintln!("{} kept agent program(s) did not end.", holders.alive);
            }
        }
        Err(error) => eprintln!("Could not end the kept agent programs: {error}"),
    }
}

fn spawn_detached_daemon(spec: &ServiceSpec) -> Result<Child, String> {
    let stdout_file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&spec.log_file)
        .map_err(|error| format!("cannot open {}: {error}", spec.log_file.display()))?;
    let stderr_file = stdout_file
        .try_clone()
        .map_err(|error| format!("cannot clone log handle: {error}"))?;

    let mut cmd = Command::new(&spec.executable);
    cmd.arg("--config").arg(&spec.config_path).arg("home").arg("run");
    if let Some(port) = spec.port {
        cmd.arg("--port").arg(port.to_string());
    }
    if let Some(root) = &spec.horizon_home_override {
        cmd.env("HORIZON_HOME", root);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file))
        .process_group(0);

    cmd.spawn()
        .map_err(|error| format!("failed to start background Horizon home daemon: {error}"))
}

fn wait_for_running_home_and_code(
    horizon_home: &HorizonHome,
    spawned_child: &mut Option<Child>,
    log_file: &Path,
) -> Result<(format::HomeStatusView, horizon_core::sync::HomePairingCode), String> {
    let deadline = Instant::now() + START_READY_TIMEOUT;
    loop {
        match send_control_request(
            horizon_home,
            &ControlRequest::CreateCode {
                role: SyncDeviceRole::Full,
            },
        ) {
            Ok(ControlResponse::CodeCreated { status, code }) => return Ok((status, code)),
            Ok(_) => return Err("unexpected control response while starting Horizon home".into()),
            Err(ControlIpcError::UnsafePath(reason)) => return Err(format!("unsafe control socket path: {reason}")),
            Err(
                ControlIpcError::NotRunning
                | ControlIpcError::AlreadyRunning
                | ControlIpcError::Remote(_)
                | ControlIpcError::Transport(_),
            ) => {}
        }

        if let Some(child) = spawned_child.as_mut()
            && let Ok(Some(exit_status)) = child.try_wait()
        {
            let tail = read_log_tail(log_file);
            if tail.is_empty() {
                return Err(format!("Horizon home daemon exited early with {exit_status}"));
            }
            return Err(format!("Horizon home daemon exited early ({exit_status}): {tail}"));
        }

        if Instant::now() >= deadline {
            let tail = read_log_tail(log_file);
            if tail.is_empty() {
                return Err("timed out waiting for Horizon home service to become ready".into());
            }
            return Err(format!(
                "timed out waiting for Horizon home service to become ready ({tail})"
            ));
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

fn read_log_tail(log_file: &Path) -> String {
    let Ok(bytes) = std::fs::read(log_file) else {
        return String::new();
    };
    let start = bytes.len().saturating_sub(2048);
    String::from_utf8_lossy(&bytes[start..])
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .map_or_else(String::new, |line| line.trim().to_owned())
}

fn env_truthy(name: &str) -> bool {
    std::env::var(name).is_ok_and(|val| matches!(val.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

#[cfg(test)]
mod tests;
