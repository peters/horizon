//! Private live-host lease discovery and terminal-panel actor helpers for
//! `device_panel` and `cast`.
//!
//! Each running Horizon GUI host publishes a private `0600` lease record under
//! `<runtime-root>/runtime/live-hosts/<encoded-host-instance>.json` (inside a
//! `0700` directory owned by the effective user) and removes it on shutdown.
//!
//! Callers launched inside a Horizon agent panel (`HORIZON_BROWSER_ACTOR`) or
//! local `Shell` / `Command` panel (`HORIZON_PANEL_ACTOR`) use the exact host
//! and panel identity injected into their environment. External desktop MCP
//! servers (`horizon --browser-mcp` started without Horizon panel environment
//! variables, for example from an external IDE or terminal) inspect
//! `live-hosts`:
//! - when **exactly one** live Horizon host is active, the MCP server adopts
//!   that `host_instance` with a unique per-process `horizon:external:<nonce>`
//!   actor;
//! - when **zero** or **multiple** live Horizon hosts are active, the MCP
//!   server refuses with an explicit message instead of guessing.

use std::collections::BTreeSet;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use browserctl_control::manifest::{now_millis, valid_host_instance};
use browserctl_control::paths::{BrowserRuntimePaths, safe_local_id};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Environment variable injected into local `Shell` and `Command` panels so an
/// MCP server started inside them resolves to that panel's workspace and host
/// without enabling `HORIZON_BROWSER_ACTOR` browser-manifest scoping.
pub const PANEL_ACTOR_ENV: &str = "HORIZON_PANEL_ACTOR";

/// Schema version for [`LiveHostRecord`] files.
pub const RECORD_VERSION: u32 = 1;

/// Maximum bytes accepted from a single live-host record file.
pub const MAX_RECORD_BYTES: u64 = 4_096;

const PANEL_ACTOR_PREFIX: &str = "horizon:panel:";
const EXTERNAL_ACTOR_PREFIX: &str = "horizon:external:";
const MAX_PANEL_KEY_BYTES: usize = 80;
const MAX_NONCE_BYTES: usize = 64;

/// Errors returned while publishing a live-host lease.
#[derive(Debug, thiserror::Error)]
pub enum LiveHostError {
    #[error("invalid Horizon host instance")]
    InvalidHostInstance,
    #[error("{path} is not a private live-host directory")]
    NotPrivate { path: PathBuf },
    #[error("{path} could not hold a live-host lease: {source}")]
    Io { path: PathBuf, source: std::io::Error },
}

/// Outcome of inspecting `<runtime-root>/runtime/live-hosts/` for running
/// Horizon GUI windows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LiveHostResolution {
    /// Exactly one live Horizon host is active in this runtime root.
    Single(String),
    /// No live Horizon host is active (or the directory is absent or non-private).
    NoneRunning,
    /// Two or more live Horizon hosts share this runtime root concurrently.
    MultipleRunning,
}

/// Guard that removes this host's `live-hosts` record on shutdown or drop.
#[derive(Debug, Default)]
pub struct LiveHostLease {
    path: Option<PathBuf>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct LiveHostRecord {
    version: u32,
    host_instance: String,
    pid: u32,
    started_at_millis: i64,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    process_start_ticks: Option<u64>,
}

impl LiveHostLease {
    /// Publish a live-host record under the default runtime root.
    ///
    /// # Errors
    /// Returns [`LiveHostError`] if `host_instance` is invalid or the private
    /// directory or lease file cannot be created safely.
    pub fn acquire(host_instance: &str) -> Result<Self, LiveHostError> {
        Self::acquire_at(BrowserRuntimePaths::resolve().root(), host_instance)
    }

    /// Publish a live-host record under an explicit runtime root.
    ///
    /// # Errors
    /// Returns [`LiveHostError`] if `host_instance` is invalid or the private
    /// directory or lease file cannot be created safely.
    pub fn acquire_at(root: &Path, host_instance: &str) -> Result<Self, LiveHostError> {
        if !valid_host_instance(host_instance) {
            return Err(LiveHostError::InvalidHostInstance);
        }
        #[cfg(not(unix))]
        {
            let _ = root;
            Ok(Self { path: None })
        }
        #[cfg(unix)]
        {
            let dir = private_directory(root)?;
            prune_dead_records(&dir);
            let target = record_path(&dir, host_instance);
            let record = LiveHostRecord {
                version: RECORD_VERSION,
                host_instance: host_instance.to_owned(),
                pid: std::process::id(),
                started_at_millis: now_millis(),
                process_start_ticks: current_process_start_ticks(),
            };
            let encoded = serde_json::to_vec(&record).map_err(|error| LiveHostError::Io {
                path: target.clone(),
                source: std::io::Error::other(error),
            })?;
            write_private(&dir, &target, &encoded)?;
            Ok(Self { path: Some(target) })
        }
    }

    /// Remove this host's lease file immediately.
    pub fn release(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

impl Drop for LiveHostLease {
    fn drop(&mut self) {
        self.release();
    }
}

/// Inspect the default runtime root for active Horizon GUI hosts.
#[must_use]
pub fn resolve() -> LiveHostResolution {
    resolve_at(BrowserRuntimePaths::resolve().root())
}

/// Inspect an explicit runtime root for active Horizon GUI hosts.
#[must_use]
pub fn resolve_at(root: &Path) -> LiveHostResolution {
    #[cfg(not(unix))]
    {
        let _ = root;
        LiveHostResolution::NoneRunning
    }
    #[cfg(unix)]
    {
        let dir = directory(root);
        if !readable_directory(&dir) {
            return LiveHostResolution::NoneRunning;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return LiveHostResolution::NoneRunning;
        };
        let mut live_hosts = BTreeSet::new();
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            let Some(name) = record_file_name(&path) else {
                continue;
            };
            let Some(record) = read_record(&path, name) else {
                continue;
            };
            if record_is_live(&record) {
                live_hosts.insert(record.host_instance);
            } else {
                let _ = std::fs::remove_file(&path);
            }
        }
        match live_hosts.len() {
            0 => LiveHostResolution::NoneRunning,
            1 => live_hosts
                .into_iter()
                .next()
                .map_or(LiveHostResolution::NoneRunning, LiveHostResolution::Single),
            _ => LiveHostResolution::MultipleRunning,
        }
    }
}

/// Directory holding per-host lease files under `root`.
#[must_use]
pub fn directory(root: &Path) -> PathBuf {
    root.join("runtime").join("live-hosts")
}

/// Canonical bounded key identifying a local `Shell` or `Command` panel.
#[must_use]
pub fn panel_actor_key(local_id: &str) -> String {
    if valid_segment(local_id, MAX_PANEL_KEY_BYTES) {
        return local_id.to_owned();
    }
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    local_id.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// Value placed in [`PANEL_ACTOR_ENV`] for a local `Shell` or `Command` panel.
#[must_use]
pub fn panel_actor(local_id: &str) -> String {
    format!("{PANEL_ACTOR_PREFIX}{}", panel_actor_key(local_id))
}

/// Whether `value` is a well-formed [`PANEL_ACTOR_ENV`] value (`horizon:panel:<key>`).
#[must_use]
pub fn valid_panel_actor(value: &str) -> bool {
    value
        .strip_prefix(PANEL_ACTOR_PREFIX)
        .is_some_and(|key| valid_segment(key, MAX_PANEL_KEY_BYTES))
}

/// Build a per-MCP-session actor (`horizon:panel:<key>:<nonce>`) for a caller
/// inside a local `Shell` or `Command` panel so concurrent sessions in the same
/// terminal keep distinct viewer ownership while sharing panel placement.
#[must_use]
pub fn session_panel_actor(panel_actor: &str, session_nonce: &str) -> Option<String> {
    if !valid_panel_actor(panel_actor) || !valid_segment(session_nonce, MAX_NONCE_BYTES) {
        return None;
    }
    let actor = format!("{panel_actor}:{session_nonce}");
    (actor.len() <= 128).then_some(actor)
}

/// Extract `<key>` from a `horizon:panel:<key>:<nonce>` actor string.
#[must_use]
pub fn parse_session_panel_actor(actor: &str) -> Option<&str> {
    let rest = actor.strip_prefix(PANEL_ACTOR_PREFIX)?;
    let (key, nonce) = rest.split_once(':')?;
    (valid_segment(key, MAX_PANEL_KEY_BYTES) && valid_segment(nonce, MAX_NONCE_BYTES)).then_some(key)
}

/// Generate a fresh per-MCP-process hex nonce.
#[must_use]
pub fn new_session_nonce() -> String {
    Uuid::new_v4().simple().to_string()
}

/// Build a unique external caller actor (`horizon:external:<nonce>`) from `nonce`.
#[must_use]
pub fn external_actor_with_nonce(session_nonce: &str) -> Option<String> {
    valid_segment(session_nonce, MAX_NONCE_BYTES).then(|| format!("{EXTERNAL_ACTOR_PREFIX}{session_nonce}"))
}

/// Whether `actor` is a well-formed external MCP session actor (`horizon:external:<nonce>`).
#[must_use]
pub fn is_external_actor(actor: &str) -> bool {
    actor
        .strip_prefix(EXTERNAL_ACTOR_PREFIX)
        .is_some_and(|nonce| valid_segment(nonce, MAX_NONCE_BYTES))
}

fn valid_segment(value: &str, max_bytes: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_bytes
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
}

#[cfg(unix)]
fn record_path(dir: &Path, host_instance: &str) -> PathBuf {
    dir.join(format!("{}.json", safe_local_id(host_instance)))
}

#[cfg(unix)]
fn record_file_name(path: &Path) -> Option<&str> {
    let name = path.file_name()?.to_str()?;
    (!name.starts_with('.') && path.extension().is_some_and(|ext| ext == "json")).then_some(name)
}

#[cfg(unix)]
fn prune_dead_records(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let Some(name) = record_file_name(&path) else {
            continue;
        };
        if let Some(record) = read_record(&path, name)
            && !record_is_live(&record)
        {
            let _ = std::fs::remove_file(&path);
        }
    }
}

#[cfg(unix)]
fn private_directory(root: &Path) -> Result<PathBuf, LiveHostError> {
    use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _};

    let runtime = root.join("runtime");
    if let Ok(meta) = std::fs::symlink_metadata(&runtime)
        && (!meta.is_dir() || meta.file_type().is_symlink())
    {
        return Err(LiveHostError::NotPrivate { path: runtime });
    }
    let dir = directory(root);
    let io = |source| LiveHostError::Io {
        path: dir.clone(),
        source,
    };
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(io)?;
    let metadata = std::fs::symlink_metadata(&dir).map_err(io)?;
    if !metadata.is_dir()
        || metadata.file_type().is_symlink()
        || !private_metadata(&metadata)
        || metadata.mode() & 0o700 != 0o700
    {
        return Err(LiveHostError::NotPrivate { path: dir });
    }
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).map_err(io)?;
    Ok(dir)
}

#[cfg(unix)]
fn readable_directory(dir: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;

    if let Some(parent) = dir.parent()
        && std::fs::symlink_metadata(parent).is_ok_and(|meta| !meta.is_dir() || meta.file_type().is_symlink())
    {
        return false;
    }
    std::fs::symlink_metadata(dir).is_ok_and(|metadata| {
        metadata.is_dir()
            && !metadata.file_type().is_symlink()
            && private_metadata(&metadata)
            && metadata.mode() & 0o700 == 0o700
    })
}

#[cfg(unix)]
fn private_metadata(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;

    metadata.uid() == rustix::process::geteuid().as_raw() && metadata.mode().trailing_zeros() >= 6
}

#[cfg(unix)]
fn read_private_bounded(path: &Path) -> Option<Vec<u8>> {
    use rustix::fs::{Mode, OFlags};
    use std::io::Read as _;

    let fd = rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .ok()?;
    let file = std::fs::File::from(fd);
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || !private_metadata(&metadata) {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_RECORD_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_RECORD_BYTES {
        return None;
    }
    Some(bytes)
}

#[cfg(unix)]
fn read_record(path: &Path, file_name: &str) -> Option<LiveHostRecord> {
    let bytes = read_private_bounded(path)?;
    let record: LiveHostRecord = serde_json::from_slice(&bytes).ok()?;
    if record.version != RECORD_VERSION || !valid_host_instance(&record.host_instance) {
        return None;
    }
    let expected_name = format!("{}.json", safe_local_id(&record.host_instance));
    (file_name == expected_name).then_some(record)
}

#[cfg(unix)]
fn record_is_live(record: &LiveHostRecord) -> bool {
    if record.pid == 0 {
        return false;
    }
    let Some(pid) = i32::try_from(record.pid).ok().and_then(rustix::process::Pid::from_raw) else {
        return false;
    };
    if rustix::process::test_kill_process(pid).is_err() {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        let Some((state, ticks)) = linux_proc_state_and_start_ticks(record.pid) else {
            return false;
        };
        if state == 'Z' {
            return false;
        }
        if record.process_start_ticks.is_some_and(|expected| expected != ticks) {
            return false;
        }
    }
    true
}

#[cfg(unix)]
fn current_process_start_ticks() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        linux_proc_state_and_start_ticks(std::process::id()).map(|(_, ticks)| ticks)
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

#[cfg(target_os = "linux")]
fn linux_proc_state_and_start_ticks(pid: u32) -> Option<(char, u64)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after_comm = stat.rsplit_once(')')?.1;
    let mut fields = after_comm.split_whitespace();
    let state = fields.next()?.chars().next()?;
    let ticks = fields.nth(18)?.parse().ok()?;
    Some((state, ticks))
}

#[cfg(unix)]
fn write_private(dir: &Path, target: &Path, bytes: &[u8]) -> Result<(), LiveHostError> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;

    let temp = dir.join(format!(".{}.tmp", Uuid::new_v4()));
    let io = |path: &Path, source| LiveHostError::Io {
        path: path.to_path_buf(),
        source,
    };
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temp)
        .map_err(|source| io(&temp, source))?;
    if let Err(source) = file
        .set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))
        .and_then(|()| file.write_all(bytes))
        .and_then(|()| file.flush())
    {
        drop(file);
        let _ = std::fs::remove_file(&temp);
        return Err(io(&temp, source));
    }
    drop(file);
    if let Err(source) = std::fs::rename(&temp, target) {
        let _ = std::fs::remove_file(&temp);
        return Err(io(target, source));
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    #[test]
    fn resolves_none_single_and_multiple_live_hosts_and_cleans_up_on_drop() {
        let home = tempfile::tempdir().expect("temp home");
        assert_eq!(resolve_at(home.path()), LiveHostResolution::NoneRunning);

        let first = LiveHostLease::acquire_at(home.path(), "host-alpha").expect("first lease");
        assert_eq!(
            resolve_at(home.path()),
            LiveHostResolution::Single("host-alpha".to_owned())
        );

        let second = LiveHostLease::acquire_at(home.path(), "host-beta").expect("second lease");
        assert_eq!(resolve_at(home.path()), LiveHostResolution::MultipleRunning);

        drop(first);
        assert_eq!(
            resolve_at(home.path()),
            LiveHostResolution::Single("host-beta".to_owned())
        );

        drop(second);
        assert_eq!(resolve_at(home.path()), LiveHostResolution::NoneRunning);
    }

    #[test]
    fn prunes_dead_pid_records_and_rejects_widened_or_symlinked_files() {
        let home = tempfile::tempdir().expect("temp home");
        let dir = private_directory(home.path()).expect("private dir");

        // Dead process record is ignored and pruned.
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "exit 0"])
            .spawn()
            .expect("spawn child");
        let dead_pid = child.id();
        let _ = child.wait();
        let dead_host = "dead-host";
        let dead_path = record_path(&dir, dead_host);
        let dead_body = serde_json::to_vec(&LiveHostRecord {
            version: RECORD_VERSION,
            host_instance: dead_host.to_owned(),
            pid: dead_pid,
            started_at_millis: 1,
            process_start_ticks: None,
        })
        .expect("encode");
        write_private(&dir, &dead_path, &dead_body).expect("write dead");

        assert_eq!(resolve_at(home.path()), LiveHostResolution::NoneRunning);
        assert!(!dead_path.exists(), "dead host record should be pruned");

        // Group-readable file is ignored.
        let wide_host = "wide-host";
        let wide_path = record_path(&dir, wide_host);
        let wide_body = serde_json::to_vec(&LiveHostRecord {
            version: RECORD_VERSION,
            host_instance: wide_host.to_owned(),
            pid: std::process::id(),
            started_at_millis: 1,
            process_start_ticks: current_process_start_ticks(),
        })
        .expect("encode");
        write_private(&dir, &wide_path, &wide_body).expect("write");
        std::fs::set_permissions(&wide_path, std::fs::Permissions::from_mode(0o640)).expect("widen file");
        assert_eq!(resolve_at(home.path()), LiveHostResolution::NoneRunning);
        std::fs::remove_file(&wide_path).expect("clean wide file");

        // Symlinked record is ignored.
        let outside = home.path().join("outside.json");
        std::fs::write(&outside, &wide_body).expect("write outside");
        std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o600)).expect("mode");
        let symlink_path = record_path(&dir, wide_host);
        std::os::unix::fs::symlink(&outside, &symlink_path).expect("symlink");
        assert_eq!(resolve_at(home.path()), LiveHostResolution::NoneRunning);
        std::fs::remove_file(&symlink_path).expect("clean symlink");

        // Widened directory fails closed without mutating files.
        let lease = LiveHostLease::acquire_at(home.path(), "live-host").expect("lease");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).expect("widen dir");
        assert_eq!(resolve_at(home.path()), LiveHostResolution::NoneRunning);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).expect("restore dir");
        assert_eq!(
            resolve_at(home.path()),
            LiveHostResolution::Single("live-host".to_owned())
        );
        drop(lease);
    }

    #[test]
    fn panel_and_external_actors_stay_workspace_scoped_bounded_and_disjoint() {
        let base = panel_actor("panel-42");
        assert_eq!(base, "horizon:panel:panel-42");
        assert!(valid_panel_actor(&base));
        let nonce = new_session_nonce();
        let session = session_panel_actor(&base, &nonce).expect("session panel actor");
        assert!(browserctl_control::manifest::actor_is_workspace_scoped(&session));
        assert_eq!(parse_session_panel_actor(&session), Some("panel-42"));
        assert!(!is_external_actor(&session));

        let long_base = panel_actor(&"x".repeat(500));
        let long_session = session_panel_actor(&long_base, &nonce).expect("hashed panel actor");
        assert!(long_session.len() <= 128);
        assert!(parse_session_panel_actor(&long_session).is_some());

        let external = external_actor_with_nonce(&nonce).expect("external actor");
        assert!(browserctl_control::manifest::actor_is_workspace_scoped(&external));
        assert!(is_external_actor(&external));
        assert!(parse_session_panel_actor(&external).is_none());
    }
}
