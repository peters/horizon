//! Private Unix domain socket IPC between `horizon home` subcommands and the live home daemon.
//!
//! Security boundary:
//! - Socket lives at `<horizon_root>/home-ctl/ctl.sock` inside a `0700` non-symlink directory
//!   owned by the current effective UID, with socket mode `0600`.
//! - The socket gets the name `ctl.sock` only after its mode is `0600`: the server binds it
//!   under a second name in the same directory and renames it, under a file lock.
//! - Both server bind (including stale-socket cleanup) and client connect reject symbolic links,
//!   non-socket files, foreign-user ownership, and group/world permissions.
//! - Each connection carries one newline-delimited UTF-8 JSON frame bounded to
//!   [`MAX_IPC_FRAME_BYTES`] (`16 KiB`) with a `5 s` read/write timeout.

mod codec;

use std::io::{BufRead as _, BufReader, ErrorKind, Read as _, Write as _};
use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use horizon_core::restart_drain::{NoticeStore, RestartDrain, RestartNotice};
use horizon_core::sync::{
    HomeBrowserPicture, HomeDevicePicture, HomePairedDevice, HomePairingCode, SyncDeviceRole, SyncHomeService,
};
use horizon_core::{HorizonHome, HorizonHomeError, current_effective_uid, current_unix_millis};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use self::codec::{decode_request, decode_response, encode_request, encode_response};
use super::format::{HomeStatusView, resolve_revoke_target};
use super::network::NetworkStatusView;
use super::restart::RestartView;
use crate::app::headless::HeadlessStopHandle;

pub(crate) const CONTROL_SUBDIR: &str = "home-ctl";
pub(crate) const CONTROL_SOCKET_NAME: &str = "ctl.sock";
/// The name of the socket until its mode is right. It is not longer than
/// [`CONTROL_SOCKET_NAME`], because macOS allows only 103 bytes for a socket path.
pub(crate) const STAGED_SOCKET_NAME: &str = "ctl.new";
/// Serializes the starts of the homes of one directory. It is never removed.
const CONTROL_LOCK_NAME: &str = "ctl.lock";
pub(crate) const MAX_IPC_FRAME_BYTES: usize = 16 * 1024;
pub(super) const MAX_TARGET_CHARS: usize = 256;

const IPC_IO_TIMEOUT: Duration = Duration::from_secs(5);
const STALE_PROBE_TIMEOUT: Duration = Duration::from_millis(600);
const ACCEPT_POLL_INTERVAL: Duration = Duration::from_millis(15);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ControlRequest {
    Status,
    CreateCode { role: SyncDeviceRole },
    Devices,
    Revoke { target: String },
    Stop,
    RestartDrain { drain_ms: u64, reason: Option<String> },
    RestartCancel,
    RestartStatus,
    NetworkStatus,
    NetworkStop,
}

#[derive(Clone)]
pub(crate) enum ControlResponse {
    Status(HomeStatusView),
    CodeCreated {
        status: HomeStatusView,
        code: HomePairingCode,
    },
    Devices {
        home_name: String,
        devices: Vec<HomePairedDevice>,
        browser_pictures: Vec<HomeBrowserPicture>,
        device_pictures: Vec<HomeDevicePicture>,
        now_ms: u64,
    },
    Revoked {
        device_id: String,
        display_name: String,
    },
    Stopped,
    Restart(RestartView),
    RestartCancelled(RestartNotice),
    NetworkStatus(NetworkStatusView),
    NetworkStopped {
        stopped: bool,
    },
}

impl std::fmt::Debug for ControlResponse {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Status(status) => formatter.debug_tuple("Status").field(status).finish(),
            Self::CodeCreated { status, code } => formatter
                .debug_struct("CodeCreated")
                .field("status", status)
                .field("code", code)
                .finish(),
            Self::Devices {
                home_name,
                devices,
                browser_pictures,
                device_pictures,
                now_ms,
            } => formatter
                .debug_struct("Devices")
                .field("home_name", home_name)
                .field("devices", devices)
                .field("browser_pictures", browser_pictures)
                .field("device_pictures", device_pictures)
                .field("now_ms", now_ms)
                .finish(),
            Self::Revoked {
                device_id,
                display_name,
            } => formatter
                .debug_struct("Revoked")
                .field("device_id", device_id)
                .field("display_name", display_name)
                .finish(),
            Self::Stopped => formatter.write_str("Stopped"),
            Self::Restart(view) => formatter.debug_tuple("Restart").field(view).finish(),
            Self::RestartCancelled(notice) => formatter.debug_tuple("RestartCancelled").field(notice).finish(),
            Self::NetworkStatus(view) => formatter.debug_tuple("NetworkStatus").field(view).finish(),
            Self::NetworkStopped { stopped } => formatter
                .debug_struct("NetworkStopped")
                .field("stopped", stopped)
                .finish(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum ControlIpcError {
    #[error("Horizon home is not running. Start it with 'horizon home'.")]
    NotRunning,
    #[error("Horizon home is already running for this HORIZON_HOME")]
    AlreadyRunning,
    #[error("unsafe control socket path: {0}")]
    UnsafePath(String),
    #[error("{0}")]
    Remote(String),
    #[error("control IPC failed: {0}")]
    Transport(String),
}

/// What the control socket of a running home reaches.
struct ControlContext {
    service: Arc<Mutex<SyncHomeService>>,
    stop_handle: HeadlessStopHandle,
    drain: RestartDrain,
    notices: NoticeStore,
}

pub(crate) struct ControlServer {
    sock_path: PathBuf,
    bound_inode: (u64, u64),
    shutdown: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl ControlServer {
    pub(crate) fn bind(
        horizon_home: &HorizonHome,
        service: Arc<Mutex<SyncHomeService>>,
        stop_handle: HeadlessStopHandle,
        drain: RestartDrain,
    ) -> Result<Self, ControlIpcError> {
        let ctl_dir = horizon_home
            .prepare_private_subdir(CONTROL_SUBDIR)
            .map_err(|error| ControlIpcError::UnsafePath(error.to_string()))?;
        let sock_path = ctl_dir.join(CONTROL_SOCKET_NAME);
        let (listener, meta) = publish_socket(&ctl_dir, &sock_path)?;
        let bound_inode = (meta.dev(), meta.ino());
        listener
            .set_nonblocking(true)
            .map_err(|error| ControlIpcError::Transport(error.to_string()))?;

        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_for_worker = Arc::clone(&shutdown);
        let context = ControlContext {
            service,
            stop_handle,
            drain,
            notices: NoticeStore::new(horizon_home.root()),
        };
        let worker = std::thread::Builder::new()
            .name("horizon-home-ipc".into())
            .spawn(move || accept_loop(&listener, &context, &shutdown_for_worker))
            .map_err(|error| ControlIpcError::Transport(error.to_string()))?;

        Ok(Self {
            sock_path,
            bound_inode,
            shutdown,
            worker: Some(worker),
        })
    }

    pub(crate) fn shutdown(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        if let Ok(meta) = std::fs::symlink_metadata(&self.sock_path)
            && !meta.file_type().is_symlink()
            && meta.file_type().is_socket()
            && (meta.dev(), meta.ino()) == self.bound_inode
        {
            let _ = std::fs::remove_file(&self.sock_path);
        }
    }
}

impl Drop for ControlServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub(crate) fn socket_exists_live_or_present(horizon_home: &HorizonHome) -> bool {
    let Ok(ctl_dir) = horizon_home.verify_private_subdir(CONTROL_SUBDIR) else {
        return false;
    };
    std::fs::symlink_metadata(ctl_dir.join(CONTROL_SOCKET_NAME)).is_ok()
}

pub(crate) fn send_control_request(
    horizon_home: &HorizonHome,
    request: &ControlRequest,
) -> Result<ControlResponse, ControlIpcError> {
    let ctl_dir = horizon_home.verify_private_subdir(CONTROL_SUBDIR).map_err(|error| {
        if matches!(&error, HorizonHomeError::Create { source, .. } if source.kind() == ErrorKind::NotFound) {
            ControlIpcError::NotRunning
        } else {
            ControlIpcError::UnsafePath(error.to_string())
        }
    })?;
    let sock_path = ctl_dir.join(CONTROL_SOCKET_NAME);
    send_request_at(&sock_path, request, IPC_IO_TIMEOUT)
}

/// Binds the socket under its second name, sets its mode and then gives it its
/// final name, so that no client sees `ctl.sock` with the mode of the umask.
///
/// A rename replaces an existing socket. The lock keeps another home from
/// publishing its socket between the check of the slot and the rename.
fn publish_socket(ctl_dir: &Path, sock_path: &Path) -> Result<(UnixListener, std::fs::Metadata), ControlIpcError> {
    let transport = |error: std::io::Error| ControlIpcError::Transport(error.to_string());
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(ctl_dir.join(CONTROL_LOCK_NAME))
        .map_err(transport)?;
    lock.lock().map_err(transport)?;
    prepare_socket_slot(sock_path)?;

    // A home that ended between its bind and its rename leaves this name.
    let staged = ctl_dir.join(STAGED_SOCKET_NAME);
    match std::fs::remove_file(&staged) {
        Err(error) if error.kind() != ErrorKind::NotFound => return Err(transport(error)),
        _ => {}
    }
    let listener = UnixListener::bind(&staged).map_err(transport)?;
    let published = std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o600))
        .map_err(transport)
        .and_then(|()| verify_socket_file(&staged))
        .and_then(|meta| {
            std::fs::rename(&staged, sock_path).map_err(transport)?;
            Ok(meta)
        });
    if published.is_err() {
        let _ = std::fs::remove_file(&staged);
    }
    published.map(|meta| (listener, meta))
}

fn prepare_socket_slot(sock_path: &Path) -> Result<(), ControlIpcError> {
    let meta = match std::fs::symlink_metadata(sock_path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(ControlIpcError::Transport(error.to_string())),
    };
    validate_socket_metadata(sock_path, &meta)?;
    match send_request_at(sock_path, &ControlRequest::Status, STALE_PROBE_TIMEOUT) {
        Ok(_) => return Err(ControlIpcError::AlreadyRunning),
        Err(ControlIpcError::NotRunning) => {}
        Err(ControlIpcError::UnsafePath(reason)) => return Err(ControlIpcError::UnsafePath(reason)),
        Err(ControlIpcError::AlreadyRunning | ControlIpcError::Remote(_) | ControlIpcError::Transport(_)) => {
            if UnixStream::connect(sock_path).is_ok() {
                return Err(ControlIpcError::AlreadyRunning);
            }
        }
    }
    let recheck =
        std::fs::symlink_metadata(sock_path).map_err(|error| ControlIpcError::Transport(error.to_string()))?;
    validate_socket_metadata(sock_path, &recheck)?;
    std::fs::remove_file(sock_path).map_err(|error| ControlIpcError::Transport(error.to_string()))
}

fn verify_socket_file(sock_path: &Path) -> Result<std::fs::Metadata, ControlIpcError> {
    let meta = match std::fs::symlink_metadata(sock_path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == ErrorKind::NotFound => return Err(ControlIpcError::NotRunning),
        Err(error) => return Err(ControlIpcError::Transport(error.to_string())),
    };
    validate_socket_metadata(sock_path, &meta)?;
    Ok(meta)
}

fn validate_socket_metadata(sock_path: &Path, meta: &std::fs::Metadata) -> Result<(), ControlIpcError> {
    if meta.file_type().is_symlink() {
        return Err(ControlIpcError::UnsafePath(format!(
            "{} is a symbolic link",
            sock_path.display()
        )));
    }
    if !meta.file_type().is_socket() {
        return Err(ControlIpcError::UnsafePath(format!(
            "{} is not a Unix socket",
            sock_path.display()
        )));
    }
    if meta.uid() != current_effective_uid() {
        return Err(ControlIpcError::UnsafePath(format!(
            "{} belongs to another user",
            sock_path.display()
        )));
    }
    if meta.mode() & 0o077 != 0 {
        return Err(ControlIpcError::UnsafePath(format!(
            "{} is accessible to group or other users",
            sock_path.display()
        )));
    }
    Ok(())
}

fn send_request_at(
    sock_path: &Path,
    request: &ControlRequest,
    timeout: Duration,
) -> Result<ControlResponse, ControlIpcError> {
    let _ = verify_socket_file(sock_path)?;
    let mut stream = match UnixStream::connect(sock_path) {
        Ok(stream) => stream,
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => {
            return Err(ControlIpcError::NotRunning);
        }
        Err(error) => return Err(ControlIpcError::Transport(error.to_string())),
    };
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let mut payload = encode_request(request).to_string();
    payload.push('\n');
    if payload.len() > MAX_IPC_FRAME_BYTES {
        return Err(ControlIpcError::Transport(
            "control request exceeds maximum size".into(),
        ));
    }
    stream
        .write_all(payload.as_bytes())
        .and_then(|()| stream.flush())
        .map_err(|error| ControlIpcError::Transport(error.to_string()))?;

    let raw_line = Zeroizing::new(read_bounded_line(&mut stream)?);
    decode_response(&raw_line)
}

fn accept_loop(listener: &UnixListener, context: &ControlContext, shutdown: &AtomicBool) {
    while !shutdown.load(Ordering::Acquire) && !context.stop_handle.is_stopped() {
        match listener.accept() {
            Ok((mut stream, _)) => {
                // On BSD/macOS, accepted sockets inherit O_NONBLOCK from the listener;
                // switch to blocking mode so SO_RCVTIMEO / SO_SNDTIMEO apply cleanly.
                if let Err(error) = stream.set_nonblocking(false) {
                    tracing::debug!(%error, "could not set accepted home control socket to blocking mode");
                    continue;
                }
                let should_stop = handle_client(&mut stream, context);
                if should_stop {
                    shutdown.store(true, Ordering::Release);
                    return;
                }
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                std::thread::sleep(ACCEPT_POLL_INTERVAL);
            }
            Err(error) => {
                tracing::debug!(%error, "home control socket accept error");
                std::thread::sleep(ACCEPT_POLL_INTERVAL);
            }
        }
    }
}

fn handle_client(stream: &mut UnixStream, context: &ControlContext) -> bool {
    let _ = stream.set_read_timeout(Some(IPC_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IPC_IO_TIMEOUT));

    let raw_line = match read_bounded_line(stream) {
        Ok(line) => line,
        Err(error) => {
            let _ = write_json_line(stream, &json!({ "ok": false, "error": error.to_string() }));
            return false;
        }
    };
    let request = match decode_request(&raw_line) {
        Ok(req) => req,
        Err(message) => {
            let _ = write_json_line(stream, &json!({ "ok": false, "error": message }));
            return false;
        }
    };

    let mut stop_requested = false;
    let reply = match dispatch_request(request, context, &mut stop_requested) {
        Ok(response) => encode_response(&response),
        Err(message) => Zeroizing::new(json!({ "ok": false, "error": message }).to_string()),
    };
    let _ = write_raw_json_line(stream, &reply);
    if stop_requested {
        context.stop_handle.stop();
    }
    stop_requested
}

fn dispatch_request(
    request: ControlRequest,
    context: &ControlContext,
    stop_requested: &mut bool,
) -> Result<ControlResponse, String> {
    let service = &context.service;
    match request {
        ControlRequest::Status => {
            let svc = service.lock().unwrap_or_else(PoisonError::into_inner);
            let mut status = HomeStatusView::from_service(&svc)?;
            status.pending_restart = context.drain.status().notice;
            Ok(ControlResponse::Status(status))
        }
        ControlRequest::CreateCode { role } => {
            let svc = service.lock().unwrap_or_else(PoisonError::into_inner);
            let code = svc.create_code(role).map_err(|error| error.to_string())?;
            let status = HomeStatusView::from_service(&svc)?;
            Ok(ControlResponse::CodeCreated { status, code })
        }
        ControlRequest::Devices => {
            let svc = service.lock().unwrap_or_else(PoisonError::into_inner);
            let status = HomeStatusView::from_service(&svc)?;
            let browser_pictures = svc.browser_pictures();
            let device_pictures = svc.device_pictures();
            Ok(ControlResponse::Devices {
                home_name: status.home_name,
                devices: status.devices,
                browser_pictures,
                device_pictures,
                now_ms: status.now_ms,
            })
        }
        ControlRequest::Revoke { target } => {
            let svc = service.lock().unwrap_or_else(PoisonError::into_inner);
            let devices = svc.devices().map_err(|error| error.to_string())?;
            let matched = resolve_revoke_target(&devices, &target)
                .map_err(|error| error.to_string())?
                .clone();
            let removed = svc.revoke(&matched.device_id).map_err(|error| error.to_string())?;
            if !removed {
                return Err(format!("device '{}' was already removed", matched.device_id));
            }
            Ok(ControlResponse::Revoked {
                device_id: matched.device_id,
                display_name: matched.display_name,
            })
        }
        ControlRequest::Stop => {
            *stop_requested = true;
            Ok(ControlResponse::Stopped)
        }
        ControlRequest::RestartDrain { drain_ms, reason } => begin_restart_drain(context, drain_ms, reason.as_deref()),
        ControlRequest::RestartCancel => {
            let notice = context.drain.cancel().map_err(|error| error.to_string())?;
            context
                .notices
                .clear()
                .map_err(|error| format!("cancelled the restart, but could not remove its notice: {error}"))?;
            Ok(ControlResponse::RestartCancelled(notice))
        }
        ControlRequest::RestartStatus => Ok(ControlResponse::Restart(restart_view(&context.drain))),
        ControlRequest::NetworkStatus => {
            let svc = service.lock().unwrap_or_else(PoisonError::into_inner);
            Ok(ControlResponse::NetworkStatus(NetworkStatusView::from_service(&svc)))
        }
        ControlRequest::NetworkStop => {
            let svc = service.lock().unwrap_or_else(PoisonError::into_inner);
            Ok(ControlResponse::NetworkStopped {
                stopped: svc.stop_network_share(),
            })
        }
    }
}

/// Writes the notice before the drain starts, so that the agent hooks can
/// read every notice that the home loop drains for.
fn begin_restart_drain(
    context: &ControlContext,
    drain_ms: u64,
    reason: Option<&str>,
) -> Result<ControlResponse, String> {
    context.drain.check_can_begin().map_err(|error| error.to_string())?;
    let notice =
        RestartNotice::new(now_ms(), Duration::from_millis(drain_ms), reason).map_err(|error| error.to_string())?;
    context
        .notices
        .write(&notice)
        .map_err(|error| format!("could not write the restart notice: {error}"))?;
    context.drain.begin(notice).map_err(|error| error.to_string())?;
    Ok(ControlResponse::Restart(restart_view(&context.drain)))
}

fn restart_view(drain: &RestartDrain) -> RestartView {
    let status = drain.status();
    RestartView {
        notice: status.notice,
        working_agents: u64::try_from(status.working_agents).unwrap_or(u64::MAX),
        restarting: status.restarting,
        now_ms: now_ms(),
    }
}

fn now_ms() -> u64 {
    u64::try_from(current_unix_millis()).unwrap_or(0)
}

fn read_bounded_line(stream: &mut UnixStream) -> Result<String, ControlIpcError> {
    let cap = u64::try_from(MAX_IPC_FRAME_BYTES).unwrap_or(u64::MAX).saturating_add(1);
    let mut reader = BufReader::new(stream.take(cap));
    let mut line = String::new();
    let bytes = reader
        .read_line(&mut line)
        .map_err(|error| ControlIpcError::Transport(error.to_string()))?;
    if bytes == 0 {
        return Err(ControlIpcError::Transport("unexpected EOF on control socket".into()));
    }
    if line.len() > MAX_IPC_FRAME_BYTES || !line.ends_with('\n') {
        return Err(ControlIpcError::Transport(format!(
            "control frame exceeds {MAX_IPC_FRAME_BYTES} bytes or lacks newline"
        )));
    }
    Ok(line)
}

fn write_json_line(stream: &mut UnixStream, value: &Value) -> std::io::Result<()> {
    write_raw_json_line(stream, &value.to_string())
}

fn write_raw_json_line(stream: &mut UnixStream, encoded: &str) -> std::io::Result<()> {
    stream.write_all(encoded.as_bytes())?;
    stream.write_all(b"\n")?;
    stream.flush()
}
