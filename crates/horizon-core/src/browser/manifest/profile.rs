//! Typed browser profile session-state inspection, clearing, and deletion,
//! plus private host coordination for the public `browser_profile` MCP tool.
//!
//! Local browser profiles store cookies, site storage, caches, and sign-in
//! state under `<profile_root>/<safe_local_id(profile_id)>/` (defaulting to
//! `<horizon_home>/browser-profiles/`). Requests and answers travel through
//! `<runtime-root>/runtime/browser-profile-requests/` (mode `0700` on Unix)
//! using private `0600` atomic files, `O_NOFOLLOW` reads bounded to
//! [`MAX_PROFILE_IPC_BYTES`], exclusive queue locking, and stale-file pruning.

mod ipc;

use std::collections::{BTreeSet, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use browserctl_control::paths::safe_local_id;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::board::Board;
use crate::browser::BrowserConfig;
use crate::horizon_home::HorizonHome;
use crate::panel::PanelKind;

pub use ipc::{
    Request, cancel, cancel_at, claim, claim_at, complete, complete_at, enqueue, enqueue_at, take_result,
    take_result_at,
};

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

fn mutation_registry() -> &'static Mutex<HashMap<PathBuf, usize>> {
    static REGISTRY: OnceLock<Mutex<HashMap<PathBuf, usize>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

/// RAII reservation held while a background `browser_profile` `clear` or
/// `delete` runs on `HostIo`, preventing a newly opened browser panel from
/// starting in the same profile directory mid-deletion.
#[derive(Debug)]
pub struct ProfileMutationGuard {
    paths: Vec<PathBuf>,
}

impl Drop for ProfileMutationGuard {
    fn drop(&mut self) {
        let mut active = mutation_registry()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for path in &self.paths {
            if let Some(count) = active.get_mut(path) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    active.remove(path);
                }
            }
        }
    }
}

/// Reserve candidate profile directory path(s) for a mutating `browser_profile`
/// operation before handing it to a background worker.
#[must_use]
pub fn reserve_profile_mutation(
    profile_root: &Path,
    operation: &BrowserProfileOperation,
) -> Option<ProfileMutationGuard> {
    let profile_id = match operation {
        BrowserProfileOperation::List => return None,
        BrowserProfileOperation::Clear { profile_id, .. } | BrowserProfileOperation::Delete { profile_id } => {
            profile_id
        }
    };
    let mut paths = vec![profile_root.join(safe_local_id(profile_id))];
    if is_safe_literal_profile_dir_name(profile_id) {
        paths.push(profile_root.join(profile_id));
    }
    let mut active = mutation_registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for path in &paths {
        *active.entry(path.clone()).or_insert(0) += 1;
    }
    drop(active);
    Some(ProfileMutationGuard { paths })
}

/// Non-blocking check for whether a `browser_profile` clear/delete is in flight
/// for `profile_dir`, so browser startup can defer via `PendingRelaunch`
/// without blocking the UI thread.
#[must_use]
pub fn is_profile_mutation_pending(profile_dir: &Path) -> bool {
    mutation_registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains_key(profile_dir)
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
        let active = active_profile_dirs.contains(&path)
            || crate::browser::shared_session::is_profile_dir_closing(&path)
            || crate::browser::shared_session::is_profile_locked_across_processes(profile_root, &profile_id);
        summaries.push(BrowserProfileSummary {
            profile_id,
            backends,
            active,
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
    if active_profile_dirs.contains(&profile_dir)
        || crate::browser::shared_session::is_profile_dir_closing(&profile_dir)
    {
        return Err(BrowserProfileError::ProfileInUse(profile_id.to_owned()));
    }
    let _profile_locks = acquire_profile_mutation_locks(profile_root, profile_id)?;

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
    if active_profile_dirs.contains(&profile_dir)
        || crate::browser::shared_session::is_profile_dir_closing(&profile_dir)
    {
        return Err(BrowserProfileError::ProfileInUse(profile_id.to_owned()));
    }
    let _profile_locks = acquire_profile_mutation_locks(profile_root, profile_id)?;
    let (removed_bytes, _) = measure_dir_contents(&profile_dir);
    std::fs::remove_dir_all(&profile_dir)?;
    Ok(removed_bytes)
}

fn acquire_profile_mutation_locks(
    profile_root: &Path,
    profile_id: &str,
) -> Result<crate::browser::shared_session::ProfileMutationLocks, BrowserProfileError> {
    crate::browser::shared_session::try_lock_existing_profile_locks(profile_root, profile_id).map_err(|error| {
        match error {
            crate::browser::shared_session::ProfileMutationLockError::Busy => {
                BrowserProfileError::ProfileInUse(profile_id.to_owned())
            }
            crate::browser::shared_session::ProfileMutationLockError::SymlinkRefused(path) => {
                BrowserProfileError::SymlinkRefused(path)
            }
            crate::browser::shared_session::ProfileMutationLockError::Io(io_error) => BrowserProfileError::Io(io_error),
        }
    })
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use browserctl_control::manifest::AgentIdentity;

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

    #[test]
    fn mutation_reservation_reports_pending_until_guard_drops() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("browser-profiles");
        let target = root.join(safe_local_id("race-panel"));
        assert!(!is_profile_mutation_pending(&target));

        let guard = reserve_profile_mutation(
            &root,
            &BrowserProfileOperation::Delete {
                profile_id: "race-panel".to_owned(),
            },
        )
        .expect("guard");
        assert!(is_profile_mutation_pending(&target));

        drop(guard);
        assert!(!is_profile_mutation_pending(&target));
    }

    #[test]
    fn default_profile_list_clear_and_delete_refuse_while_active_and_succeed_when_closed() {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = HorizonHome::from_root(temp.path().join("home"));
        let root = default_profile_root(&home);
        let default_dir = create_profile_fixture(&root, crate::browser::DEFAULT_BROWSER_PROFILE_ID);
        let config = BrowserConfig {
            command: Some(temp.path().join("missing-chrome").to_string_lossy().into_owned()),
            profile_root: Some(root.clone()),
            ..BrowserConfig::default()
        };

        let mut board = Board::new();
        let ws = board.create_workspace("web");
        let panel_id = board
            .create_panel(
                crate::panel::PanelOptions {
                    kind: PanelKind::Browser,
                    local_id: Some("panel-default".into()),
                    browser_config: Some(config.clone()),
                    ..crate::panel::PanelOptions::default()
                },
                ws,
            )
            .expect("default browser panel");

        let active = active_profile_dirs_for_board(&board, &home, &config);
        assert!(active.contains(&default_dir));

        let listed = list_profiles(&root, &active).expect("list active");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].profile_id, crate::browser::DEFAULT_BROWSER_PROFILE_ID);
        assert!(listed[0].active);

        let err = clear_profile_state(&root, crate::browser::DEFAULT_BROWSER_PROFILE_ID, None, &active)
            .expect_err("refuse clear while active");
        assert_eq!(err.code(), "profile_in_use");
        let err = delete_profile(&root, crate::browser::DEFAULT_BROWSER_PROFILE_ID, &active)
            .expect_err("refuse delete while active");
        assert_eq!(err.code(), "profile_in_use");

        // Close the panel and wait for its driver teardown to settle.
        board.close_panel(panel_id);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while board.has_pending_browser_cleanup() && std::time::Instant::now() < deadline {
            let _ = board.process_output();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!board.has_pending_browser_cleanup());

        let active_after_close = active_profile_dirs_for_board(&board, &home, &config);
        assert!(active_after_close.is_empty());

        let listed = list_profiles(&root, &active_after_close).expect("list closed");
        assert_eq!(listed.len(), 1);
        assert!(!listed[0].active);

        let (entries, bytes) = clear_profile_state(
            &root,
            crate::browser::DEFAULT_BROWSER_PROFILE_ID,
            None,
            &active_after_close,
        )
        .expect("clear closed default profile");
        assert_eq!(entries, 2);
        assert!(bytes > 0);
        assert!(default_dir.is_dir());

        delete_profile(&root, crate::browser::DEFAULT_BROWSER_PROFILE_ID, &active_after_close)
            .expect("delete closed default profile");
        assert!(!default_dir.exists());
    }

    #[test]
    fn cross_process_lock_marks_profile_active_and_refuses_offline_clear_and_delete() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("browser-profiles");
        let default_dir = create_profile_fixture(&root, crate::browser::DEFAULT_BROWSER_PROFILE_ID);

        let lock_path = crate::browser::shared_session::lock_file_path(
            &root,
            crate::browser::DEFAULT_BROWSER_PROFILE_ID,
            "chromium",
        );
        let external_lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .expect("open lock file");
        external_lock.try_lock().expect("acquire external lock");

        // Simulate an offline `browser_profile` call (`live_host_notified: false`)
        // with no in-process active panel dirs while another Horizon process holds `default`.
        let listed = execute_profile_operation(&root, &BrowserProfileOperation::List, &BTreeSet::new(), false, false);
        assert!(listed.ok);
        assert!(!listed.live_host_notified);
        let profiles = listed.profiles.expect("profiles");
        assert_eq!(profiles.len(), 1, "hidden .lock file must not appear as a profile");
        assert_eq!(profiles[0].profile_id, crate::browser::DEFAULT_BROWSER_PROFILE_ID);
        assert!(
            profiles[0].active,
            "profile locked by another Horizon process must report active: true"
        );

        let cleared = execute_profile_operation(
            &root,
            &BrowserProfileOperation::Clear {
                profile_id: crate::browser::DEFAULT_BROWSER_PROFILE_ID.to_owned(),
                backend: None,
            },
            &BTreeSet::new(),
            false,
            false,
        );
        assert!(!cleared.ok);
        assert_eq!(cleared.code.as_deref(), Some("profile_in_use"));
        assert!(default_dir.join("chromium/Default/Cookies").exists());

        let deleted = execute_profile_operation(
            &root,
            &BrowserProfileOperation::Delete {
                profile_id: crate::browser::DEFAULT_BROWSER_PROFILE_ID.to_owned(),
            },
            &BTreeSet::new(),
            false,
            false,
        );
        assert!(!deleted.ok);
        assert_eq!(deleted.code.as_deref(), Some("profile_in_use"));
        assert!(default_dir.exists());

        // Dropping the external lock unblocks listing, clearing, and deletion.
        drop(external_lock);

        let listed_after =
            execute_profile_operation(&root, &BrowserProfileOperation::List, &BTreeSet::new(), false, false);
        assert!(listed_after.ok);
        let profiles_after = listed_after.profiles.expect("profiles after unlock");
        assert_eq!(profiles_after.len(), 1);
        assert!(!profiles_after[0].active);

        let cleared_after = execute_profile_operation(
            &root,
            &BrowserProfileOperation::Clear {
                profile_id: crate::browser::DEFAULT_BROWSER_PROFILE_ID.to_owned(),
                backend: None,
            },
            &BTreeSet::new(),
            false,
            false,
        );
        assert!(cleared_after.ok);
        assert_eq!(cleared_after.cleared_entries, Some(2));
        assert!(default_dir.is_dir());

        let deleted_after = execute_profile_operation(
            &root,
            &BrowserProfileOperation::Delete {
                profile_id: crate::browser::DEFAULT_BROWSER_PROFILE_ID.to_owned(),
            },
            &BTreeSet::new(),
            false,
            false,
        );
        assert!(deleted_after.ok);
        assert!(!default_dir.exists());
    }
}
