//! A foreground, single-viewer Home. The platform picker owns consent and the selected output.
#![forbid(unsafe_code)]

mod adapter;
mod bridge;
mod protocol;

use std::io::{self, IsTerminal};
use std::os::unix::fs::PermissionsExt;
use std::process::ExitCode;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use horizon_core::sync::{
    SyncDeviceRole, SyncError, SyncHomeConfig, SyncHomeService, SyncNodeCatalog, SyncWorkspaceSummary,
    discover_home_tailnet,
};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use thiserror::Error;
use uuid::Uuid;

use bridge::Bridge;

const SESSION_LIMIT: Duration = Duration::from_hours(1);
const POLL: Duration = Duration::from_millis(100);
const WORKSPACE: &str = "desktop";
const USAGE: &str = "Usage: horizon-desktop-host [--control] [--tailnet]\n\
    Choose one display locally. The default is view only on loopback.\n\
    --control also requests local permission for pointer and keyboard input.\n\
    --tailnet also listens on this computer's active Tailscale addresses.\n\
    Give the one-use code only to the intended viewer. Ctrl+C ends the session.\n\
    OpenH264 Video Codec provided by Cisco Systems, Inc.";

#[derive(Debug, Error)]
enum HostError {
    #[error("use a foreground terminal for the picker and the one-time pairing code")]
    Terminal,
    #[error("no active Tailscale address is available")]
    Tailnet,
    #[error("desktop sharing was cancelled or the local display is unavailable")]
    Cancelled,
    #[error("desktop adapter: {0}")]
    Adapter(#[from] io::Error),
    #[error("desktop service: {0}")]
    Home(#[from] SyncError),
    #[error("{USAGE}")]
    Usage,
}

#[derive(Default)]
struct Options {
    control: bool,
    tailnet: bool,
}

fn parse(args: impl Iterator<Item = String>) -> Result<Option<Options>, HostError> {
    let mut options = Options::default();
    for arg in args {
        match arg.as_str() {
            "--control" if !options.control => options.control = true,
            "--tailnet" if !options.tailnet => options.tailnet = true,
            "--help" | "-h" => return Ok(None),
            _ => return Err(HostError::Usage),
        }
    }
    Ok(Some(options))
}

fn foreground() -> bool {
    io::stderr().is_terminal() && rustix::termios::tcgetpgrp(io::stdin()).is_ok_and(|g| g == rustix::process::getpgrp())
}

fn catalog(source: &Bridge) -> SyncNodeCatalog {
    SyncNodeCatalog {
        workspaces: vec![SyncWorkspaceSummary {
            workspace_id: WORKSPACE.into(),
            name: "Desktop".into(),
            ..Default::default()
        }],
        panels: vec![source.registration(WORKSPACE)],
        ..Default::default()
    }
}

fn config(path: &std::path::Path, tailnet: bool) -> Result<SyncHomeConfig, HostError> {
    let addresses = if tailnet {
        let discovery = discover_home_tailnet();
        if !discovery.tailscale_online || !discovery.tailscale_status.is_ready() || discovery.tailnet_ips.is_empty() {
            return Err(HostError::Tailnet);
        }
        discovery.tailnet_ips
    } else {
        Vec::new()
    };
    let mut cfg = SyncHomeConfig::new(path.into(), Uuid::new_v4().to_string(), "Shared desktop")
        .with_port(0)
        .with_tailnet_ips(addresses);
    cfg.desktop_only = true;
    Ok(cfg)
}

fn serve(home: &SyncHomeService, source: &Bridge, options: &Options) -> Result<(), HostError> {
    home.set_catalog(catalog(source));
    let role = if options.control {
        SyncDeviceRole::Full
    } else {
        SyncDeviceRole::ViewAndApprove
    };
    let address = if options.tailnet {
        home.tailnet_ws_url().ok_or(HostError::Tailnet)?
    } else {
        home.loopback_ws_url()
    };
    let code = home.create_code(role)?;
    let address = address.trim_start_matches("ws://").trim_end_matches("/sync");
    eprintln!(
        "Address: {address}\nOne-time code: {}\nCtrl+C stops sharing. Maximum duration: 60 minutes.",
        code.code()
    );
    let start = Instant::now();
    let mut connected = false;
    let mut dimensions = None;
    while !source.stopped.load(Ordering::Acquire) && foreground() && start.elapsed() < SESSION_LIMIT {
        let viewers = home.online_away_device_count();
        if viewers > 1 || (connected && viewers == 0) {
            break;
        }
        if !connected && viewers == 1 {
            connected = true;
            eprintln!("Viewer connected. Use Ctrl+C to stop.");
        }
        if !connected
            && std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
                >= u128::from(code.expires_at_ms)
        {
            eprintln!("Pairing code expired.");
            break;
        }
        source.release_idle_input(Instant::now());
        let current = source.dimensions();
        if dimensions != current {
            dimensions = current;
            home.set_catalog(catalog(source));
        }
        std::thread::sleep(POLL);
    }
    Ok(())
}

fn private_root() -> io::Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix("horizon-desktop-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
}

fn run() -> Result<(), HostError> {
    let Some(options) = parse(std::env::args().skip(1))? else {
        println!("{USAGE}");
        return Ok(());
    };
    if !foreground() {
        return Err(HostError::Terminal);
    }
    let stopped = Arc::new(AtomicBool::new(false));
    for signal in [SIGINT, SIGTERM, SIGHUP] {
        signal_hook::flag::register(signal, Arc::clone(&stopped))?;
    }
    let private = private_root()?;
    let cfg = config(private.path(), options.tailnet)?;
    eprintln!("Choose one display. The viewer can see its windows, notifications and pointer.");
    if options.control {
        eprintln!("Control requested. The viewer can type in any active app, including on other displays.");
    }
    eprintln!("OpenH264 Video Codec provided by Cisco Systems, Inc.");
    let mut adapter = adapter::Adapter::start(options.control, Arc::clone(&stopped))?;
    let started = Instant::now();
    while !adapter.source.ready.load(Ordering::Acquire) {
        if stopped.load(Ordering::Acquire) || !foreground() || started.elapsed() > Duration::from_secs(120) {
            return Err(HostError::Cancelled);
        }
        std::thread::sleep(POLL);
    }
    if stopped.load(Ordering::Acquire) || !foreground() {
        return Err(HostError::Cancelled);
    }
    let mut home = SyncHomeService::start(cfg)?;
    let result = serve(&home, &adapter.source, &options);
    adapter.close();
    home.stop(Duration::from_secs(3));
    eprintln!("Desktop session ended.");
    result
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests;
