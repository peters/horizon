//! Private host coordination for the public `machine` MCP tool.
//!
//! Requests and answers travel through `<runtime-root>/runtime/machine-requests/`
//! (mode `0700` on Unix) using private `0600` atomic files, `O_NOFOLLOW` reads
//! bounded to [`MAX_MACHINE_IPC_BYTES`], exclusive queue locking, and stale-file
//! pruning.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use browserctl_control::manifest::{AgentIdentity, now_millis, valid_host_instance};
use browserctl_control::paths::{BrowserRuntimePaths, safe_local_id};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use uuid::Uuid;

use crate::machines_file::{
    RegisteredMachine, RegisteredMachinePatch, load_registered_machines, remove_registered_machine,
    upsert_registered_machine_patch, validate_machine_name, validate_registered_machine_patch, validate_remote_folder,
    validate_session_name,
};
use crate::panel::PanelKind;

use super::queue::{MAX_PENDING_REQUESTS, validate_actor};

/// Maximum bytes read from a single machine IPC request or result file.
pub const MAX_MACHINE_IPC_BYTES: u64 = 128 * 1024;

const REQUEST_RETENTION: Duration = Duration::from_mins(5);

#[cfg(not(test))]
const LOCK_WAIT: Duration = Duration::from_secs(2);
#[cfg(test)]
const LOCK_WAIT: Duration = Duration::from_secs(10);
const LOCK_RETRY: Duration = Duration::from_millis(5);

/// Panel preset launched inside a remote `tmux` session by `machine(open)`.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MachinePanelPreset {
    #[default]
    Shell,
    Claude,
    Codex,
    OpenCode,
    Agy,
    KiloCode,
    Pi,
    Grok,
}

impl MachinePanelPreset {
    /// Horizon panel kind launched inside the remote `tmux` session.
    #[must_use]
    pub const fn panel_kind(self) -> PanelKind {
        match self {
            Self::Shell => PanelKind::Shell,
            Self::Claude => PanelKind::Claude,
            Self::Codex => PanelKind::Codex,
            Self::OpenCode => PanelKind::OpenCode,
            Self::Agy => PanelKind::Agy,
            Self::KiloCode => PanelKind::KiloCode,
            Self::Pi => PanelKind::Pi,
            Self::Grok => PanelKind::Grok,
        }
    }

    /// Display label for the preset.
    #[must_use]
    pub fn label(self) -> &'static str {
        self.panel_kind().display_name()
    }
}

/// Public operations for the `machine` MCP tool.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(extend("type" = "object"))]
pub enum MachineOperation {
    /// Register or partially update a machine in `<horizon_home>/machines.json`.
    ///
    /// On an existing machine (case-insensitive `name` match), omitted optional
    /// fields keep their stored values and empty strings (`""`) clear optional
    /// string fields to `None`.
    Set {
        name: String,
        host: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        user: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        port: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        identity_file: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        known_hosts_file: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folder: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        place: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        price_per_hour: Option<String>,
    },
    /// Remove a registered machine from `<horizon_home>/machines.json`.
    Remove { name: String },
    /// List registered machines in `<horizon_home>/machines.json`.
    List,
    /// Focus an existing SSH panel for this machine/session or open a new `tmux` SSH panel.
    Open {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        preset: Option<MachinePanelPreset>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folder: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        place_workspace: Option<bool>,
    },
}

impl MachineOperation {
    /// Wire name of the operation.
    #[must_use]
    pub const fn operation_name(&self) -> &'static str {
        match self {
            Self::Set { .. } => "set",
            Self::Remove { .. } => "remove",
            Self::List => "list",
            Self::Open { .. } => "open",
        }
    }

    /// Build a [`RegisteredMachinePatch`] from a `Set` operation.
    #[must_use]
    pub fn to_machine_patch(&self) -> Option<RegisteredMachinePatch> {
        match self {
            Self::Set {
                name,
                host,
                user,
                port,
                identity_file,
                known_hosts_file,
                folder,
                provider,
                size,
                place,
                price_per_hour,
            } => Some(RegisteredMachinePatch {
                name: name.clone(),
                host: host.clone(),
                user: user.clone(),
                port: *port,
                identity_file: identity_file.clone(),
                known_hosts_file: known_hosts_file.clone(),
                folder: folder.clone(),
                provider: provider.clone(),
                size: size.clone(),
                place: place.clone(),
                price_per_hour: price_per_hour.clone(),
            }),
            Self::Remove { .. } | Self::List | Self::Open { .. } => None,
        }
    }

    /// Validate all untrusted fields in this operation before queuing or applying it.
    ///
    /// # Errors
    ///
    /// Returns an error describing the first rejected field.
    pub fn validate(&self) -> crate::Result<()> {
        match self {
            Self::Set { .. } => {
                if let Some(patch) = self.to_machine_patch() {
                    let _ = validate_registered_machine_patch(&patch)?;
                }
                Ok(())
            }
            Self::Remove { name } => {
                let _ = validate_machine_name(name)?;
                Ok(())
            }
            Self::List => Ok(()),
            Self::Open {
                name, session, folder, ..
            } => {
                let _ = validate_machine_name(name)?;
                if let Some(session_name) = session.as_deref() {
                    let _ = validate_session_name(session_name)?;
                }
                if let Some(remote_folder) = folder.as_deref() {
                    let _ = validate_remote_folder(remote_folder)?;
                }
                Ok(())
            }
        }
    }
}

/// Structured answer returned by the `machine` MCP tool.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
pub struct MachineOutcome {
    pub ok: bool,
    pub operation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machines: Option<Vec<RegisteredMachine>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<RegisteredMachine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    pub live_host_notified: bool,
}

impl MachineOutcome {
    /// Construct a typed refusal or failure outcome.
    #[must_use]
    pub fn failed(operation: &str, code: &str, error: impl Into<String>, live_host_notified: bool) -> Self {
        Self {
            ok: false,
            operation: operation.to_owned(),
            code: Some(code.to_owned()),
            error: Some(error.into()),
            machines: None,
            machine: None,
            panel_id: None,
            session: None,
            live_host_notified,
        }
    }

    /// Construct a successful `set` outcome.
    #[must_use]
    pub fn set_ok(machine: RegisteredMachine, machines: Vec<RegisteredMachine>, live_host_notified: bool) -> Self {
        Self {
            ok: true,
            operation: "set".to_owned(),
            code: None,
            error: None,
            machines: Some(machines),
            machine: Some(machine),
            panel_id: None,
            session: None,
            live_host_notified,
        }
    }

    /// Construct a successful `remove` outcome.
    #[must_use]
    pub fn removed(machines: Vec<RegisteredMachine>, live_host_notified: bool) -> Self {
        Self {
            ok: true,
            operation: "remove".to_owned(),
            code: None,
            error: None,
            machines: Some(machines),
            machine: None,
            panel_id: None,
            session: None,
            live_host_notified,
        }
    }

    /// Construct a successful `list` outcome.
    #[must_use]
    pub fn listed(machines: Vec<RegisteredMachine>, live_host_notified: bool) -> Self {
        Self {
            ok: true,
            operation: "list".to_owned(),
            code: None,
            error: None,
            machines: Some(machines),
            machine: None,
            panel_id: None,
            session: None,
            live_host_notified,
        }
    }

    /// Construct a successful `open` outcome from a live Horizon host.
    #[must_use]
    pub fn opened(machine: Option<RegisteredMachine>, panel_id: String, session: Option<String>) -> Self {
        Self {
            ok: true,
            operation: "open".to_owned(),
            code: None,
            error: None,
            machines: None,
            machine,
            panel_id: Some(panel_id),
            session,
            live_host_notified: true,
        }
    }
}

/// Execute a file-backed `machine` operation (`set`, `remove`, or `list`)
/// atomically against `machines_path`.
#[must_use]
pub fn execute_machines_file_operation(
    machines_path: &Path,
    operation: &MachineOperation,
    live_host_notified: bool,
) -> MachineOutcome {
    match operation {
        MachineOperation::Set { .. } => {
            let Some(patch) = operation.to_machine_patch() else {
                return MachineOutcome::failed("set", "invalid_input", "missing machine payload", live_host_notified);
            };
            if let Err(error) = validate_registered_machine_patch(&patch) {
                return MachineOutcome::failed("set", "invalid_input", error.to_string(), live_host_notified);
            }
            match upsert_registered_machine_patch(machines_path, &patch) {
                Ok((machine, machines)) => MachineOutcome::set_ok(machine, machines, live_host_notified),
                Err(error) => MachineOutcome::failed("set", "storage_error", error.to_string(), live_host_notified),
            }
        }
        MachineOperation::Remove { name } => {
            let checked = match validate_machine_name(name) {
                Ok(name) => name,
                Err(error) => {
                    return MachineOutcome::failed("remove", "invalid_input", error.to_string(), live_host_notified);
                }
            };
            match remove_registered_machine(machines_path, &checked) {
                Ok((_removed, machines)) => MachineOutcome::removed(machines, live_host_notified),
                Err(error) => MachineOutcome::failed("remove", "storage_error", error.to_string(), live_host_notified),
            }
        }
        MachineOperation::List => match load_registered_machines(machines_path) {
            Ok(machines) => MachineOutcome::listed(machines, live_host_notified),
            Err(error) => MachineOutcome::failed("list", "storage_error", error.to_string(), live_host_notified),
        },
        MachineOperation::Open { .. } => MachineOutcome::failed(
            "open",
            "host_unavailable",
            "machine open requires a running Horizon window in this Horizon home, or an agent launched inside Horizon",
            false,
        ),
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Request {
    pub request_id: String,
    pub actor: String,
    pub host_instance: String,
    pub deadline_at_millis: i64,
    pub operation: MachineOperation,
}

#[derive(Deserialize, Serialize)]
struct ResultEnvelope {
    actor: String,
    host_instance: String,
    outcome: MachineOutcome,
}

fn directory(root: &Path) -> PathBuf {
    root.join("runtime").join("machine-requests")
}

fn path(root: &Path, id: &str, kind: &str) -> PathBuf {
    directory(root).join(format!("{}.{kind}.json", safe_local_id(id)))
}

/// Queue a bounded machine request under the default runtime root.
///
/// # Errors
///
/// Rejects missing host identity, invalid actors, invalid operations, full
/// queues, non-private directories, and storage failures.
pub fn enqueue(identity: AgentIdentity<'_>, operation: MachineOperation, timeout: Duration) -> io::Result<Request> {
    enqueue_at(BrowserRuntimePaths::resolve().root(), identity, operation, timeout)
}

/// Queue a bounded machine request under an explicit runtime root.
///
/// # Errors
///
/// Rejects missing host identity, invalid actors, invalid operations, full
/// queues, non-private directories, and storage failures.
pub fn enqueue_at(
    root: &Path,
    identity: AgentIdentity<'_>,
    operation: MachineOperation,
    timeout: Duration,
) -> io::Result<Request> {
    validate_actor(identity.actor)?;
    let host = identity.host_instance.filter(|host| valid_host_instance(host));
    if !identity.workspace_scoped() || host.is_none() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "machine host dispatch requires a workspace-scoped actor and valid host identity",
        ));
    }
    operation
        .validate()
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error.to_string()))?;

    let dir = private_directory(root)?;
    let _lock = QueueLock::acquire(&dir)?;
    prune_at(&dir)?;
    if request_count(&dir)? >= MAX_PENDING_REQUESTS {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "Machine request queue is full",
        ));
    }
    let request = Request {
        request_id: browserctl_core::new_action_id(),
        actor: identity.actor.into(),
        host_instance: host.unwrap_or_default().into(),
        deadline_at_millis: now_millis().saturating_add(i64::try_from(timeout.as_millis()).unwrap_or(i64::MAX)),
        operation,
    };
    write_private_json(&dir, &path(root, &request.request_id, "request"), &request)?;
    Ok(request)
}

/// Remove an unclaimed request belonging to the exact caller.
///
/// # Errors
///
/// Returns storage errors or a mismatched request identity.
pub fn cancel(request: &Request) -> io::Result<()> {
    cancel_at(BrowserRuntimePaths::resolve().root(), request)
}

/// Same as [`cancel`], against an explicit runtime root.
///
/// # Errors
///
/// Returns storage errors or a mismatched request identity.
pub fn cancel_at(root: &Path, request: &Request) -> io::Result<()> {
    let dir = directory(root);
    if !dir.exists() {
        return Ok(());
    }
    verify_readable_directory(&dir)?;
    let _lock = QueueLock::acquire(&dir)?;
    let file = path(root, &request.request_id, "request");
    let Some(pending) = read_private_json::<Request>(&file)? else {
        return Ok(());
    };
    if pending.request_id != request.request_id
        || pending.actor != request.actor
        || pending.host_instance != request.host_instance
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Machine request identity mismatch",
        ));
    }
    match std::fs::remove_file(file) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Whether this host has a machine request waiting. Does not claim or remove it.
///
/// # Errors
///
/// Returns coordination I/O errors. Malformed individual requests are ignored.
pub fn has_pending(host: &str) -> io::Result<bool> {
    has_pending_at(BrowserRuntimePaths::resolve().root(), host)
}

/// Same as [`has_pending`], against an explicit runtime root.
///
/// # Errors
///
/// Returns coordination I/O errors. Malformed individual requests are ignored.
pub fn has_pending_at(root: &Path, host: &str) -> io::Result<bool> {
    let dir = directory(root);
    if !dir.exists() {
        return Ok(false);
    }
    verify_readable_directory(&dir)?;
    let _lock = QueueLock::acquire(&dir)?;
    for entry in std::fs::read_dir(&dir)? {
        let entry = entry?;
        if !entry.file_name().to_string_lossy().ends_with(".request.json") {
            continue;
        }
        let Ok(Some(request)) = read_private_json::<Request>(&entry.path()) else {
            continue;
        };
        if request.host_instance == host && entry.path() == path(root, &request.request_id, "request") {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Atomically claim only machine requests addressed to this host.
///
/// # Errors
///
/// Returns coordination I/O errors. Malformed individual requests cannot block the queue.
pub fn claim(host: &str) -> io::Result<Vec<Request>> {
    claim_at(BrowserRuntimePaths::resolve().root(), host)
}

/// Same as [`claim`], against an explicit runtime root.
///
/// # Errors
///
/// Returns coordination I/O errors. Malformed individual requests cannot block the queue.
pub fn claim_at(root: &Path, host: &str) -> io::Result<Vec<Request>> {
    let dir = directory(root);
    if !dir.exists() {
        return Ok(Vec::new());
    }
    verify_readable_directory(&dir)?;
    let _lock = QueueLock::acquire(&dir)?;
    prune_at(&dir)?;
    let mut requests = Vec::new();
    for entry in std::fs::read_dir(&dir)? {
        let entry = entry?;
        if !entry.file_name().to_string_lossy().ends_with(".request.json") {
            continue;
        }
        let Ok(Some(request)) = read_private_json::<Request>(&entry.path()) else {
            continue;
        };
        if request.host_instance != host || entry.path() != path(root, &request.request_id, "request") {
            continue;
        }
        std::fs::remove_file(entry.path())?;
        requests.push(request);
    }
    Ok(requests)
}

/// Publish a host result under the default runtime root.
///
/// # Errors
///
/// Returns storage failures; callers must not replay a mutation on failure.
pub fn complete(request: &Request, outcome: MachineOutcome) -> io::Result<()> {
    complete_at(BrowserRuntimePaths::resolve().root(), request, outcome)
}

/// Same as [`complete`], against an explicit runtime root.
///
/// # Errors
///
/// Returns storage failures; callers must not replay a mutation on failure.
pub fn complete_at(root: &Path, request: &Request, outcome: MachineOutcome) -> io::Result<()> {
    let dir = private_directory(root)?;
    write_private_json(
        &dir,
        &path(root, &request.request_id, "result"),
        &ResultEnvelope {
            actor: request.actor.clone(),
            host_instance: request.host_instance.clone(),
            outcome,
        },
    )
}

/// Consume only a result for the exact requesting actor and host.
///
/// # Errors
///
/// Returns storage failures or a mismatched result identity.
pub fn take_result(request: &Request) -> io::Result<Option<MachineOutcome>> {
    take_result_at(BrowserRuntimePaths::resolve().root(), request)
}

/// Same as [`take_result`], against an explicit runtime root.
///
/// # Errors
///
/// Returns storage failures or a mismatched result identity.
pub fn take_result_at(root: &Path, request: &Request) -> io::Result<Option<MachineOutcome>> {
    let dir = directory(root);
    if !dir.exists() {
        return Ok(None);
    }
    verify_readable_directory(&dir)?;
    let result_path = path(root, &request.request_id, "result");
    let Some(result) = read_private_json::<ResultEnvelope>(&result_path)? else {
        return Ok(None);
    };
    if result.actor != request.actor || result.host_instance != request.host_instance {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Machine result identity mismatch",
        ));
    }
    match std::fs::remove_file(result_path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    Ok(Some(result.outcome))
}

struct QueueLock {
    _file: File,
}

impl QueueLock {
    fn acquire(dir: &Path) -> io::Result<Self> {
        let lock_path = dir.join("queue.json.lock");
        let file = open_private_lock(&lock_path)?;
        let deadline = Instant::now() + LOCK_WAIT;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Self { _file: file }),
                Err(TryLockError::WouldBlock) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            format!("timed out waiting for machine queue lock {}", lock_path.display()),
                        ));
                    }
                    std::thread::sleep(remaining.min(LOCK_RETRY));
                    if Instant::now() >= deadline {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            format!("timed out waiting for machine queue lock {}", lock_path.display()),
                        ));
                    }
                }
                Err(TryLockError::Error(error)) => return Err(error),
            }
        }
    }
}

fn request_count(dir: &Path) -> io::Result<usize> {
    Ok(std::fs::read_dir(dir)?
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".request.json"))
        .count())
}

fn prune_at(dir: &Path) -> io::Result<()> {
    let stale_before = SystemTime::now()
        .checked_sub(REQUEST_RETENTION)
        .unwrap_or(SystemTime::UNIX_EPOCH);
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let file_path = entry.path();
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy();
        let is_queue_file = name.ends_with(".request.json") || name.ends_with(".result.json");
        let is_stale = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .is_ok_and(|modified| modified < stale_before);
        if !is_queue_file || !is_stale {
            continue;
        }
        match std::fs::remove_file(file_path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(unix)]
fn private_directory(root: &Path) -> io::Result<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _};

    let runtime = root.join("runtime");
    if let Ok(meta) = std::fs::symlink_metadata(&runtime)
        && (!meta.is_dir() || meta.file_type().is_symlink())
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is not a private runtime directory", runtime.display()),
        ));
    }
    let dir = directory(root);
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
    let metadata = std::fs::symlink_metadata(&dir)?;
    if !metadata.is_dir()
        || metadata.file_type().is_symlink()
        || metadata.uid() != rustix::process::geteuid().as_raw()
        || metadata.mode() & 0o077 != 0
        || metadata.mode() & 0o700 != 0o700
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is not a private machine-requests directory", dir.display()),
        ));
    }
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    Ok(dir)
}

#[cfg(not(unix))]
fn private_directory(root: &Path) -> io::Result<PathBuf> {
    let dir = directory(root);
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

#[cfg(unix)]
fn verify_readable_directory(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt as _;

    if let Some(parent) = dir.parent()
        && std::fs::symlink_metadata(parent).is_ok_and(|meta| !meta.is_dir() || meta.file_type().is_symlink())
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is not a private runtime directory", parent.display()),
        ));
    }
    let metadata = std::fs::symlink_metadata(dir)?;
    if !metadata.is_dir()
        || metadata.file_type().is_symlink()
        || metadata.uid() != rustix::process::geteuid().as_raw()
        || metadata.mode() & 0o077 != 0
        || metadata.mode() & 0o700 != 0o700
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is not a private machine-requests directory", dir.display()),
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
fn verify_readable_directory(dir: &Path) -> io::Result<()> {
    let metadata = std::fs::symlink_metadata(dir)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is not a valid machine-requests directory", dir.display()),
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn open_private_lock(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::MetadataExt as _;

    use rustix::fs::{Mode, OFlags};

    let fd = rustix::fs::open(
        path,
        OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )
    .map_err(io::Error::from)?;
    let file = File::from(fd);
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.uid() != rustix::process::geteuid().as_raw() || metadata.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is not a private queue lock file", path.display()),
        ));
    }
    Ok(file)
}

#[cfg(not(unix))]
fn open_private_lock(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(path)
}

fn write_private_json(dir: &Path, target: &Path, value: &impl Serialize) -> io::Result<()> {
    let encoded = serde_json::to_vec(value).map_err(io::Error::other)?;
    if encoded.len() as u64 > MAX_MACHINE_IPC_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("machine IPC payload exceeds {MAX_MACHINE_IPC_BYTES} bytes"),
        ));
    }
    let temp = dir.join(format!(".{}.tmp", Uuid::new_v4()));
    let write_result = (|| -> io::Result<()> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut file = options.open(&temp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(&encoded)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = write_result {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    if let Err(error) = std::fs::rename(&temp, target) {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    Ok(())
}

#[cfg(unix)]
fn read_private_json<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    use std::os::unix::fs::MetadataExt as _;

    use rustix::fs::{Mode, OFlags};
    use rustix::io::Errno;

    let fd = match rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Ok(None),
        Err(Errno::LOOP) => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{} must not be a symbolic link", path.display()),
            ));
        }
        Err(error) => return Err(io::Error::from(error)),
    };
    let file = File::from(fd);
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.uid() != rustix::process::geteuid().as_raw() || metadata.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is not a private regular file", path.display()),
        ));
    }
    let mut bytes = Vec::new();
    file.take(MAX_MACHINE_IPC_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_MACHINE_IPC_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} exceeds {MAX_MACHINE_IPC_BYTES} bytes", path.display()),
        ));
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

#[cfg(not(unix))]
fn read_private_json<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is not a regular file", path.display()),
        ));
    }
    let mut bytes = Vec::new();
    file.take(MAX_MACHINE_IPC_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_MACHINE_IPC_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} exceeds {MAX_MACHINE_IPC_BYTES} bytes", path.display()),
        ));
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

#[cfg(test)]
mod tests;
