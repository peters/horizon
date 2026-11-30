//! Local window-wake channel so a second `horizon` start can reveal a hidden
//! window running under the same `HorizonHome`.
//!
//! The channel lives in `<home>/runtime/window-wake/` (mode `0700`). A request
//! is `<uuid>.request`, a claim is `<uuid>.claim`, and an answer is
//! `<uuid>.answer` (all mode `0600`, written atomically via temp file + rename
//! or `create_new` for exclusive claim).
//!
//! Every file in the directory is untrusted input as documented in
//! `docs/review/trust-boundaries/window-wake.md`:
//! - Only the `show` verb and version `1` are accepted; no command, path, or
//!   arbitrary argument travels over this channel.
//! - Every read uses `O_NOFOLLOW` + `fstat` ownership/mode checks and caps
//!   bytes at [`MAX_RECORD_BYTES`].
//! - Only one running window claims a given request via `create_new`.
//! - All directory I/O runs on a worker thread, never on the UI thread.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Protocol version for wake request and answer records.
pub const RECORD_VERSION: u32 = 1;

/// The single supported request verb: show and raise the main window.
pub const VERB_SHOW: &str = "show";

/// Age after which requests, claims, and answers are expired and pruned.
pub const REQUEST_MAX_AGE: Duration = Duration::from_secs(10);

/// Maximum bytes read from any single request or answer file.
pub const MAX_RECORD_BYTES: u64 = 4_096;

/// Maximum wake requests claimed by a window in one tick.
pub const MAX_REQUESTS_PER_TICK: usize = 4;

/// Maximum time a second start waits for a running window to answer.
pub const CALLER_WAIT: Duration = Duration::from_secs(5);

/// Poll interval while a second start waits for an answer file.
const CALLER_POLL: Duration = Duration::from_millis(20);

/// Refusal reason when a running window ends on close (`Quit` mode) so the
/// caller opens its own window.
pub const KEEP_RUNNING_OFF: &str = "keep_running_off";

/// Refusal reason when a running window is busy shutting down or switching
/// sessions.
pub const WINDOW_BUSY: &str = "window_busy";

/// Errors produced by the window-wake channel.
#[derive(Debug, thiserror::Error)]
pub enum WindowWakeError {
    /// An I/O error occurred while reading or writing a channel path.
    #[error("{path} is not usable as a window wake channel: {source}")]
    Io {
        /// Path that failed.
        path: PathBuf,
        /// Underlying system error.
        source: std::io::Error,
    },
    /// The wake directory is a symlink, belongs to another user, or has group
    /// or other permission bits set.
    #[error("{path} is not a private window wake directory")]
    NotPrivate {
        /// Directory that failed privacy validation.
        path: PathBuf,
    },
}

/// Answer returned by a running window to a second start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The running window made itself visible and raised itself.
    Shown,
    /// The running window declined to take over the start.
    Refused {
        /// Constant reason code from this module.
        reason: String,
    },
}

/// A validated wake request claimed exclusively by one running window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WakeRequest {
    id: String,
}

impl WakeRequest {
    /// UUID string identifying the request's `.request`, `.claim`, and
    /// `.answer` files.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }
}

/// Channel directory inside `home_root`.
#[must_use]
pub fn directory(home_root: &Path) -> PathBuf {
    home_root.join("runtime").join("window-wake")
}

/// Current Unix time in milliseconds.
#[must_use]
pub fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
}

/// Asks a running window of `home_root` to show itself, waiting up to
/// [`CALLER_WAIT`]. Returns `Ok(None)` when no window answers in time.
///
/// # Errors
///
/// Returns why the private wake directory or request file could not be used.
pub fn ask_window(home_root: &Path) -> Result<Option<Answer>, WindowWakeError> {
    ask_window_with(home_root, CALLER_WAIT)
}

/// [`ask_window`] with an explicit wait duration.
///
/// # Errors
///
/// Returns why the private wake directory or request file could not be used.
pub fn ask_window_with(home_root: &Path, wait: Duration) -> Result<Option<Answer>, WindowWakeError> {
    #[cfg(not(unix))]
    {
        let _ = (home_root, wait);
        Ok(None)
    }
    #[cfg(unix)]
    {
        let directory = private_directory(home_root)?;
        let id = Uuid::new_v4().to_string();
        let record = RequestRecord {
            version: RECORD_VERSION,
            verb: VERB_SHOW.to_owned(),
            requested_at_millis: now_millis(),
        };
        let encoded = serde_json::to_vec(&record).map_err(|error| WindowWakeError::Io {
            path: directory.clone(),
            source: std::io::Error::other(error),
        })?;
        write_private(&directory, &request_path(&directory, &id), &encoded)?;
        let deadline = Instant::now() + wait;
        loop {
            if let Some(answer) = read_answer(&directory, &id) {
                remove_files(&directory, &id);
                return Ok(Some(answer));
            }
            if Instant::now() >= deadline {
                remove_files(&directory, &id);
                return Ok(None);
            }
            std::thread::sleep(CALLER_POLL);
        }
    }
}

/// Whether `home_root` currently has at least one fresh `.request` file.
/// Reads no file contents and removes nothing.
#[must_use]
pub fn has_pending(home_root: &Path, now_ms: i64) -> bool {
    #[cfg(not(unix))]
    {
        let _ = (home_root, now_ms);
        false
    }
    #[cfg(unix)]
    {
        let directory = directory(home_root);
        if !readable(&directory) {
            return false;
        }
        let Ok(entries) = std::fs::read_dir(&directory) else {
            return false;
        };
        entries.filter_map(Result::ok).any(|entry| {
            let path = entry.path();
            is_request_name(&path) && modified_millis(&path).is_some_and(|at| is_fresh(at, now_ms))
        })
    }
}

/// Removes expired `.request`, `.claim`, and `.answer` files in `home_root`.
///
/// # Errors
///
/// Returns why an expired file could not be removed.
pub fn prune(home_root: &Path, now_ms: i64) -> Result<(), WindowWakeError> {
    #[cfg(not(unix))]
    {
        let _ = (home_root, now_ms);
        Ok(())
    }
    #[cfg(unix)]
    {
        let directory = directory(home_root);
        if !readable(&directory) {
            return Ok(());
        }
        let Ok(entries) = std::fs::read_dir(&directory) else {
            return Ok(());
        };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if !is_channel_name(&path) {
                continue;
            }
            if modified_millis(&path).is_some_and(|at| !is_fresh(at, now_ms)) {
                let _ = remove(&path);
            }
        }
        Ok(())
    }
}

/// Claims up to [`MAX_REQUESTS_PER_TICK`] valid fresh wake requests, removing
/// invalid, stale, or excess request files.
///
/// # Errors
///
/// Returns why the channel could not be claimed or cleaned.
pub fn claim(home_root: &Path, now_ms: i64) -> Result<Vec<WakeRequest>, WindowWakeError> {
    #[cfg(not(unix))]
    {
        let _ = (home_root, now_ms);
        Ok(Vec::new())
    }
    #[cfg(unix)]
    {
        prune(home_root, now_ms)?;
        let directory = directory(home_root);
        if !readable(&directory) {
            return Ok(Vec::new());
        }
        let Ok(entries) = std::fs::read_dir(&directory) else {
            return Ok(Vec::new());
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| is_request_name(path))
            .collect();
        paths.sort();

        let mut claimed = Vec::new();
        for path in paths {
            let Some(id) = path.file_stem().and_then(|stem| stem.to_str()).map(str::to_owned) else {
                let _ = remove(&path);
                continue;
            };
            let Some(request) = read_request(&path, &id, now_ms) else {
                let _ = remove(&path);
                continue;
            };
            if claimed.len() >= MAX_REQUESTS_PER_TICK {
                let _ = remove(&path);
                continue;
            }
            if !claim_exclusively(&directory, &request.id)? {
                continue;
            }
            let _ = remove(&path);
            claimed.push(request);
        }
        Ok(claimed)
    }
}

/// Writes `answer` for a claimed `request` and removes its claim file.
///
/// # Errors
///
/// Returns why the answer file could not be written or the claim removed.
pub fn answer(home_root: &Path, request: &WakeRequest, answer: &Answer) -> Result<(), WindowWakeError> {
    #[cfg(not(unix))]
    {
        let _ = (home_root, request, answer);
        Ok(())
    }
    #[cfg(unix)]
    {
        let directory = directory(home_root);
        if !readable(&directory) {
            return Err(WindowWakeError::NotPrivate { path: directory });
        }
        let (outcome, reason) = match answer {
            Answer::Shown => ("shown", None),
            Answer::Refused { reason } => ("refused", Some(reason.clone())),
        };
        let record = AnswerRecord {
            version: RECORD_VERSION,
            outcome: outcome.to_owned(),
            reason,
        };
        let encoded = serde_json::to_vec(&record).map_err(|error| WindowWakeError::Io {
            path: answer_path(&directory, request.id()),
            source: std::io::Error::other(error),
        })?;
        write_private(&directory, &answer_path(&directory, request.id()), &encoded)?;
        remove(&claim_path(&directory, request.id()))
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RequestRecord {
    version: u32,
    verb: String,
    requested_at_millis: i64,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct AnswerRecord {
    version: u32,
    outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

fn is_fresh(at: i64, now_ms: i64) -> bool {
    now_ms.saturating_sub(at).abs() <= i64::try_from(REQUEST_MAX_AGE.as_millis()).unwrap_or(i64::MAX)
}

fn request_path(directory: &Path, id: &str) -> PathBuf {
    directory.join(format!("{id}.request"))
}

fn claim_path(directory: &Path, id: &str) -> PathBuf {
    directory.join(format!("{id}.claim"))
}

fn answer_path(directory: &Path, id: &str) -> PathBuf {
    directory.join(format!("{id}.answer"))
}

fn remove_files(directory: &Path, id: &str) {
    for path in [
        request_path(directory, id),
        claim_path(directory, id),
        answer_path(directory, id),
    ] {
        let _ = std::fs::remove_file(path);
    }
}

fn remove(path: &Path) -> Result<(), WindowWakeError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(source) => Err(WindowWakeError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn is_request_name(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_suffix(".request"))
        .is_some_and(is_id)
}

fn is_channel_name(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    [".request", ".claim", ".answer"]
        .iter()
        .any(|suffix| name.strip_suffix(suffix).is_some_and(is_id))
}

fn is_id(text: &str) -> bool {
    text.len() == 36 && Uuid::parse_str(text).is_ok()
}

fn modified_millis(path: &Path) -> Option<i64> {
    let modified = std::fs::symlink_metadata(path).ok()?.modified().ok()?;
    let elapsed = modified.duration_since(UNIX_EPOCH).ok()?;
    i64::try_from(elapsed.as_millis()).ok()
}

#[cfg(unix)]
fn private_directory(home_root: &Path) -> Result<PathBuf, WindowWakeError> {
    use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _};

    let runtime = home_root.join("runtime");
    if let Ok(meta) = std::fs::symlink_metadata(&runtime)
        && !meta.is_dir()
    {
        return Err(WindowWakeError::NotPrivate { path: runtime });
    }
    let directory = directory(home_root);
    let io = |source| WindowWakeError::Io {
        path: directory.clone(),
        source,
    };
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&directory)
        .map_err(io)?;
    let metadata = std::fs::symlink_metadata(&directory).map_err(io)?;
    if !metadata.is_dir() || !private_metadata(&metadata) || metadata.mode() & 0o700 != 0o700 {
        return Err(WindowWakeError::NotPrivate { path: directory });
    }
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).map_err(io)?;
    Ok(directory)
}

#[cfg(unix)]
fn readable(directory: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;

    if let Some(parent) = directory.parent()
        && std::fs::symlink_metadata(parent).is_ok_and(|meta| !meta.is_dir())
    {
        return false;
    }
    std::fs::symlink_metadata(directory)
        .is_ok_and(|metadata| metadata.is_dir() && private_metadata(&metadata) && metadata.mode() & 0o700 == 0o700)
}

#[cfg(unix)]
fn private_metadata(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;

    metadata.uid() == rustix::process::geteuid().as_raw() && metadata.mode().trailing_zeros() >= 6
}

#[cfg(unix)]
fn read_private_bounded(path: &Path) -> Option<Vec<u8>> {
    use std::io::Read as _;

    use rustix::fs::{Mode, OFlags};

    let fd = rustix::fs::open(path, OFlags::RDONLY | OFlags::NOFOLLOW, Mode::empty()).ok()?;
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
fn read_request(path: &Path, id: &str, now_ms: i64) -> Option<WakeRequest> {
    let bytes = read_private_bounded(path)?;
    let record: RequestRecord = serde_json::from_slice(&bytes).ok()?;
    if record.version != RECORD_VERSION || record.verb != VERB_SHOW {
        return None;
    }
    if !is_fresh(record.requested_at_millis, now_ms) {
        return None;
    }
    Some(WakeRequest { id: id.to_owned() })
}

#[cfg(unix)]
fn read_answer(directory: &Path, id: &str) -> Option<Answer> {
    let path = answer_path(directory, id);
    let bytes = read_private_bounded(&path)?;
    let record: AnswerRecord = serde_json::from_slice(&bytes).ok()?;
    if record.version != RECORD_VERSION {
        return None;
    }
    match record.outcome.as_str() {
        "shown" => Some(Answer::Shown),
        "refused" => Some(Answer::Refused {
            reason: record.reason.unwrap_or_default(),
        }),
        _ => None,
    }
}

#[cfg(unix)]
fn claim_exclusively(directory: &Path, id: &str) -> Result<bool, WindowWakeError> {
    use std::os::unix::fs::OpenOptionsExt as _;

    let path = claim_path(directory, id);
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
    {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(false),
        Err(source) => Err(WindowWakeError::Io { path, source }),
    }
}

#[cfg(unix)]
fn write_private(directory: &Path, target: &Path, bytes: &[u8]) -> Result<(), WindowWakeError> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;

    let temp = directory.join(format!(".{}.tmp", Uuid::new_v4()));
    let io = |path: &Path, source| WindowWakeError::Io {
        path: path.to_path_buf(),
        source,
    };
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temp)
        .map_err(|source| io(&temp, source))?;
    if let Err(source) = file.write_all(bytes).and_then(|()| file.flush()) {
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
    use std::time::Duration;

    use super::{
        Answer, KEEP_RUNNING_OFF, MAX_RECORD_BYTES, MAX_REQUESTS_PER_TICK, REQUEST_MAX_AGE, WindowWakeError, answer,
        ask_window_with, claim, directory, has_pending, now_millis,
    };

    #[test]
    fn caller_and_window_exchange_shown_answer_and_clean_up() {
        let home = tempfile::tempdir().expect("temp home");
        let root = home.path().to_path_buf();
        let root_for_window = root.clone();
        let handle = std::thread::spawn(move || {
            for _ in 0..100 {
                let claimed = claim(&root_for_window, now_millis()).expect("claim");
                if let Some(request) = claimed.into_iter().next() {
                    answer(&root_for_window, &request, &Answer::Shown).expect("answer");
                    return true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            false
        });

        let result = ask_window_with(&root, Duration::from_secs(2)).expect("ask");
        assert!(handle.join().expect("join"));
        assert_eq!(result, Some(Answer::Shown));
        assert!(!has_pending(&root, now_millis()));
    }

    #[test]
    fn caller_receives_refused_answer_and_timeout_returns_none() {
        let home = tempfile::tempdir().expect("temp home");
        let root = home.path().to_path_buf();

        // No listener -> bounded wait returns None and cleans up.
        assert_eq!(ask_window_with(&root, Duration::from_millis(60)).expect("ask"), None);
        assert!(!has_pending(&root, now_millis()));

        // Listener refusing with KEEP_RUNNING_OFF.
        let root_for_window = root.clone();
        let handle = std::thread::spawn(move || {
            for _ in 0..100 {
                let claimed = claim(&root_for_window, now_millis()).expect("claim");
                if let Some(request) = claimed.into_iter().next() {
                    answer(
                        &root_for_window,
                        &request,
                        &Answer::Refused {
                            reason: KEEP_RUNNING_OFF.to_owned(),
                        },
                    )
                    .expect("answer");
                    return true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            false
        });
        let result = ask_window_with(&root, Duration::from_secs(2)).expect("ask");
        assert!(handle.join().expect("join"));
        assert_eq!(
            result,
            Some(Answer::Refused {
                reason: KEEP_RUNNING_OFF.to_owned(),
            })
        );
    }

    #[test]
    fn invalid_verb_unknown_field_oversized_and_stale_requests_are_rejected_and_removed() {
        let home = tempfile::tempdir().expect("temp home");
        let dir = directory(home.path());
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).expect("mode");

        let now = now_millis();
        let write_req = |body: &[u8]| {
            let path = dir.join(format!("{}.request", uuid::Uuid::new_v4()));
            std::fs::write(&path, body).expect("write");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("mode");
            path
        };

        let bad_verb = write_req(format!(r#"{{"version":1,"verb":"exec","requested_at_millis":{now}}}"#).as_bytes());
        let unknown_field =
            write_req(format!(r#"{{"version":1,"verb":"show","requested_at_millis":{now},"cmd":"ls"}}"#).as_bytes());
        let stale_at = now - i64::try_from(REQUEST_MAX_AGE.as_millis()).expect("age") - 5_000;
        let stale = write_req(format!(r#"{{"version":1,"verb":"show","requested_at_millis":{stale_at}}}"#).as_bytes());
        let oversized = write_req(&vec![b' '; usize::try_from(MAX_RECORD_BYTES + 16).expect("size")]);

        assert!(claim(home.path(), now).expect("claim").is_empty());
        for path in [bad_verb, unknown_field, stale, oversized] {
            assert!(!path.exists(), "rejected request must be removed: {}", path.display());
        }
    }

    #[test]
    fn widened_directory_is_refused_without_removing_anything() {
        let home = tempfile::tempdir().expect("temp home");
        let dir = directory(home.path());
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).expect("wide mode");

        let sentinel = dir.join(format!("{}.request", uuid::Uuid::new_v4()));
        std::fs::write(&sentinel, b"keep").expect("write");

        assert!(matches!(
            ask_window_with(home.path(), Duration::from_millis(20)),
            Err(WindowWakeError::NotPrivate { .. })
        ));
        assert!(claim(home.path(), now_millis()).expect("ignored").is_empty());
        assert!(sentinel.exists(), "non-private directory must not be mutated");
    }

    #[test]
    fn claim_caps_requests_per_tick() {
        let home = tempfile::tempdir().expect("temp home");
        let dir = directory(home.path());
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).expect("mode");

        let now = now_millis();
        for _ in 0..(MAX_REQUESTS_PER_TICK + 3) {
            let path = dir.join(format!("{}.request", uuid::Uuid::new_v4()));
            let body = format!(r#"{{"version":1,"verb":"show","requested_at_millis":{now}}}"#);
            std::fs::write(&path, body).expect("write");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("mode");
        }

        let claimed = claim(home.path(), now).expect("claim");
        assert_eq!(claimed.len(), MAX_REQUESTS_PER_TICK);
        assert!(!has_pending(home.path(), now));
    }
}
