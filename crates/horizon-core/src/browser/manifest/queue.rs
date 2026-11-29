//! Shared private-file queue helpers for Horizon's Device panel coordination,
//! casting coordination, and browser screenshot queue polling.

use std::fs::{OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use browserctl_control::atomic_file;
use browserctl_control::manifest::screenshot;
use browserctl_control::paths::{BrowserRuntimePaths, safe_local_id};
use serde::{Serialize, de::DeserializeOwned};

pub(super) const MAX_PENDING_REQUESTS: usize = 32;
const REQUEST_RETENTION: Duration = Duration::from_mins(5);
const MAX_ACTOR_BYTES: usize = 128;

#[cfg(not(test))]
const LOCK_WAIT: Duration = Duration::from_secs(2);
#[cfg(test)]
const LOCK_WAIT: Duration = Duration::from_secs(10);
const LOCK_RETRY: Duration = Duration::from_millis(5);

pub(super) struct ManifestLock {
    _file: std::fs::File,
}

impl ManifestLock {
    pub(super) fn acquire(manifest_path: &Path) -> io::Result<Self> {
        let path = manifest_path.with_extension("json.lock");
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&path)?;
        let deadline = Instant::now() + LOCK_WAIT;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Self { _file: file }),
                Err(TryLockError::WouldBlock) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            format!("timed out waiting for manifest lock {}", path.display()),
                        ));
                    }
                    std::thread::sleep(remaining.min(LOCK_RETRY));
                    if Instant::now() >= deadline {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            format!("timed out waiting for manifest lock {}", path.display()),
                        ));
                    }
                }
                Err(TryLockError::Error(error)) => return Err(error),
            }
        }
    }
}

pub(super) fn validate_actor(actor: &str) -> io::Result<()> {
    if actor.trim().is_empty() || actor.len() > MAX_ACTOR_BYTES || actor.chars().any(char::is_control) {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "agent name must be a short printable value",
        ))
    } else {
        Ok(())
    }
}

pub(super) fn queue_lock_path(directory: &Path) -> PathBuf {
    directory.join("queue.json")
}

pub(super) fn request_count(directory: &Path) -> io::Result<usize> {
    Ok(std::fs::read_dir(directory)?
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".request.json"))
        .count())
}

pub(super) fn prune_at(directory: &Path) -> io::Result<()> {
    let stale_before = SystemTime::now()
        .checked_sub(REQUEST_RETENTION)
        .unwrap_or(SystemTime::UNIX_EPOCH);
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        let is_request_file = entry.file_name().to_string_lossy().ends_with(".request.json")
            || entry.file_name().to_string_lossy().ends_with(".result.json");
        let is_stale = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .is_ok_and(|modified| modified < stale_before);
        if !is_request_file || !is_stale {
            continue;
        }
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

pub(super) fn write_private_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let encoded = zeroize::Zeroizing::new(serde_json::to_vec(value).map_err(io::Error::other)?);
    atomic_file::replace(path, &encoded)
}

pub(super) fn read_json<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    let encoded = zeroize::Zeroizing::new(match atomic_file::read(path) {
        Ok(encoded) => encoded,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    });
    serde_json::from_slice(&encoded)
        .map(Some)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// Whether this host has a `browser_screenshot` request waiting in
/// `browserctl-control`'s screenshot queue. Does not claim or remove it.
///
/// # Errors
/// Returns coordination I/O errors. Malformed individual requests are ignored.
pub fn has_pending_browser_screenshot(host: &str) -> io::Result<bool> {
    has_pending_browser_screenshot_at(BrowserRuntimePaths::resolve().root(), host)
}

/// Same as [`has_pending_browser_screenshot`], against an explicit runtime root.
///
/// # Errors
/// Returns coordination I/O errors. Malformed individual requests are ignored.
pub fn has_pending_browser_screenshot_at(root: &Path, host: &str) -> io::Result<bool> {
    let dir = root.join("runtime/browser-screenshot-requests");
    if !dir.exists() {
        return Ok(false);
    }
    let _lock = ManifestLock::acquire(&queue_lock_path(&dir))?;
    for entry in std::fs::read_dir(&dir)? {
        let entry = entry?;
        if !entry.file_name().to_string_lossy().ends_with(".request.json") {
            continue;
        }
        let Ok(Some(request)) = read_json::<screenshot::Request>(&entry.path()) else {
            continue;
        };
        let expected = dir.join(format!("{}.request.json", safe_local_id(&request.request_id)));
        if request.host_instance == host && entry.path() == expected {
            return Ok(true);
        }
    }
    Ok(false)
}
