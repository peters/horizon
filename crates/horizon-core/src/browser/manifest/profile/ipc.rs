//! Private host-coordination IPC queue for `browser_profile` requests.

use std::fs::OpenOptions;
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use browserctl_control::manifest::{AgentIdentity, now_millis, valid_host_instance};
use browserctl_control::paths::{BrowserRuntimePaths, safe_local_id};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use uuid::Uuid;

use super::{BrowserProfileOperation, BrowserProfileOutcome, MAX_PROFILE_IPC_BYTES};
use crate::browser::manifest::queue::{
    MAX_PENDING_REQUESTS, ManifestLock, prune_at, queue_lock_path, request_count, validate_actor,
};

/// Request queued for a live Horizon host to execute a `browser_profile` operation.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Request {
    pub request_id: String,
    pub actor: String,
    pub host_instance: String,
    pub operation: BrowserProfileOperation,
    pub requested_at_millis: i64,
    pub deadline_at_millis: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct ResultEnvelope {
    actor: String,
    host_instance: String,
    outcome: BrowserProfileOutcome,
}

/// Enqueue a browser profile request under the default runtime root.
///
/// # Errors
///
/// Returns validation, queue saturation, or coordination I/O errors.
pub fn enqueue(
    identity: AgentIdentity<'_>,
    operation: BrowserProfileOperation,
    timeout: Duration,
) -> io::Result<Request> {
    enqueue_at(BrowserRuntimePaths::resolve().root(), identity, operation, timeout)
}

/// Same as [`enqueue`], against an explicit runtime root.
///
/// # Errors
///
/// Returns validation, queue saturation, or coordination I/O errors.
pub fn enqueue_at(
    root: &Path,
    identity: AgentIdentity<'_>,
    operation: BrowserProfileOperation,
    timeout: Duration,
) -> io::Result<Request> {
    validate_actor(identity.actor)?;
    operation
        .validate()
        .map_err(|reason| io::Error::new(io::ErrorKind::InvalidInput, reason))?;
    let host_instance = identity
        .host_instance
        .filter(|value| valid_host_instance(value))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "browser_profile requires a valid Horizon host instance",
            )
        })?;
    let dir = private_directory(root)?;
    let _lock = ManifestLock::acquire(&queue_lock_path(&dir))?;
    prune_at(&dir)?;
    if request_count(&dir)? >= MAX_PENDING_REQUESTS {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "too many pending browser_profile requests",
        ));
    }
    let requested_at_millis = now_millis();
    let timeout_millis = i64::try_from(timeout.as_millis()).unwrap_or(i64::MAX);
    let request = Request {
        request_id: Uuid::new_v4().to_string(),
        actor: identity.actor.to_owned(),
        host_instance: host_instance.to_owned(),
        operation,
        requested_at_millis,
        deadline_at_millis: requested_at_millis.saturating_add(timeout_millis),
    };
    write_private_json(&dir, &path(root, &request.request_id, "request"), &request)?;
    Ok(request)
}

/// Cancel an unclaimed browser profile request under the default runtime root.
///
/// # Errors
///
/// Returns coordination I/O or identity mismatch errors.
pub fn cancel(request: &Request) -> io::Result<()> {
    cancel_at(BrowserRuntimePaths::resolve().root(), request)
}

/// Same as [`cancel`], against an explicit runtime root.
///
/// # Errors
///
/// Returns coordination I/O or identity mismatch errors.
pub fn cancel_at(root: &Path, request: &Request) -> io::Result<()> {
    let dir = directory(root);
    if !dir.exists() {
        return Ok(());
    }
    verify_readable_directory(&dir)?;
    let _lock = ManifestLock::acquire(&queue_lock_path(&dir))?;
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
            "browser_profile request identity mismatch",
        ));
    }
    match std::fs::remove_file(file) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Atomically claim browser profile requests addressed to `host`.
///
/// # Errors
///
/// Returns coordination I/O errors.
pub fn claim(host: &str) -> io::Result<Vec<Request>> {
    claim_at(BrowserRuntimePaths::resolve().root(), host)
}

/// Same as [`claim`], against an explicit runtime root.
///
/// # Errors
///
/// Returns coordination I/O errors.
pub fn claim_at(root: &Path, host: &str) -> io::Result<Vec<Request>> {
    let dir = directory(root);
    if !dir.exists() {
        return Ok(Vec::new());
    }
    verify_readable_directory(&dir)?;
    let _lock = ManifestLock::acquire(&queue_lock_path(&dir))?;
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
/// Returns storage failures.
pub fn complete(request: &Request, outcome: BrowserProfileOutcome) -> io::Result<()> {
    complete_at(BrowserRuntimePaths::resolve().root(), request, outcome)
}

/// Same as [`complete`], against an explicit runtime root.
///
/// # Errors
///
/// Returns storage failures.
pub fn complete_at(root: &Path, request: &Request, outcome: BrowserProfileOutcome) -> io::Result<()> {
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

/// Consume a result for the exact requesting actor and host.
///
/// # Errors
///
/// Returns storage failures or a mismatched result identity.
pub fn take_result(request: &Request) -> io::Result<Option<BrowserProfileOutcome>> {
    take_result_at(BrowserRuntimePaths::resolve().root(), request)
}

/// Same as [`take_result`], against an explicit runtime root.
///
/// # Errors
///
/// Returns storage failures or a mismatched result identity.
pub fn take_result_at(root: &Path, request: &Request) -> io::Result<Option<BrowserProfileOutcome>> {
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
            "browser_profile result identity mismatch",
        ));
    }
    match std::fs::remove_file(result_path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    Ok(Some(result.outcome))
}

fn directory(root: &Path) -> PathBuf {
    root.join("runtime").join("browser-profile-requests")
}

fn path(root: &Path, request_id: &str, suffix: &str) -> PathBuf {
    directory(root).join(format!("{}.{suffix}.json", safe_local_id(request_id)))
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
            format!("{} is not a private browser-profile-requests directory", dir.display()),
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

    let metadata = std::fs::symlink_metadata(dir)?;
    if !metadata.is_dir()
        || metadata.file_type().is_symlink()
        || metadata.uid() != rustix::process::geteuid().as_raw()
        || metadata.mode() & 0o077 != 0
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is not a private browser-profile-requests directory", dir.display()),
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
            format!("{} is not a private browser-profile-requests directory", dir.display()),
        ));
    }
    Ok(())
}

fn write_private_json<T: Serialize>(dir: &Path, target: &Path, value: &T) -> io::Result<()> {
    let payload = serde_json::to_vec(value).map_err(io::Error::other)?;
    let tmp = dir.join(format!(".tmp-{}.json", Uuid::new_v4()));
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options.open(&tmp)?;
    let write_result = (|| -> io::Result<()> {
        file.write_all(&payload)?;
        file.sync_all()?;
        Ok(())
    })();
    drop(file);
    if let Err(error) = write_result {
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
    if let Err(error) = std::fs::rename(&tmp, target) {
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
    Ok(())
}

fn read_private_json<T: DeserializeOwned>(file_path: &Path) -> io::Result<Option<T>> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let file = match options.open(file_path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let meta = file.metadata()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if !meta.is_file() || meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{} is not a private IPC file", file_path.display()),
            ));
        }
    }
    if meta.len() > MAX_PROFILE_IPC_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "browser_profile IPC file exceeds size limit",
        ));
    }
    let mut buf = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
    file.take(MAX_PROFILE_IPC_BYTES + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > MAX_PROFILE_IPC_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "browser_profile IPC file exceeds size limit",
        ));
    }
    serde_json::from_slice(&buf)
        .map(Some)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}
