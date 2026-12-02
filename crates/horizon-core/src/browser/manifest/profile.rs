//! Typed browser profile session-state inspection, clearing, and deletion,
//! plus private host coordination for the public `browser_profile` MCP tool.
//!
//! Local browser profiles store cookies, site storage, caches, and sign-in
//! state under `<profile_root>/<safe_local_id(profile_id)>/` (defaulting to
//! `<horizon_home>/browser-profiles/`). Requests and answers travel through
//! `<runtime-root>/runtime/browser-profile-requests/` (mode `0700` on Unix)
//! using private `0600` atomic files, `O_NOFOLLOW` reads bounded to
//! [`MAX_PROFILE_IPC_BYTES`], exclusive queue locking, and stale-file pruning.

use std::collections::BTreeSet;
use std::fs::OpenOptions;
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use browserctl_control::manifest::{AgentIdentity, now_millis, valid_host_instance};
use browserctl_control::paths::{BrowserRuntimePaths, safe_local_id};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use uuid::Uuid;

use crate::board::Board;
use crate::browser::BrowserConfig;
use crate::horizon_home::HorizonHome;
use crate::panel::PanelKind;

use super::queue::{MAX_PENDING_REQUESTS, ManifestLock, prune_at, queue_lock_path, request_count, validate_actor};

/// Maximum bytes read from a single browser profile IPC request or result file.
pub const MAX_PROFILE_IPC_BYTES: u64 = 128 * 1024;

const MAX_PROFILE_ID_BYTES: usize = 256;
const MAX_MEASURE_DEPTH: usize = 32;
const MAX_MEASURE_ENTRIES: usize = 100_000;

/// Browser engine subdirectory inside a local browser profile.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum BrowserProfileBackend {
    Chromium,
    Firefox,
    Safari,
}

impl BrowserProfileBackend {
    const ALL: [Self; 3] = [Self::Chromium, Self::Firefox, Self::Safari];

    /// Directory name under a profile folder for this engine.
    #[must_use]
    pub const fn dir_name(self) -> &'static str {
        match self {
            Self::Chromium => "chromium",
            Self::Firefox => "firefox",
            Self::Safari => "safari",
        }
    }
}

/// Public operations for the `browser_profile` MCP tool.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(extend("type" = "object"))]
pub enum BrowserProfileOperation {
    /// List local browser profiles under the effective profile root.
    List,
    /// Clear cookies, storage, caches, and sign-in state of one browser profile
    /// while keeping the empty profile directory intact.
    Clear {
        profile_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        backend: Option<BrowserProfileBackend>,
    },
    /// Permanently delete one browser profile directory and all of its state.
    Delete { profile_id: String },
}

impl BrowserProfileOperation {
    /// Wire name of the operation.
    #[must_use]
    pub const fn operation_name(&self) -> &'static str {
        match self {
            Self::List => "list",
            Self::Clear { .. } => "clear",
            Self::Delete { .. } => "delete",
        }
    }

    /// Whether this operation modifies or removes profile files on disk.
    #[must_use]
    pub const fn is_mutating(&self) -> bool {
        matches!(self, Self::Clear { .. } | Self::Delete { .. })
    }

    /// Validate untrusted caller input before dispatching or touching disk.
    ///
    /// # Errors
    ///
    /// Returns a static message describing why `profile_id` is invalid.
    pub fn validate(&self) -> Result<(), &'static str> {
        match self {
            Self::List => Ok(()),
            Self::Clear { profile_id, .. } | Self::Delete { profile_id } => validate_profile_id(profile_id),
        }
    }
}

/// Summary of one local browser profile directory.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
pub struct BrowserProfileSummary {
    pub profile_id: String,
    pub backends: Vec<BrowserProfileBackend>,
    pub active: bool,
    pub has_session_state: bool,
    pub size_bytes: u64,
}

/// Typed result of a `browser_profile` operation.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
pub struct BrowserProfileOutcome {
    pub ok: bool,
    pub operation: String,
    pub live_host_notified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<BrowserProfileBackend>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profiles: Option<Vec<BrowserProfileSummary>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleared_entries: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl BrowserProfileOutcome {
    /// Construct a typed refusal or failure outcome.
    #[must_use]
    pub fn failed(operation: &str, code: &str, error: impl Into<String>, live_host_notified: bool) -> Self {
        Self {
            ok: false,
            operation: operation.to_owned(),
            live_host_notified,
            profile_id: None,
            backend: None,
            profiles: None,
            cleared_entries: None,
            removed_bytes: None,
            code: Some(code.to_owned()),
            error: Some(error.into()),
        }
    }
}

/// Typed error for local browser profile state operations.
#[derive(Debug, thiserror::Error)]
pub enum BrowserProfileError {
    #[error("{0}")]
    InvalidInput(&'static str),
    #[error("refusing to follow symbolic link at {}", .0.display())]
    SymlinkRefused(PathBuf),
    #[error("expected a directory at {}", .0.display())]
    NotDirectory(PathBuf),
    #[error("browser profile '{0}' was not found")]
    NotFound(String),
    #[error("browser profile '{0}' is in use by an open browser panel; close its panel(s) first")]
    ProfileInUse(String),
    #[error("browser profile I/O failed: {0}")]
    Io(#[from] io::Error),
}

impl BrowserProfileError {
    /// Stable machine-readable error code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidInput(_) => "invalid_input",
            Self::SymlinkRefused(_) => "symlink_refused",
            Self::NotDirectory(_) => "not_directory",
            Self::NotFound(_) => "profile_not_found",
            Self::ProfileInUse(_) => "profile_in_use",
            Self::Io(_) => "io_error",
        }
    }
}

/// Validate a caller-supplied profile identifier.
///
/// # Errors
///
/// Returns an error if the identifier is empty, exceeds 256 bytes, or contains
/// control characters.
pub fn validate_profile_id(profile_id: &str) -> Result<(), &'static str> {
    if profile_id.trim().is_empty() {
        return Err("profile_id must not be empty");
    }
    if profile_id.len() > MAX_PROFILE_ID_BYTES {
        return Err("profile_id must be at most 256 bytes");
    }
    if profile_id.chars().any(char::is_control) {
        return Err("profile_id must not contain control characters");
    }
    Ok(())
}

/// Default browser profile root directory under a [`HorizonHome`].
#[must_use]
pub fn default_profile_root(home: &HorizonHome) -> PathBuf {
    home.root().join("browser-profiles")
}

/// Collect the local profile directories currently held by browser panels on `board`.
#[must_use]
pub fn active_profile_dirs_for_board(
    board: &Board,
    home: &HorizonHome,
    default_browser: &BrowserConfig,
) -> BTreeSet<PathBuf> {
    let mut active = BTreeSet::new();
    for panel in &board.panels {
        if panel.kind != PanelKind::Browser {
            continue;
        }
        if let Some(browser) = panel.browser() {
            let profile_id = browser.shared_profile_id().unwrap_or(&browser.panel_local_id);
            active.insert(crate::browser::profile_dir_for_home(&browser.config, home, profile_id));
        } else if let Some(disconnected) = &panel.disconnected_browser_profile {
            let mut config = default_browser.clone();
            config.profile_root.clone_from(&disconnected.root);
            let profile_id = disconnected.session_id.as_deref().unwrap_or(&panel.local_id);
            active.insert(crate::browser::profile_dir_for_home(&config, home, profile_id));
        } else {
            active.insert(crate::browser::profile_dir_for_home(
                default_browser,
                home,
                &panel.local_id,
            ));
        }
    }
    active
}

/// Execute a [`BrowserProfileOperation`] against `profile_root`.
#[must_use]
pub fn execute_profile_operation(
    profile_root: &Path,
    operation: &BrowserProfileOperation,
    active_profile_dirs: &BTreeSet<PathBuf>,
    pending_cleanup: bool,
    live_host_notified: bool,
) -> BrowserProfileOutcome {
    let op_name = operation.operation_name();
    if let Err(reason) = operation.validate() {
        return BrowserProfileOutcome::failed(op_name, "invalid_input", reason, live_host_notified);
    }
    if pending_cleanup && operation.is_mutating() {
        return BrowserProfileOutcome::failed(
            op_name,
            "profile_in_use",
            "A browser panel is still shutting down; retry once cleanup finishes",
            live_host_notified,
        );
    }
    match operation {
        BrowserProfileOperation::List => match list_profiles(profile_root, active_profile_dirs) {
            Ok(profiles) => BrowserProfileOutcome {
                ok: true,
                operation: op_name.to_owned(),
                live_host_notified,
                profile_id: None,
                backend: None,
                profiles: Some(profiles),
                cleared_entries: None,
                removed_bytes: None,
                code: None,
                error: None,
            },
            Err(error) => BrowserProfileOutcome::failed(op_name, error.code(), error.to_string(), live_host_notified),
        },
        BrowserProfileOperation::Clear { profile_id, backend } => {
            match clear_profile_state(profile_root, profile_id, *backend, active_profile_dirs) {
                Ok((cleared_entries, removed_bytes)) => BrowserProfileOutcome {
                    ok: true,
                    operation: op_name.to_owned(),
                    live_host_notified,
                    profile_id: Some(profile_id.clone()),
                    backend: *backend,
                    profiles: None,
                    cleared_entries: Some(cleared_entries),
                    removed_bytes: Some(removed_bytes),
                    code: None,
                    error: None,
                },
                Err(error) => {
                    BrowserProfileOutcome::failed(op_name, error.code(), error.to_string(), live_host_notified)
                }
            }
        }
        BrowserProfileOperation::Delete { profile_id } => {
            match delete_profile(profile_root, profile_id, active_profile_dirs) {
                Ok(removed_bytes) => BrowserProfileOutcome {
                    ok: true,
                    operation: op_name.to_owned(),
                    live_host_notified,
                    profile_id: Some(profile_id.clone()),
                    backend: None,
                    profiles: None,
                    cleared_entries: None,
                    removed_bytes: Some(removed_bytes),
                    code: None,
                    error: None,
                },
                Err(error) => {
                    BrowserProfileOutcome::failed(op_name, error.code(), error.to_string(), live_host_notified)
                }
            }
        }
    }
}

/// List local browser profiles under `profile_root`.
///
/// # Errors
///
/// Refuses a symbolic link or non-directory `profile_root` and surfaces I/O errors.
pub fn list_profiles(
    profile_root: &Path,
    active_profile_dirs: &BTreeSet<PathBuf>,
) -> Result<Vec<BrowserProfileSummary>, BrowserProfileError> {
    match std::fs::symlink_metadata(profile_root) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(BrowserProfileError::SymlinkRefused(profile_root.to_path_buf()));
            }
            if !meta.is_dir() {
                return Err(BrowserProfileError::NotDirectory(profile_root.to_path_buf()));
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(BrowserProfileError::Io(error)),
    }

    let mut summaries = Vec::new();
    for entry in std::fs::read_dir(profile_root)? {
        let entry = entry?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        let dir_name = entry.file_name().to_string_lossy().into_owned();
        let profile_id = decode_profile_dir_name(&dir_name);
        let backends = detect_backends(&path);
        let (size_bytes, entry_count) = measure_dir_contents(&path);
        summaries.push(BrowserProfileSummary {
            profile_id,
            backends,
            active: active_profile_dirs.contains(&path),
            has_session_state: entry_count > 0,
            size_bytes,
        });
    }
    summaries.sort_by(|left, right| left.profile_id.cmp(&right.profile_id));
    Ok(summaries)
}

/// Clear cookies, storage, caches, and sign-in state inside one browser profile
/// while preserving the profile directory itself.
///
/// # Errors
///
/// Refuses invalid identifiers, symlinks, missing profiles, or profiles in use.
pub fn clear_profile_state(
    profile_root: &Path,
    profile_id: &str,
    backend: Option<BrowserProfileBackend>,
    active_profile_dirs: &BTreeSet<PathBuf>,
) -> Result<(usize, u64), BrowserProfileError> {
    validate_profile_id(profile_id).map_err(BrowserProfileError::InvalidInput)?;
    let profile_dir = resolve_existing_profile_dir(profile_root, profile_id)?;
    if active_profile_dirs.contains(&profile_dir) {
        return Err(BrowserProfileError::ProfileInUse(profile_id.to_owned()));
    }

    let mut cleared_entries = 0usize;
    let mut removed_bytes = 0u64;

    if let Some(engine) = backend {
        let engine_dir = profile_dir.join(engine.dir_name());
        match std::fs::symlink_metadata(&engine_dir) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(BrowserProfileError::SymlinkRefused(engine_dir));
                }
                let (bytes, _) = if meta.is_dir() {
                    measure_dir_contents(&engine_dir)
                } else {
                    (meta.len(), 1)
                };
                remove_entry_nofollow(&engine_dir, &meta)?;
                cleared_entries = 1;
                removed_bytes = bytes;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(BrowserProfileError::Io(error)),
        }
    } else {
        for entry in std::fs::read_dir(&profile_dir)? {
            let entry = entry?;
            let path = entry.path();
            let meta = std::fs::symlink_metadata(&path)?;
            let bytes = if meta.file_type().is_symlink() {
                0
            } else if meta.is_dir() {
                measure_dir_contents(&path).0
            } else {
                meta.len()
            };
            remove_entry_nofollow(&path, &meta)?;
            cleared_entries += 1;
            removed_bytes = removed_bytes.saturating_add(bytes);
        }
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(&profile_dir, std::fs::Permissions::from_mode(0o700));
    }

    Ok((cleared_entries, removed_bytes))
}

/// Permanently delete one browser profile directory and all of its session state.
///
/// # Errors
///
/// Refuses invalid identifiers, symlinks, missing profiles, or profiles in use.
pub fn delete_profile(
    profile_root: &Path,
    profile_id: &str,
    active_profile_dirs: &BTreeSet<PathBuf>,
) -> Result<u64, BrowserProfileError> {
    validate_profile_id(profile_id).map_err(BrowserProfileError::InvalidInput)?;
    let profile_dir = resolve_existing_profile_dir(profile_root, profile_id)?;
    if active_profile_dirs.contains(&profile_dir) {
        return Err(BrowserProfileError::ProfileInUse(profile_id.to_owned()));
    }
    let (removed_bytes, _) = measure_dir_contents(&profile_dir);
    std::fs::remove_dir_all(&profile_dir)?;
    Ok(removed_bytes)
}

fn resolve_existing_profile_dir(profile_root: &Path, profile_id: &str) -> Result<PathBuf, BrowserProfileError> {
    match std::fs::symlink_metadata(profile_root) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(BrowserProfileError::SymlinkRefused(profile_root.to_path_buf()));
            }
            if !meta.is_dir() {
                return Err(BrowserProfileError::NotDirectory(profile_root.to_path_buf()));
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(BrowserProfileError::NotFound(profile_id.to_owned()));
        }
        Err(error) => return Err(BrowserProfileError::Io(error)),
    }

    let encoded = profile_root.join(safe_local_id(profile_id));
    match std::fs::symlink_metadata(&encoded) {
        Ok(meta) => return verify_profile_dir_entry(encoded, &meta),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(BrowserProfileError::Io(error)),
    }

    if is_safe_literal_profile_dir_name(profile_id) {
        let literal = profile_root.join(profile_id);
        match std::fs::symlink_metadata(&literal) {
            Ok(meta) => return verify_profile_dir_entry(literal, &meta),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(BrowserProfileError::Io(error)),
        }
    }

    Err(BrowserProfileError::NotFound(profile_id.to_owned()))
}

fn verify_profile_dir_entry(path: PathBuf, meta: &std::fs::Metadata) -> Result<PathBuf, BrowserProfileError> {
    if meta.file_type().is_symlink() {
        return Err(BrowserProfileError::SymlinkRefused(path));
    }
    if !meta.is_dir() {
        return Err(BrowserProfileError::NotDirectory(path));
    }
    Ok(path)
}

fn is_safe_literal_profile_dir_name(name: &str) -> bool {
    name.starts_with("profile-")
        && name.len() <= 128
        && !name.contains("..")
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn decode_profile_dir_name(dir_name: &str) -> String {
    let Some(hex) = dir_name.strip_prefix('%') else {
        return dir_name.to_owned();
    };
    if hex.is_empty() || !hex.len().is_multiple_of(2) {
        return dir_name.to_owned();
    }
    let (pairs, remainder) = hex.as_bytes().as_chunks::<2>();
    if !remainder.is_empty() {
        return dir_name.to_owned();
    }
    let mut bytes = Vec::with_capacity(pairs.len());
    for pair in pairs {
        let (Some(hi), Some(lo)) = (hex_nibble(pair[0]), hex_nibble(pair[1])) else {
            return dir_name.to_owned();
        };
        bytes.push((hi << 4) | lo);
    }
    String::from_utf8(bytes).unwrap_or_else(|_| dir_name.to_owned())
}

const fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn detect_backends(profile_dir: &Path) -> Vec<BrowserProfileBackend> {
    BrowserProfileBackend::ALL
        .into_iter()
        .filter(|backend| {
            std::fs::symlink_metadata(profile_dir.join(backend.dir_name()))
                .is_ok_and(|meta| !meta.file_type().is_symlink() && meta.is_dir())
        })
        .collect()
}

fn remove_entry_nofollow(path: &Path, meta: &std::fs::Metadata) -> io::Result<()> {
    if meta.file_type().is_symlink() || !meta.is_dir() {
        std::fs::remove_file(path)
    } else {
        std::fs::remove_dir_all(path)
    }
}

fn measure_dir_contents(root: &Path) -> (u64, usize) {
    let mut total_bytes = 0u64;
    let mut total_entries = 0usize;
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if depth >= MAX_MEASURE_DEPTH || total_entries >= MAX_MEASURE_ENTRIES {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if total_entries >= MAX_MEASURE_ENTRIES {
                break;
            }
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            total_entries += 1;
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push((path, depth + 1));
            } else {
                total_bytes = total_bytes.saturating_add(meta.len());
            }
        }
    }
    (total_bytes, total_entries)
}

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

#[cfg(test)]
mod tests {
    use super::*;

    fn create_profile_fixture(root: &Path, profile_id: &str) -> PathBuf {
        let dir = root.join(safe_local_id(profile_id));
        std::fs::create_dir_all(dir.join("chromium/Default")).expect("chromium dir");
        std::fs::write(dir.join("chromium/Default/Cookies"), b"session-cookie-data").expect("cookies");
        std::fs::create_dir_all(dir.join("firefox")).expect("firefox dir");
        std::fs::write(dir.join("firefox/cookies.sqlite"), b"firefox-cookie-db").expect("ff cookies");
        dir
    }

    #[test]
    fn list_reports_decoded_profiles_backends_and_active_flag() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("browser-profiles");
        let p1 = create_profile_fixture(&root, "panel-1");
        let _p2 = create_profile_fixture(&root, "work/team");
        let active = BTreeSet::from([p1]);

        let list = list_profiles(&root, &active).expect("list");
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].profile_id, "panel-1");
        assert!(list[0].active);
        assert!(list[0].has_session_state);
        assert_eq!(
            list[0].backends,
            vec![BrowserProfileBackend::Chromium, BrowserProfileBackend::Firefox]
        );
        assert!(list[0].size_bytes > 0);
        assert_eq!(list[1].profile_id, "work/team");
        assert!(!list[1].active);
    }

    #[test]
    fn clear_single_backend_preserves_other_backend_and_profile_dir() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("browser-profiles");
        let dir = create_profile_fixture(&root, "panel-1");
        let active = BTreeSet::new();

        let (entries, bytes) =
            clear_profile_state(&root, "panel-1", Some(BrowserProfileBackend::Chromium), &active).expect("clear");
        assert_eq!(entries, 1);
        assert!(bytes > 0);
        assert!(dir.is_dir(), "profile directory itself is preserved");
        assert!(!dir.join("chromium").exists(), "chromium session state removed");
        assert!(dir.join("firefox/cookies.sqlite").exists(), "firefox preserved");
    }

    #[test]
    fn clear_all_empties_profile_while_keeping_directory() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("browser-profiles");
        let dir = create_profile_fixture(&root, "panel-1");
        let active = BTreeSet::new();

        let (entries, bytes) = clear_profile_state(&root, "panel-1", None, &active).expect("clear all");
        assert_eq!(entries, 2);
        assert!(bytes > 0);
        assert!(dir.is_dir(), "profile dir preserved");
        assert_eq!(std::fs::read_dir(&dir).expect("read_dir").count(), 0);
    }

    #[test]
    fn delete_removes_entire_profile_directory() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("browser-profiles");
        let dir = create_profile_fixture(&root, "panel-1");
        let active = BTreeSet::new();

        let bytes = delete_profile(&root, "panel-1", &active).expect("delete");
        assert!(bytes > 0);
        assert!(!dir.exists());
    }

    #[test]
    fn literal_profile_prefix_directory_can_be_cleared_and_deleted() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("browser-profiles");
        let dir = root.join("profile-mail");
        std::fs::create_dir_all(dir.join("chromium")).expect("dir");
        std::fs::write(dir.join("chromium/Cookies"), b"abc").expect("cookies");
        let active = BTreeSet::new();

        let (entries, bytes) = clear_profile_state(&root, "profile-mail", None, &active).expect("clear literal");
        assert_eq!(entries, 1);
        assert_eq!(bytes, 3);
        assert!(dir.is_dir());

        delete_profile(&root, "profile-mail", &active).expect("delete literal");
        assert!(!dir.exists());
    }

    #[test]
    fn active_profile_and_pending_cleanup_are_refused() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("browser-profiles");
        let dir = create_profile_fixture(&root, "panel-live");
        let active = BTreeSet::from([dir.clone()]);

        let err = clear_profile_state(&root, "panel-live", None, &active).expect_err("refuse clear");
        assert_eq!(err.code(), "profile_in_use");
        assert!(dir.join("chromium/Default/Cookies").exists());

        let err = delete_profile(&root, "panel-live", &active).expect_err("refuse delete");
        assert_eq!(err.code(), "profile_in_use");
        assert!(dir.exists());

        let outcome = execute_profile_operation(
            &root,
            &BrowserProfileOperation::Delete {
                profile_id: "panel-live".to_owned(),
            },
            &BTreeSet::new(),
            true,
            true,
        );
        assert!(!outcome.ok);
        assert_eq!(outcome.code.as_deref(), Some("profile_in_use"));
    }

    #[test]
    fn path_traversal_and_invalid_ids_never_escape_profile_root() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("browser-profiles");
        let outside = temp.path().join("outside-secret");
        std::fs::create_dir_all(&root).expect("root");
        std::fs::create_dir_all(&outside).expect("outside");
        std::fs::write(outside.join("token"), b"keep").expect("token");
        let active = BTreeSet::new();

        let err = delete_profile(&root, "../outside-secret", &active).expect_err("must not escape");
        assert_eq!(err.code(), "profile_not_found");
        assert!(outside.join("token").exists());

        assert_eq!(
            clear_profile_state(&root, "", None, &active).expect_err("empty").code(),
            "invalid_input"
        );
        assert_eq!(
            delete_profile(&root, "bad\0id", &active).expect_err("nul").code(),
            "invalid_input"
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlink_profile_dir_and_symlink_root_are_refused() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().expect("tempdir");
        let target = temp.path().join("victim");
        std::fs::create_dir_all(&target).expect("target");
        std::fs::write(target.join("keep"), b"data").expect("keep");

        let root = temp.path().join("browser-profiles");
        std::fs::create_dir_all(&root).expect("root");
        let link = root.join(safe_local_id("linked"));
        symlink(&target, &link).expect("symlink");

        let active = BTreeSet::new();
        let err = delete_profile(&root, "linked", &active).expect_err("refuse symlink");
        assert_eq!(err.code(), "symlink_refused");
        assert!(target.join("keep").exists());

        let symlink_root = temp.path().join("linked-root");
        symlink(&target, &symlink_root).expect("symlink root");
        let err = list_profiles(&symlink_root, &active).expect_err("refuse symlink root");
        assert_eq!(err.code(), "symlink_refused");
    }

    #[test]
    fn ipc_queue_roundtrips_claim_complete_and_take_result() {
        let temp = tempfile::tempdir().expect("tempdir");
        let identity = AgentIdentity::new("horizon:external:test", Some("host-1"));
        let req = enqueue_at(
            temp.path(),
            identity,
            BrowserProfileOperation::List,
            Duration::from_secs(5),
        )
        .expect("enqueue");

        let claimed = claim_at(temp.path(), "host-1").expect("claim");
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].request_id, req.request_id);

        let outcome = execute_profile_operation(
            &temp.path().join("browser-profiles"),
            &claimed[0].operation,
            &BTreeSet::new(),
            false,
            true,
        );
        complete_at(temp.path(), &claimed[0], outcome.clone()).expect("complete");

        let taken = take_result_at(temp.path(), &req).expect("take").expect("some");
        assert_eq!(taken, outcome);
        assert!(take_result_at(temp.path(), &req).expect("second take").is_none());
    }
}
