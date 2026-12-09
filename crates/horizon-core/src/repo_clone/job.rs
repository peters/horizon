//! Background repository clone execution, progress parsing, and safe cleanup.
//!
//! Clones run on a worker thread in their own process group with interactive
//! prompts disabled. `cancel()` and `Drop` signal cancellation and return
//! immediately so the UI thread never blocks; the worker thread kills the
//! process group, waits for it, removes the destination folder only when this
//! job created it, and sends `CloneEvent::Failed(CloneError::Cancelled)`.

use std::ffi::OsString;
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, Command, ExitStatus, Stdio};
use std::sync::Arc;
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use super::child::{configure_process_group, kill_child_process_group, resolve_program};
use super::destination::{DestinationState, check_destination, missing_parent_folders, validate_destination_path};
pub use super::progress::{CloneError, ClonePhase, CloneProgress, parse_progress_line};
use super::progress::{classify_clone_error, sanitize_clone_error};
use super::prompts::configure_non_interactive_env;
use super::source::{CloneSource, DEFAULT_GITHUB_HOST};

/// Default inactivity window before emitting [`CloneEvent::Stalled`].
pub const DEFAULT_STALL_TIMEOUT: Duration = Duration::from_secs(120);

const POLL_INTERVAL: Duration = Duration::from_millis(20);
const MAX_STDERR_TAIL_BYTES: usize = 16 * 1024;
const STDERR_READ_CHUNK: usize = 1024;

/// Events emitted by a running [`CloneJob`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloneEvent {
    Progress(CloneProgress),
    /// No output arrived for the configured stall window; the job is still
    /// running.
    Stalled,
    Done(PathBuf),
    Failed(CloneError),
}

const BOUNDED_WAIT_POLL: Duration = Duration::from_millis(10);

/// Options controlling how a [`CloneJob`] runs.
#[derive(Clone, Debug)]
pub struct CloneJobOptions {
    /// Prefer `gh repo clone` for `github.com` sources when `gh` is ready.
    pub use_gh_for_github: bool,
    /// Explicit `gh` binary path (resolved on `PATH` when `None`).
    pub gh_program: Option<PathBuf>,
    /// Explicit `git` binary path (resolved on `PATH` when `None`).
    pub git_program: Option<PathBuf>,
    /// Duration of stderr silence before emitting [`CloneEvent::Stalled`].
    pub stall_timeout: Duration,
}

impl Default for CloneJobOptions {
    fn default() -> Self {
        Self {
            use_gh_for_github: false,
            gh_program: None,
            git_program: None,
            stall_timeout: DEFAULT_STALL_TIMEOUT,
        }
    }
}

enum CloneTarget {
    Remote(CloneSource),
    #[cfg(test)]
    LocalPathForTest(PathBuf),
}

/// Handle to a repository clone running on a worker thread.
///
/// Calling [`CloneJob::cancel`] or dropping the handle sets the cancellation
/// flag and returns immediately without blocking the caller. The worker thread
/// terminates the clone process group, waits for it, removes the destination
/// folder only when this job created it, and sends
/// `CloneEvent::Failed(CloneError::Cancelled)` as its last event.
pub struct CloneJob {
    rx: mpsc::Receiver<CloneEvent>,
    cancel: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
    #[cfg(test)]
    wait_polls: Arc<AtomicUsize>,
}

impl CloneJob {
    /// Starts cloning `source` into `destination` with default options.
    #[must_use]
    pub fn start(source: CloneSource, destination: PathBuf) -> Self {
        Self::start_with_options(source, destination, CloneJobOptions::default())
    }

    /// Starts cloning `source` into `destination` with explicit options.
    #[must_use]
    pub fn start_with_options(source: CloneSource, destination: PathBuf, options: CloneJobOptions) -> Self {
        Self::spawn_target(CloneTarget::Remote(source), destination, options)
    }

    fn spawn_target(target: CloneTarget, destination: PathBuf, options: CloneJobOptions) -> Self {
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        #[cfg(test)]
        let wait_polls = Arc::new(AtomicUsize::new(0));
        #[cfg(test)]
        let worker_polls = Arc::clone(&wait_polls);

        let worker = thread::spawn(move || {
            run_clone_worker(
                &target,
                &destination,
                &options,
                &worker_cancel,
                &tx,
                #[cfg(test)]
                &worker_polls,
            );
        });
        Self {
            rx,
            cancel,
            worker: Some(worker),
            #[cfg(test)]
            wait_polls,
        }
    }

    /// Non-blocking poll suitable for the UI thread.
    ///
    /// # Errors
    ///
    /// Propagates [`TryRecvError`] from the underlying channel.
    pub fn try_recv(&self) -> Result<CloneEvent, TryRecvError> {
        self.rx.try_recv()
    }

    /// Blocks until the next event arrives (for worker threads and tests).
    ///
    /// # Errors
    ///
    /// Returns [`mpsc::RecvError`] when the worker thread has exited.
    pub fn recv(&self) -> Result<CloneEvent, mpsc::RecvError> {
        self.rx.recv()
    }

    /// Blocks up to `timeout` for the next event.
    ///
    /// # Errors
    ///
    /// Propagates [`RecvTimeoutError`] from the underlying channel.
    pub fn recv_timeout(&self, timeout: Duration) -> Result<CloneEvent, RecvTimeoutError> {
        self.rx.recv_timeout(timeout)
    }

    /// Requests cancellation and returns immediately without blocking the
    /// caller. Safe to call on the UI thread.
    ///
    /// The worker thread kills the process group, cleans up a destination
    /// folder created by this job, and sends
    /// `CloneEvent::Failed(CloneError::Cancelled)` as its last event.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Cancels the clone and blocks until the worker thread has killed the
    /// process group and finished cleanup.
    ///
    /// Never call this on the UI thread; use it only from tests or a worker
    /// thread.
    pub fn cancel_and_wait(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl CloneJob {
    /// Cancels the clone and waits at most `timeout` for the worker thread to
    /// kill the process group and finish cleanup. Returns `true` when the
    /// worker finished in that time.
    ///
    /// This blocks the caller for up to `timeout`. Use it only where a bounded
    /// wait is permitted, such as application exit, where the process ends
    /// before a detached worker could clean up.
    pub fn cancel_and_wait_for(&mut self, timeout: Duration) -> bool {
        self.cancel.store(true, Ordering::Relaxed);
        let Some(handle) = self.worker.take() else {
            return true;
        };
        let deadline = Instant::now() + timeout;
        while !handle.is_finished() {
            if Instant::now() >= deadline {
                self.worker = Some(handle);
                return false;
            }
            thread::sleep(BOUNDED_WAIT_POLL);
        }
        let _ = handle.join();
        true
    }
}

impl Drop for CloneJob {
    fn drop(&mut self) {
        // Set the cancel flag and detach the worker thread so dropping a
        // CloneJob on the UI thread never blocks on kill grace or cleanup.
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// Records whether this job made the destination folder and which parent folders it made, so a
/// failed or cancelled job removes only folders that it made itself.
pub(crate) struct CreatedDestinationGuard {
    destination: PathBuf,
    created_by_job: bool,
    /// Parent folders that this job made, the topmost first.
    created_parents: Vec<PathBuf>,
    expected_parent: Option<PathBuf>,
    expected_name: Option<OsString>,
}

impl CreatedDestinationGuard {
    pub(crate) fn capture(destination: &Path) -> Result<Self, CloneError> {
        let existed_before = fs::symlink_metadata(destination).is_ok();
        if existed_before {
            match check_destination(destination) {
                Ok(DestinationState::EmptyFolder | DestinationState::Free) => {}
                Ok(DestinationState::ExistingCheckoutOf(_) | DestinationState::Occupied) => {
                    return Err(CloneError::DestinationExists);
                }
                Err(error) => return Err(CloneError::Other(error.to_string())),
            }
        }
        let created_parents = if existed_before {
            Vec::new()
        } else {
            create_missing_parents(destination)?
        };

        // `create_dir` fails if the folder exists, so only one job, and no other process, can
        // be the one that made it. `git clone` accepts an empty folder as its destination.
        let created_by_job = if existed_before {
            false
        } else {
            match fs::create_dir(destination) {
                Ok(()) => true,
                Err(error) => {
                    remove_created_parents(&created_parents);
                    if error.kind() == std::io::ErrorKind::AlreadyExists {
                        return Err(CloneError::DestinationExists);
                    }
                    return Err(CloneError::Other(sanitize_clone_error(&error.to_string())));
                }
            }
        };

        let expected_parent = destination.parent().and_then(|parent| fs::canonicalize(parent).ok());
        let expected_name = destination.file_name().map(std::ffi::OsStr::to_os_string);
        Ok(Self {
            destination: destination.to_path_buf(),
            created_by_job,
            created_parents,
            expected_parent,
            expected_name,
        })
    }

    pub(crate) fn cleanup_if_created(&self) {
        if !self.created_by_job {
            return;
        }
        self.remove_destination_if_unchanged();
        remove_created_parents(&self.created_parents);
    }

    fn remove_destination_if_unchanged(&self) {
        let Ok(meta) = fs::symlink_metadata(&self.destination) else {
            return;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return;
        }
        let current_name = self.destination.file_name().map(std::ffi::OsStr::to_os_string);
        let current_parent = self
            .destination
            .parent()
            .and_then(|parent| fs::canonicalize(parent).ok());
        if current_name == self.expected_name
            && current_parent == self.expected_parent
            && self.expected_parent.is_some()
        {
            let _ = fs::remove_dir_all(&self.destination);
        }
    }
}

/// Makes each missing parent folder of `destination`, the topmost first. `create_dir` fails if a
/// folder exists, so a folder that another process made at the same time is not recorded as made
/// by this job.
fn create_missing_parents(destination: &Path) -> Result<Vec<PathBuf>, CloneError> {
    let Some(parent) = destination.parent() else {
        return Ok(Vec::new());
    };
    let missing = missing_parent_folders(parent).map_err(|error| CloneError::Other(error.to_string()))?;
    let mut created = Vec::with_capacity(missing.len());
    for folder in missing {
        match fs::create_dir(&folder) {
            Ok(()) => created.push(folder),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && folder.is_dir() => {}
            Err(error) => {
                remove_created_parents(&created);
                return Err(CloneError::Other(sanitize_clone_error(&error.to_string())));
            }
        }
    }
    Ok(created)
}

/// Removes parent folders that this job made, the deepest first. `remove_dir` removes only an
/// empty folder and not a link, so a folder that holds other files stays.
fn remove_created_parents(created_parents: &[PathBuf]) {
    for folder in created_parents.iter().rev() {
        if fs::remove_dir(folder).is_err() {
            return;
        }
    }
}

fn run_clone_worker(
    target: &CloneTarget,
    destination: &Path,
    options: &CloneJobOptions,
    cancel: &AtomicBool,
    tx: &mpsc::Sender<CloneEvent>,
    #[cfg(test)] wait_polls: &AtomicUsize,
) {
    if let Err(error) = validate_destination_path(destination) {
        let _ = tx.send(CloneEvent::Failed(CloneError::Other(error.to_string())));
        return;
    }

    let guard = match CreatedDestinationGuard::capture(destination) {
        Ok(guard) => guard,
        Err(error) => {
            let _ = tx.send(CloneEvent::Failed(error));
            return;
        }
    };

    if cancel.load(Ordering::Relaxed) {
        guard.cleanup_if_created();
        let _ = tx.send(CloneEvent::Failed(CloneError::Cancelled));
        return;
    }

    let mut command = match build_clone_command(target, destination, options) {
        Ok(command) => command,
        Err(error) => {
            guard.cleanup_if_created();
            let _ = tx.send(CloneEvent::Failed(error));
            return;
        }
    };

    let git = options.git_program.clone().or_else(|| resolve_program("git"));
    configure_non_interactive_env(&mut command, git.as_deref(), cancel);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    configure_process_group(&mut command);

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            guard.cleanup_if_created();
            let _ = tx.send(CloneEvent::Failed(CloneError::Other(sanitize_clone_error(
                &error.to_string(),
            ))));
            return;
        }
    };

    let (line_tx, line_rx) = mpsc::channel();
    let stderr_handle = child.stderr.take().map(|stderr| spawn_stderr_reader(stderr, line_tx));
    let exit_status = wait_for_clone_child(
        &mut child,
        &line_rx,
        options.stall_timeout,
        cancel,
        tx,
        #[cfg(test)]
        wait_polls,
    );

    let stderr_tail = join_stderr_reader(stderr_handle);
    while let Ok(line) = line_rx.try_recv() {
        if let Some(progress) = parse_progress_line(&line) {
            let _ = tx.send(CloneEvent::Progress(progress));
        }
    }

    if cancel.load(Ordering::Relaxed) {
        guard.cleanup_if_created();
        let _ = tx.send(CloneEvent::Failed(CloneError::Cancelled));
        return;
    }

    match exit_status {
        Some(Ok(status)) if status.success() => {
            let _ = tx.send(CloneEvent::Done(destination.to_path_buf()));
        }
        Some(Ok(_)) => {
            guard.cleanup_if_created();
            let _ = tx.send(CloneEvent::Failed(classify_clone_error(&stderr_tail)));
        }
        Some(Err(error)) => {
            guard.cleanup_if_created();
            let _ = tx.send(CloneEvent::Failed(CloneError::Other(sanitize_clone_error(
                &error.to_string(),
            ))));
        }
        None => {
            guard.cleanup_if_created();
            let _ = tx.send(CloneEvent::Failed(CloneError::Cancelled));
        }
    }
}

fn wait_for_clone_child(
    child: &mut Child,
    line_rx: &mpsc::Receiver<String>,
    stall_timeout: Duration,
    cancel: &AtomicBool,
    tx: &mpsc::Sender<CloneEvent>,
    #[cfg(test)] wait_polls: &AtomicUsize,
) -> Option<std::io::Result<ExitStatus>> {
    let mut last_activity = Instant::now();
    let mut stalled_reported = false;
    let mut stderr_open = true;

    loop {
        #[cfg(test)]
        wait_polls.fetch_add(1, Ordering::Relaxed);

        if cancel.load(Ordering::Relaxed) {
            kill_child_process_group(child);
            return None;
        }

        if stderr_open {
            match line_rx.recv_timeout(POLL_INTERVAL) {
                Ok(line) => {
                    last_activity = Instant::now();
                    stalled_reported = false;
                    if let Some(progress) = parse_progress_line(&line) {
                        let _ = tx.send(CloneEvent::Progress(progress));
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    maybe_report_stalled(&mut stalled_reported, last_activity, stall_timeout, tx);
                }
                Err(RecvTimeoutError::Disconnected) => {
                    stderr_open = false;
                    if let Some(result) = poll_child_exit(child) {
                        return Some(result);
                    }
                    thread::sleep(POLL_INTERVAL);
                    continue;
                }
            }
        } else {
            maybe_report_stalled(&mut stalled_reported, last_activity, stall_timeout, tx);
            thread::sleep(POLL_INTERVAL);
        }

        if let Some(result) = poll_child_exit(child) {
            return Some(result);
        }
    }
}

fn maybe_report_stalled(
    stalled_reported: &mut bool,
    last_activity: Instant,
    stall_timeout: Duration,
    tx: &mpsc::Sender<CloneEvent>,
) {
    if !*stalled_reported && last_activity.elapsed() >= stall_timeout {
        *stalled_reported = true;
        let _ = tx.send(CloneEvent::Stalled);
    }
}

fn poll_child_exit(child: &mut Child) -> Option<std::io::Result<ExitStatus>> {
    match child.try_wait() {
        Ok(Some(status)) => Some(Ok(status)),
        Ok(None) => None,
        Err(error) => {
            kill_child_process_group(child);
            Some(Err(error))
        }
    }
}

fn build_clone_command(
    target: &CloneTarget,
    destination: &Path,
    options: &CloneJobOptions,
) -> Result<Command, CloneError> {
    match target {
        CloneTarget::Remote(source) => {
            if options.use_gh_for_github
                && source.host == DEFAULT_GITHUB_HOST
                && let Some(gh) = options.gh_program.clone().or_else(|| resolve_program("gh"))
            {
                let mut command = Command::new(gh);
                command
                    .args(["repo", "clone"])
                    .arg(source.owner_repo())
                    .arg(destination)
                    .args(["--", "--progress"]);
                return Ok(command);
            }

            let git = options
                .git_program
                .clone()
                .or_else(|| resolve_program("git"))
                .ok_or_else(|| CloneError::Other("git is not installed".to_owned()))?;
            let mut command = Command::new(git);
            command
                .args(["clone", "--progress", "--"])
                .arg(source.url.as_str())
                .arg(destination);
            Ok(command)
        }
        #[cfg(test)]
        CloneTarget::LocalPathForTest(local_repo) => {
            let git = options
                .git_program
                .clone()
                .or_else(|| resolve_program("git"))
                .ok_or_else(|| CloneError::Other("git is not installed".to_owned()))?;
            let mut command = Command::new(git);
            command
                .args(["clone", "--progress", "--"])
                .arg(local_repo)
                .arg(destination);
            Ok(command)
        }
    }
}

fn spawn_stderr_reader(mut stderr: ChildStderr, line_tx: mpsc::Sender<String>) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut tail = Vec::new();
        let mut pending = Vec::new();
        let mut buf = [0_u8; STDERR_READ_CHUNK];
        loop {
            match stderr.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    append_bounded_tail(&mut tail, &buf[..n], MAX_STDERR_TAIL_BYTES);
                    for &byte in &buf[..n] {
                        if byte == b'\r' || byte == b'\n' {
                            if !pending.is_empty() {
                                let line = String::from_utf8_lossy(&pending).into_owned();
                                let _ = line_tx.send(line);
                                pending.clear();
                            }
                        } else if pending.len() < 1024 {
                            pending.push(byte);
                        }
                    }
                }
            }
        }
        if !pending.is_empty() {
            let line = String::from_utf8_lossy(&pending).into_owned();
            let _ = line_tx.send(line);
        }
        String::from_utf8_lossy(&tail).into_owned()
    })
}

fn append_bounded_tail(tail: &mut Vec<u8>, chunk: &[u8], limit: usize) {
    if chunk.len() >= limit {
        tail.clear();
        tail.extend_from_slice(&chunk[chunk.len() - limit..]);
        return;
    }
    let overflow = tail.len().saturating_add(chunk.len()).saturating_sub(limit);
    if overflow > 0 {
        tail.drain(..overflow);
    }
    tail.extend_from_slice(chunk);
}

fn join_stderr_reader(handle: Option<thread::JoinHandle<String>>) -> String {
    handle
        .and_then(|thread_handle| thread_handle.join().ok())
        .unwrap_or_default()
}

#[cfg(test)]
impl CloneJob {
    /// Test-only constructor that clones a local bare repository path without
    /// loosening the public [`CloneSource`] rules.
    #[must_use]
    pub(crate) fn start_local_for_test(local_repo: PathBuf, destination: PathBuf, options: CloneJobOptions) -> Self {
        Self::spawn_target(CloneTarget::LocalPathForTest(local_repo), destination, options)
    }

    pub(crate) fn wait_poll_count(&self) -> usize {
        self.wait_polls.load(Ordering::Relaxed)
    }
}
