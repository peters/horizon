//! GitHub repository status and listing through the user's `gh` CLI.
//!
//! Horizon reads, stores, and logs no token and makes no HTTP request itself.
//! All `gh` invocations run on a worker thread with separate arguments, a time
//! limit per call, an output cap, and process-group termination on timeout or
//! drop. Filtering runs locally via [`match_repos`] so typing starts no
//! process.

use std::cmp::Ordering as CmpOrdering;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, TryRecvError};
use std::thread;
use std::time::Duration;

use serde::Deserialize;

use super::child::{BoundedOutput, BoundedRunError, resolve_program, run_bounded_command, sanitize_untrusted_text};
use super::source::{CloneSource, CloneTransport, DEFAULT_GITHUB_HOST};

/// Default timeout for each `gh` probe or API page call.
pub const DEFAULT_GH_TIMEOUT: Duration = Duration::from_secs(10);

/// Default stdout cap for one `gh api` page response (4 MiB).
pub const DEFAULT_GH_MAX_OUTPUT_BYTES: usize = 4 * 1024 * 1024;

/// Default page size requested from `user/repos`.
pub const DEFAULT_GH_PAGE_SIZE: usize = 100;

/// Maximum number of `user/repos` pages requested by one listing.
pub const DEFAULT_GH_MAX_PAGES: usize = 3;

/// Maximum number of repository rows kept across all pages.
pub const DEFAULT_GH_MAX_REPOS: usize = DEFAULT_GH_PAGE_SIZE * DEFAULT_GH_MAX_PAGES;

/// Default stderr cap for `gh` diagnostics (64 KiB).
const MAX_GH_STDERR_BYTES: usize = 64 * 1024;

const MAX_DESCRIPTION_CHARS: usize = 240;
const MAX_TIMESTAMP_CHARS: usize = 64;
const MAX_REASON_CHARS: usize = 200;
const PROTOCOL_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const PROTOCOL_PROBE_MAX_BYTES: usize = 4096;

/// Authentication status of the local `gh` program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GhStatus {
    NotInstalled,
    NotSignedIn,
    Ready,
    /// Status could not be determined (for example network outage or timeout);
    /// never treated as signed out.
    Unknown(String),
}

/// One validated GitHub repository row returned by `gh api user/repos`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GhRepo {
    pub source: CloneSource,
    pub description: Option<String>,
    pub is_private: bool,
    pub pushed_at: Option<String>,
    pub updated_at: Option<String>,
    pub size_kb: Option<u64>,
    pub archived: bool,
    pub fork: bool,
}

impl GhRepo {
    /// Returns the most recent activity timestamp (`pushed_at`, falling back
    /// to `updated_at`).
    #[must_use]
    pub fn last_activity(&self) -> Option<&str> {
        self.pushed_at.as_deref().or(self.updated_at.as_deref())
    }
}

/// Errors returned by a `gh` repository listing.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum GhError {
    #[error("gh is not installed")]
    NotInstalled,
    #[error("gh is not signed in")]
    NotSignedIn,
    #[error("gh command timed out")]
    TimedOut,
    #[error("gh output exceeded size limit")]
    OutputTooLarge,
    #[error("gh returned invalid JSON")]
    InvalidJson,
    #[error("gh listing was cancelled")]
    Cancelled,
    #[error("gh command failed: {0}")]
    CommandFailed(String),
}

/// Result delivered by a `gh` repository listing.
pub type GhListResult = Result<Vec<GhRepo>, GhError>;

/// Handle to a running `gh` call on a worker thread.
///
/// Dropping this handle cancels the call and kills the active child process
/// group in the background without blocking the caller.
pub struct GhCall<T> {
    rx: mpsc::Receiver<Result<T, GhError>>,
    cancel: Arc<AtomicBool>,
}

/// Handle to a running `gh` repository listing on a worker thread.
pub type RepoList = GhCall<Vec<GhRepo>>;

impl<T> GhCall<T> {
    #[cfg(test)]
    pub(crate) fn from_channel(rx: mpsc::Receiver<Result<T, GhError>>, cancel: Arc<AtomicBool>) -> Self {
        Self { rx, cancel }
    }

    /// Non-blocking poll suitable for the UI thread.
    ///
    /// # Errors
    ///
    /// Propagates [`TryRecvError`] from the underlying channel.
    pub fn try_recv(&self) -> Result<Result<T, GhError>, TryRecvError> {
        self.rx.try_recv()
    }

    /// Blocks until the call completes (for worker threads and tests).
    ///
    /// # Errors
    ///
    /// Returns [`mpsc::RecvError`] if the worker thread disconnects.
    pub fn recv(&self) -> Result<Result<T, GhError>, mpsc::RecvError> {
        self.rx.recv()
    }

    /// Blocks up to `timeout` for the result.
    ///
    /// # Errors
    ///
    /// Propagates [`RecvTimeoutError`] from the underlying channel.
    pub fn recv_timeout(&self, timeout: Duration) -> Result<Result<T, GhError>, RecvTimeoutError> {
        self.rx.recv_timeout(timeout)
    }
}

impl<T> Drop for GhCall<T> {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// Configuration for running `gh` commands.
///
/// The `program` path is a field so tests can inject a fake script without
/// touching the network or a real `gh` installation.
#[derive(Clone, Debug)]
pub struct GhClient {
    program: PathBuf,
    timeout: Duration,
    max_output_bytes: usize,
    max_repos: usize,
    page_size: usize,
    max_pages: usize,
}

impl GhClient {
    /// Resolves `gh` on `PATH`. Run on a worker thread.
    #[must_use]
    pub fn resolve() -> Option<Self> {
        resolve_program("gh").map(Self::with_program)
    }

    /// Creates a client that invokes `program` directly.
    #[must_use]
    pub const fn with_program(program: PathBuf) -> Self {
        Self {
            program,
            timeout: DEFAULT_GH_TIMEOUT,
            max_output_bytes: DEFAULT_GH_MAX_OUTPUT_BYTES,
            max_repos: DEFAULT_GH_MAX_REPOS,
            page_size: DEFAULT_GH_PAGE_SIZE,
            max_pages: DEFAULT_GH_MAX_PAGES,
        }
    }

    /// Overrides the per-command timeout.
    #[must_use]
    pub const fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Overrides the per-page stdout byte cap.
    #[must_use]
    pub const fn with_max_output_bytes(mut self, max_output_bytes: usize) -> Self {
        self.max_output_bytes = max_output_bytes;
        self
    }

    /// Overrides the maximum number of repositories returned across all pages.
    #[must_use]
    pub const fn with_max_repos(mut self, max_repos: usize) -> Self {
        self.max_repos = max_repos;
        self
    }

    /// Overrides the per-page item count (clamped to `1..=100`).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_page_size(mut self, page_size: usize) -> Self {
        self.page_size = page_size.clamp(1, DEFAULT_GH_PAGE_SIZE);
        self
    }

    /// Returns the resolved executable path.
    #[must_use]
    pub fn program(&self) -> &PathBuf {
        &self.program
    }

    /// Probes whether `gh` is signed in on `github.com`. Run on a worker
    /// thread.
    #[must_use]
    pub fn probe_status(&self) -> GhStatus {
        let cancel = AtomicBool::new(false);
        let mut command = Command::new(&self.program);
        command.args(["auth", "status", "--hostname", DEFAULT_GITHUB_HOST]);
        match run_bounded_command(
            &mut command,
            self.timeout,
            MAX_GH_STDERR_BYTES,
            MAX_GH_STDERR_BYTES,
            &cancel,
        ) {
            Ok(output) if output.status.success() => GhStatus::Ready,
            Ok(output) => classify_auth_failure(&output.stdout, &output.stderr),
            Err(BoundedRunError::NotFound) => GhStatus::NotInstalled,
            Err(BoundedRunError::TimedOut) => GhStatus::Unknown("gh auth status timed out".to_owned()),
            Err(BoundedRunError::OutputTooLarge) => {
                GhStatus::Unknown("gh auth status output exceeded limit".to_owned())
            }
            Err(BoundedRunError::Cancelled) => GhStatus::Unknown("gh auth status was cancelled".to_owned()),
            Err(BoundedRunError::SpawnFailed(reason)) => {
                GhStatus::Unknown(sanitize_untrusted_text(&reason, MAX_REASON_CHARS))
            }
        }
    }

    /// Spawns a background probe for [`GhStatus`].
    #[must_use]
    pub fn spawn_status(client: Option<Self>) -> mpsc::Receiver<GhStatus> {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let status = match client {
                Some(client) => client.probe_status(),
                None => Self::resolve().map_or(GhStatus::NotInstalled, |resolved| resolved.probe_status()),
            };
            let _ = tx.send(status);
        });
        rx
    }

    /// Reads `gh config get git_protocol`, defaulting to HTTPS on any error or
    /// unexpected value. Run on a worker thread.
    #[must_use]
    pub fn detect_git_protocol(&self, cancel: &AtomicBool) -> CloneTransport {
        let mut command = Command::new(&self.program);
        command.args(["config", "get", "git_protocol"]);
        let timeout = self.timeout.min(PROTOCOL_PROBE_TIMEOUT);
        match run_bounded_command(
            &mut command,
            timeout,
            PROTOCOL_PROBE_MAX_BYTES,
            PROTOCOL_PROBE_MAX_BYTES,
            cancel,
        ) {
            Ok(output) if output.status.success() => {
                let value = String::from_utf8_lossy(&output.stdout);
                if value.trim().eq_ignore_ascii_case("ssh") {
                    CloneTransport::Ssh
                } else {
                    CloneTransport::Https
                }
            }
            Ok(_) | Err(_) => CloneTransport::Https,
        }
    }

    /// Runs `gh` with `args` and returns its output, also when it exits with a
    /// failure. Run on a worker thread.
    pub(crate) fn run(&self, args: &[&str], cancel: &AtomicBool) -> Result<BoundedOutput, GhError> {
        let mut command = Command::new(&self.program);
        command.args(args);
        run_bounded_command(
            &mut command,
            self.timeout,
            self.max_output_bytes,
            MAX_GH_STDERR_BYTES,
            cancel,
        )
        .map_err(|error| match error {
            BoundedRunError::NotFound => GhError::NotInstalled,
            BoundedRunError::TimedOut => GhError::TimedOut,
            BoundedRunError::OutputTooLarge => GhError::OutputTooLarge,
            BoundedRunError::Cancelled => GhError::Cancelled,
            BoundedRunError::SpawnFailed(reason) => {
                GhError::CommandFailed(sanitize_untrusted_text(&reason, MAX_REASON_CHARS))
            }
        })
    }

    /// Spawns a repository listing on a worker thread.
    #[must_use]
    pub fn spawn_list(&self) -> RepoList {
        spawn_repo_list_with_client(self.clone())
    }
}

/// Runs `call` on a worker thread with `client`, or with the `gh` on `PATH`.
pub(crate) fn spawn_gh_call<T: Send + 'static>(
    client: Option<GhClient>,
    call: impl FnOnce(&GhClient, &AtomicBool) -> Result<T, GhError> + Send + 'static,
) -> GhCall<T> {
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let worker_cancel = Arc::clone(&cancel);
    thread::spawn(move || {
        let result = client
            .or_else(GhClient::resolve)
            .ok_or(GhError::NotInstalled)
            .and_then(|client| call(&client, &worker_cancel));
        let _ = tx.send(result);
    });
    GhCall { rx, cancel }
}

/// Spawns a repository listing using the `gh` executable on `PATH`.
#[must_use]
pub fn spawn_repo_list() -> RepoList {
    spawn_gh_call(None, run_repo_list)
}

/// Spawns a repository listing using an explicit [`GhClient`].
#[must_use]
pub fn spawn_repo_list_with_client(client: GhClient) -> RepoList {
    spawn_gh_call(Some(client), run_repo_list)
}

/// Filters and ranks listed GitHub repositories locally without starting any
/// process.
///
/// Every whitespace-separated word in `query` must appear (case-insensitively)
/// in the repository name, owner, or description. Repositories that match in
/// their name rank ahead of owner-only or description-only matches; ties break
/// by most recent push timestamp, then by `owner/repo`.
#[must_use]
pub fn match_repos<'a>(query: &str, repos: &'a [GhRepo]) -> Vec<&'a GhRepo> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();

    let mut ranked: Vec<(u8, &'a GhRepo)> = repos
        .iter()
        .filter_map(|repo| {
            if words.is_empty() {
                return Some((0, repo));
            }
            let repo_name = repo.source.repo.to_lowercase();
            let owner_name = repo.source.owner.to_lowercase();
            let description = repo.description.as_deref().unwrap_or("").to_lowercase();

            let all_match = words
                .iter()
                .all(|word| repo_name.contains(word) || owner_name.contains(word) || description.contains(word));
            if !all_match {
                return None;
            }

            let all_in_name = words.iter().all(|word| repo_name.contains(word));
            let any_in_name = all_in_name || words.iter().any(|word| repo_name.contains(word));
            let name_rank = if all_in_name {
                0
            } else if any_in_name {
                1
            } else {
                2
            };
            Some((name_rank, repo))
        })
        .collect();

    ranked.sort_by(|(rank_a, repo_a), (rank_b, repo_b)| {
        rank_a
            .cmp(rank_b)
            .then_with(|| compare_activity_desc(repo_a.last_activity(), repo_b.last_activity()))
            .then_with(|| repo_a.source.owner.cmp(&repo_b.source.owner))
            .then_with(|| repo_a.source.repo.cmp(&repo_b.source.repo))
    });

    ranked.into_iter().map(|(_, repo)| repo).collect()
}

fn compare_activity_desc(a: Option<&str>, b: Option<&str>) -> CmpOrdering {
    match (a, b) {
        (Some(ts_a), Some(ts_b)) => ts_b.cmp(ts_a),
        (Some(_), None) => CmpOrdering::Less,
        (None, Some(_)) => CmpOrdering::Greater,
        (None, None) => CmpOrdering::Equal,
    }
}

fn run_repo_list(client: &GhClient, cancel: &AtomicBool) -> GhListResult {
    let mut repos = Vec::new();
    let mut protocol: Option<CloneTransport> = None;
    let per_page_arg = format!("per_page={}", client.page_size);

    for page in 1..=client.max_pages {
        if cancel.load(Ordering::Relaxed) {
            return Err(GhError::Cancelled);
        }
        if repos.len() >= client.max_repos {
            break;
        }

        let page_arg = format!("page={page}");
        let output = client.run(
            &[
                "api",
                "--method",
                "GET",
                "user/repos",
                "-f",
                &per_page_arg,
                "-f",
                "sort=pushed",
                "-f",
                "affiliation=owner,collaborator,organization_member",
                "-f",
                &page_arg,
            ],
            cancel,
        )?;
        if !output.status.success() {
            return Err(classify_call_failure(&output));
        }

        let transport = *protocol.get_or_insert_with(|| client.detect_git_protocol(cancel));
        let rows: Vec<RawApiRepoRow> = serde_json::from_slice(&output.stdout).map_err(|_| GhError::InvalidJson)?;
        let raw_count = rows.len();

        for row in rows {
            if repos.len() >= client.max_repos {
                break;
            }
            if let Some(repo) = validate_repo_row(row, transport) {
                repos.push(repo);
            }
        }

        if raw_count < client.page_size {
            break;
        }
    }

    Ok(repos)
}

#[derive(Deserialize)]
struct RawApiRepoRow {
    full_name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    private: bool,
    #[serde(default)]
    pushed_at: Option<String>,
    #[serde(default)]
    updated_at: Option<String>,
    #[serde(default)]
    size: Option<u64>,
    #[serde(default)]
    archived: bool,
    #[serde(default)]
    fork: bool,
}

fn validate_repo_row(row: RawApiRepoRow, protocol: CloneTransport) -> Option<GhRepo> {
    // Pass `owner/repo` through the same strict rules as source parsing and
    // rebuild the URL from validated parts instead of trusting any JSON URL.
    if row.full_name.contains(':')
        || row.full_name.contains('@')
        || row.full_name.chars().any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return None;
    }
    let (owner, repo) = row.full_name.split_once('/')?;
    if repo.contains('/') {
        return None;
    }
    let source = CloneSource::from_parts(DEFAULT_GITHUB_HOST, owner, repo, protocol)?;
    let description = row
        .description
        .map(|text| sanitize_untrusted_text(&text, MAX_DESCRIPTION_CHARS))
        .filter(|text| !text.is_empty());
    let pushed_at = row
        .pushed_at
        .map(|text| sanitize_untrusted_text(&text, MAX_TIMESTAMP_CHARS))
        .filter(|text| !text.is_empty());
    let updated_at = row
        .updated_at
        .map(|text| sanitize_untrusted_text(&text, MAX_TIMESTAMP_CHARS))
        .filter(|text| !text.is_empty());
    Some(GhRepo {
        source,
        description,
        is_private: row.private,
        pushed_at,
        updated_at,
        size_kb: row.size,
        archived: row.archived,
        fork: row.fork,
    })
}

/// Classifies a `gh api` call that exited with a failure.
pub(crate) fn classify_call_failure(output: &BoundedOutput) -> GhError {
    let combined = combined_output_text(&output.stdout, &output.stderr);
    if is_not_signed_in_message(&combined) && !is_network_error_message(&combined) {
        return GhError::NotSignedIn;
    }
    GhError::CommandFailed(sanitize_untrusted_text(&combined, MAX_REASON_CHARS))
}

fn classify_auth_failure(stdout: &[u8], stderr: &[u8]) -> GhStatus {
    let combined = combined_output_text(stdout, stderr);
    if is_network_error_message(&combined) {
        return GhStatus::Unknown(sanitize_untrusted_text(&combined, MAX_REASON_CHARS));
    }
    if is_not_signed_in_message(&combined) {
        return GhStatus::NotSignedIn;
    }
    let reason = sanitize_untrusted_text(&combined, MAX_REASON_CHARS);
    if reason.is_empty() {
        GhStatus::Unknown("gh auth status failed".to_owned())
    } else {
        GhStatus::Unknown(reason)
    }
}

fn combined_output_text(stdout: &[u8], stderr: &[u8]) -> String {
    let stderr_text = String::from_utf8_lossy(stderr);
    let stdout_text = String::from_utf8_lossy(stdout);
    match (stderr_text.trim().is_empty(), stdout_text.trim().is_empty()) {
        (false, true) => stderr_text.into_owned(),
        (true, false) => stdout_text.into_owned(),
        (false, false) => format!("{} {}", stderr_text.trim(), stdout_text.trim()),
        (true, true) => String::new(),
    }
}

fn is_not_signed_in_message(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "not logged into",
        "not logged in",
        "gh auth login",
        "no oauth token",
        "authentication required",
        "try authenticating with",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn is_network_error_message(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "could not resolve",
        "no such host",
        "connection refused",
        "connection reset",
        "network is unreachable",
        "error connecting",
        "dial tcp",
        "i/o timeout",
        "timed out",
        "temporary failure",
        "tls handshake",
        "unexpected eof",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}
