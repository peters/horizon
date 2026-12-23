//! Off-UI-thread, off-publisher-loop repository search, probe, and clone
//! manager for a home node (`repo-clone-v1`).

mod dest_key;
mod mapping;
#[cfg(test)]
mod start_tests;
#[cfg(test)]
pub(super) mod tests;

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    MAX_REPO_SEARCH_RESULTS, RepoCloneCancel, RepoCloneDestinationState, RepoCloneErrorKind, RepoCloneEvent,
    RepoCloneProbeOutcome, RepoCloneProbeReply, RepoCloneProbeRequest, RepoCloneRefusal, RepoCloneStart,
    RepoSearchReply, RepoSearchRequest, RepoSearchStatus, repo_clone_probe_error_reply, repo_clone_refused_event,
    repo_search_error_reply, validate_folder_abs_path, validate_sync_id,
};

use self::dest_key::{has_parent_dir, lexical_dest_key, resolved_dest_key};
use self::mapping::{
    build_search_row, cancelled_event, done_event, failed_event, map_clone_error, map_destination_state, map_gh_error,
    progress_event, started_event,
};
use crate::dir_search::{Checkout, CheckoutSearch, CheckoutSearchEvent, spawn_checkout_search_in};
use crate::repo_clone::flow::suggested_clone_root;
use crate::repo_clone::{
    CloneEvent, CloneJob, CloneJobOptions, CloneProgress, CloneSource, DEFAULT_STALL_TIMEOUT, DestinationError,
    DestinationState, GhClient, GhRepo, RepoList, check_destination, clone_root_from_destination,
    default_clone_destination, match_repos, parse_clone_source_with_shorthand, spawn_repo_list,
};

/// Repository list cache lifetime before a search triggers a background refresh.
pub const DEFAULT_REPO_LIST_TTL: Duration = Duration::from_mins(5);
/// Short cooldown after a failed `gh` list so follow-up polls see the failure status.
const FAILED_REPO_LIST_COOLDOWN: Duration = Duration::from_secs(15);
/// Local checkout index refresh interval.
const CHECKOUT_INDEX_TTL: Duration = Duration::from_secs(60);
/// Maximum time allowed for one off-thread destination probe or pre-start check.
pub const DEFAULT_REPO_CLONE_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
/// Maximum number of concurrent destination probes on a home.
const MAX_INFLIGHT_PROBES: usize = 8;
/// Maximum number of concurrent clones running on one home.
pub const MAX_ACTIVE_CLONES: usize = 2;
/// Minimum interval between `PROGRESS` events per clone (at most 4/s).
pub const PROGRESS_MIN_INTERVAL: Duration = Duration::from_millis(250);
/// Maximum time to wait for the home UI/headless loop to create a workspace after `Done`.
pub const DEFAULT_WORKSPACE_CREATE_TIMEOUT: Duration = Duration::from_secs(5);
/// Maximum time to wait for running clones to cancel and clean up on home stop.
pub const DEFAULT_CLONE_SHUTDOWN_WAIT: Duration = Duration::from_secs(2);

const MAX_CLONE_WORKSPACE_REQUESTS: usize = 16;
const MAX_CLONE_WORKSPACE_RESULTS: usize = 32;

/// Request from the home clone service to create a workspace for a finished clone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncRepoCloneWorkspaceRequest {
    pub request_id: u64,
    pub workspace_name: String,
    pub color_idx: u32,
    pub cwd: String,
}

/// Bounded bridge between the publisher thread and the home UI/headless loop for
/// creating workspaces when repository clones finish.
#[derive(Default)]
pub(crate) struct CloneWorkspaceQueue {
    requests: Mutex<VecDeque<SyncRepoCloneWorkspaceRequest>>,
    results: Mutex<VecDeque<(u64, Option<String>)>>,
}

impl CloneWorkspaceQueue {
    pub(crate) fn push_request(&self, req: SyncRepoCloneWorkspaceRequest) -> bool {
        let mut queue = self.requests.lock().unwrap_or_else(PoisonError::into_inner);
        if queue.len() >= MAX_CLONE_WORKSPACE_REQUESTS {
            return false;
        }
        queue.push_back(req);
        true
    }

    pub(crate) fn take_requests(&self) -> Vec<SyncRepoCloneWorkspaceRequest> {
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain(..)
            .collect()
    }

    pub(crate) fn complete(&self, request_id: u64, workspace_id: Option<&str>) -> bool {
        if request_id == 0 {
            return false;
        }
        let valid_id = workspace_id
            .filter(|id| !id.is_empty() && validate_sync_id(id, "workspace_id").is_ok())
            .map(str::to_owned);
        let mut results = self.results.lock().unwrap_or_else(PoisonError::into_inner);
        if results.len() >= MAX_CLONE_WORKSPACE_RESULTS {
            results.pop_front();
        }
        results.push_back((request_id, valid_id));
        true
    }

    pub(crate) fn take_results(&self) -> Vec<(u64, Option<String>)> {
        self.results
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain(..)
            .collect()
    }

    pub(crate) fn has_results(&self) -> bool {
        !self.results.lock().unwrap_or_else(PoisonError::into_inner).is_empty()
    }
}

/// Optional overrides for [`RepoCloneNodeService`], used by tests and custom home roots.
#[derive(Clone, Debug, Default)]
pub struct RepoCloneNodeConfig {
    /// Home folder root used for checkout indexing and destination suggestions.
    pub home_dir: Option<PathBuf>,
    /// Explicit `gh` executable path (resolves on `PATH` when `None`).
    pub gh_program: Option<PathBuf>,
    /// Explicit `git` executable path (resolves on `PATH` when `None`).
    pub git_program: Option<PathBuf>,
    /// Clone inactivity window before emitting a stalled progress update.
    pub stall_timeout: Option<Duration>,
    /// Cache TTL for the `gh` repository list (defaults to 5 minutes).
    pub repo_list_ttl: Option<Duration>,
    /// Timeout waiting for workspace creation on `DONE` (defaults to 5 seconds).
    pub workspace_create_timeout: Option<Duration>,
    /// Skip background checkout indexing (leaves `local_path` empty).
    pub disable_checkout_scan: bool,
}

struct ActiveWorkerGuard(Arc<AtomicUsize>);

impl Drop for ActiveWorkerGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

enum RepoListState {
    Idle,
    Loading(RepoList),
    Loaded {
        repos: Vec<GhRepo>,
        fetched_at: Instant,
    },
    Failed {
        status: RepoSearchStatus,
        failed_at: Instant,
    },
}

struct PendingProbe {
    node_id: String,
    request_id: u64,
    deadline: Instant,
    /// The reply and, for a checked destination, its key resolved against the disk.
    rx: Receiver<(RepoCloneProbeReply, Option<PathBuf>)>,
}

struct ActiveClone {
    node_id: String,
    destination: PathBuf,
    destination_str: String,
    dest_key: PathBuf,
    /// The destination resolved against the disk; set when the clone starts.
    resolved_key: Option<PathBuf>,
    workspace_name: String,
    color_idx: u32,
    stage: ActiveCloneStage,
}

enum ActiveCloneStage {
    CheckingDestination {
        source: CloneSource,
        rx: Receiver<(Result<DestinationState, DestinationError>, PathBuf)>,
        deadline: Instant,
    },
    Running {
        job: CloneJob,
        last_progress_sent: Option<Instant>,
        latest_progress: Option<CloneProgress>,
        pending_progress: Option<(Option<CloneProgress>, bool)>,
    },
    AwaitingWorkspace {
        deadline: Instant,
    },
}

/// Replies, events, and workspace creation requests produced by one poll pass.
#[derive(Default)]
pub(crate) struct RepoClonePollOutput {
    pub(crate) probe_replies: Vec<RepoCloneProbeReply>,
    pub(crate) events: Vec<RepoCloneEvent>,
    pub(crate) workspace_requests: Vec<SyncRepoCloneWorkspaceRequest>,
}

/// Home-side service handling `repo-clone-v1` search, probe, start, cancel, and shutdown.
pub(crate) struct RepoCloneNodeService {
    home_dir: Option<PathBuf>,
    gh_program: Option<PathBuf>,
    git_program: Option<PathBuf>,
    stall_timeout: Duration,
    repo_list_ttl: Duration,
    workspace_create_timeout: Duration,
    disable_checkout_scan: bool,
    repo_list: RepoListState,
    checkout_search: Option<CheckoutSearch>,
    checkouts: Vec<Checkout>,
    checkouts_fetched_at: Option<Instant>,
    last_clone_root: Option<PathBuf>,
    pending_probes: Vec<PendingProbe>,
    active_probe_workers: Arc<AtomicUsize>,
    active_clones: HashMap<u64, ActiveClone>,
}

impl Default for RepoCloneNodeService {
    fn default() -> Self {
        Self::new(RepoCloneNodeConfig {
            home_dir: crate::user_home_dir(),
            ..RepoCloneNodeConfig::default()
        })
    }
}

impl RepoCloneNodeService {
    pub(crate) fn new(config: RepoCloneNodeConfig) -> Self {
        Self {
            home_dir: config.home_dir.or_else(crate::user_home_dir),
            gh_program: config.gh_program,
            git_program: config.git_program,
            stall_timeout: config.stall_timeout.unwrap_or(DEFAULT_STALL_TIMEOUT),
            repo_list_ttl: config.repo_list_ttl.unwrap_or(DEFAULT_REPO_LIST_TTL),
            workspace_create_timeout: config
                .workspace_create_timeout
                .unwrap_or(DEFAULT_WORKSPACE_CREATE_TIMEOUT),
            disable_checkout_scan: config.disable_checkout_scan,
            repo_list: RepoListState::Idle,
            checkout_search: None,
            checkouts: Vec::new(),
            checkouts_fetched_at: None,
            last_clone_root: None,
            pending_probes: Vec::new(),
            active_probe_workers: Arc::new(AtomicUsize::new(0)),
            active_clones: HashMap::new(),
        }
    }

    /// Returns `true` when any background search, probe, or clone needs polling.
    pub(crate) fn has_active_work(&self) -> bool {
        matches!(self.repo_list, RepoListState::Loading(_))
            || self.checkout_search.is_some()
            || !self.pending_probes.is_empty()
            || !self.active_clones.is_empty()
    }

    /// Earliest instant when a throttled progress event or timeout becomes due.
    pub(crate) fn next_wake(&self, now: Instant) -> Option<Instant> {
        let mut earliest: Option<Instant> = None;
        for probe in &self.pending_probes {
            earliest = Some(earliest.map_or(probe.deadline, |prev| prev.min(probe.deadline)));
        }
        for active in self.active_clones.values() {
            let due = match &active.stage {
                ActiveCloneStage::CheckingDestination { deadline, .. }
                | ActiveCloneStage::AwaitingWorkspace { deadline } => Some(*deadline),
                ActiveCloneStage::Running {
                    last_progress_sent,
                    pending_progress: Some(_),
                    ..
                } => Some(last_progress_sent.map_or(now, |last| last + PROGRESS_MIN_INTERVAL)),
                ActiveCloneStage::Running {
                    pending_progress: None, ..
                } => None,
            };
            if let Some(due) = due {
                earliest = Some(earliest.map_or(due, |prev| prev.min(due)));
            }
        }
        earliest
    }

    /// Answers a [`RepoSearchRequest`] immediately without blocking the publisher loop.
    pub(crate) fn handle_search(&mut self, req: RepoSearchRequest, now: Instant) -> RepoSearchReply {
        self.poll_repo_list(now);
        self.ensure_checkouts_started(now);
        self.poll_checkouts(now);

        match &self.repo_list {
            RepoListState::Idle => {
                self.start_repo_list();
                repo_search_error_reply(req.node_id, req.request_id, RepoSearchStatus::Loading)
            }
            RepoListState::Loading(_) => {
                repo_search_error_reply(req.node_id, req.request_id, RepoSearchStatus::Loading)
            }
            RepoListState::Failed { status, failed_at } => {
                if now.saturating_duration_since(*failed_at) < FAILED_REPO_LIST_COOLDOWN {
                    repo_search_error_reply(req.node_id, req.request_id, *status)
                } else {
                    self.start_repo_list();
                    repo_search_error_reply(req.node_id, req.request_id, RepoSearchStatus::Loading)
                }
            }
            RepoListState::Loaded { repos, fetched_at } => {
                if now.saturating_duration_since(*fetched_at) >= self.repo_list_ttl {
                    self.start_repo_list();
                    return repo_search_error_reply(req.node_id, req.request_id, RepoSearchStatus::Loading);
                }
                let matched = match_repos(&req.query, repos);
                let truncated = matched.len() > MAX_REPO_SEARCH_RESULTS;
                let rows = matched
                    .into_iter()
                    .take(MAX_REPO_SEARCH_RESULTS)
                    .map(|repo| build_search_row(repo, &self.checkouts))
                    .collect();
                RepoSearchReply {
                    node_id: req.node_id,
                    request_id: req.request_id,
                    status: RepoSearchStatus::Ok as i32,
                    rows,
                    truncated,
                }
            }
        }
    }

    /// Submits a [`RepoCloneProbeRequest`] to a worker thread.
    /// Returns an immediate reply for invalid sources or when the probe limit is reached.
    pub(crate) fn submit_probe(&mut self, req: RepoCloneProbeRequest, now: Instant) -> Option<RepoCloneProbeReply> {
        self.ensure_checkouts_started(now);
        self.poll_checkouts(now);

        let Some(source) = parse_clone_source_with_shorthand(&req.source, true) else {
            return Some(repo_clone_probe_error_reply(
                req.node_id,
                req.request_id,
                RepoCloneProbeOutcome::InvalidSource,
            ));
        };

        if self.pending_probes.len() >= MAX_INFLIGHT_PROBES
            || self.active_probe_workers.load(Ordering::Acquire) >= MAX_INFLIGHT_PROBES
        {
            return Some(repo_clone_probe_error_reply(
                req.node_id,
                req.request_id,
                RepoCloneProbeOutcome::Unavailable,
            ));
        }

        let (tx, rx) = mpsc::sync_channel(1);
        let deadline = now + DEFAULT_REPO_CLONE_PROBE_TIMEOUT;
        let node_id = req.node_id.clone();
        let request_id = req.request_id;
        let home_dir = self.home_dir.clone();
        let last_clone_root = self.last_clone_root.clone();
        let checkouts = self.checkouts.clone();
        let requested_dest = req.destination;

        self.active_probe_workers.fetch_add(1, Ordering::AcqRel);
        let worker_counter = Arc::clone(&self.active_probe_workers);
        let spawned = std::thread::Builder::new()
            .name("horizon-repo-probe".into())
            .spawn(move || {
                let _guard = ActiveWorkerGuard(worker_counter);
                let (reply, dest_path) = run_probe_worker(
                    node_id,
                    request_id,
                    &source,
                    &requested_dest,
                    home_dir.as_deref(),
                    last_clone_root.as_deref(),
                    &checkouts,
                );
                let resolved = dest_path.as_deref().map(resolved_dest_key);
                let _ = tx.send((reply, resolved));
            });
        if spawned.is_err() {
            self.active_probe_workers.fetch_sub(1, Ordering::AcqRel);
            return Some(repo_clone_probe_error_reply(
                req.node_id,
                req.request_id,
                RepoCloneProbeOutcome::Unavailable,
            ));
        }
        self.pending_probes.push(PendingProbe {
            node_id: req.node_id,
            request_id: req.request_id,
            deadline,
            rx,
        });
        None
    }

    /// Validates and begins a [`RepoCloneStart`] request.
    /// Returns an immediate `REFUSED` event when rejected synchronously.
    pub(crate) fn handle_start(&mut self, req: RepoCloneStart, now: Instant) -> Option<RepoCloneEvent> {
        if self.active_clones.contains_key(&req.request_id) || self.active_clones.len() >= MAX_ACTIVE_CLONES {
            return Some(repo_clone_refused_event(
                req.node_id,
                req.request_id,
                RepoCloneRefusal::Busy,
                RepoCloneDestinationState::Unspecified,
                "",
            ));
        }

        let Some(source) = parse_clone_source_with_shorthand(&req.source, true) else {
            return Some(repo_clone_refused_event(
                req.node_id,
                req.request_id,
                RepoCloneRefusal::InvalidSource,
                RepoCloneDestinationState::Unspecified,
                "",
            ));
        };

        let destination = PathBuf::from(&req.destination);
        // A `..` part can name the folder of a running clone by another text, so it is refused.
        if has_parent_dir(&destination) {
            return Some(repo_clone_refused_event(
                req.node_id,
                req.request_id,
                RepoCloneRefusal::Destination,
                RepoCloneDestinationState::InvalidPath,
                req.destination,
            ));
        }
        let dest_key = lexical_dest_key(&destination);
        if self.active_clones.values().any(|active| active.dest_key == dest_key) {
            return Some(repo_clone_refused_event(
                req.node_id,
                req.request_id,
                RepoCloneRefusal::Busy,
                RepoCloneDestinationState::Unspecified,
                req.destination,
            ));
        }

        let (tx, rx) = mpsc::sync_channel(1);
        let check_path = destination.clone();
        let spawned = std::thread::Builder::new()
            .name("horizon-repo-start-check".into())
            .spawn(move || {
                let _ = tx.send((check_destination(&check_path), resolved_dest_key(&check_path)));
            });
        if spawned.is_err() {
            return Some(repo_clone_refused_event(
                req.node_id,
                req.request_id,
                RepoCloneRefusal::Unavailable,
                RepoCloneDestinationState::Unspecified,
                req.destination,
            ));
        }

        self.active_clones.insert(
            req.request_id,
            ActiveClone {
                node_id: req.node_id,
                destination,
                destination_str: req.destination,
                dest_key,
                resolved_key: None,
                workspace_name: req.workspace_name,
                color_idx: req.color_idx,
                stage: ActiveCloneStage::CheckingDestination {
                    source,
                    rx,
                    deadline: now + DEFAULT_REPO_CLONE_PROBE_TIMEOUT,
                },
            },
        );
        None
    }

    /// Cancels an active clone identified by `req.request_id`.
    /// Returns an immediate `CANCELLED` event only if the clone had not spawned `git` yet.
    pub(crate) fn handle_cancel(&mut self, req: &RepoCloneCancel) -> Option<RepoCloneEvent> {
        let active = self.active_clones.get(&req.request_id)?;
        match &active.stage {
            ActiveCloneStage::CheckingDestination { .. } => {
                let removed = self.active_clones.remove(&req.request_id)?;
                Some(cancelled_event(
                    &removed.node_id,
                    req.request_id,
                    &removed.destination_str,
                ))
            }
            ActiveCloneStage::Running { job, .. } => {
                job.cancel();
                None
            }
            ActiveCloneStage::AwaitingWorkspace { .. } => None,
        }
    }

    /// Completes workspace creation for a finished clone and returns its `DONE` event.
    pub(crate) fn complete_workspace(&mut self, request_id: u64, workspace_id: Option<&str>) -> Option<RepoCloneEvent> {
        let waiting = self
            .active_clones
            .get(&request_id)
            .is_some_and(|active| matches!(active.stage, ActiveCloneStage::AwaitingWorkspace { .. }));
        if !waiting {
            return None;
        }
        let active = self.active_clones.remove(&request_id)?;
        Some(done_event(
            &active.node_id,
            request_id,
            &active.destination_str,
            workspace_id,
        ))
    }

    /// Polls all off-thread workers (repo list, checkouts, probes, active clones) without blocking.
    pub(crate) fn poll(&mut self, now: Instant) -> RepoClonePollOutput {
        self.poll_repo_list(now);
        self.poll_checkouts(now);

        let mut out = RepoClonePollOutput::default();
        self.poll_probes(now, &mut out.probe_replies);
        self.poll_active_clones(now, &mut out);
        out
    }

    /// Cancels all running clones and waits up to `timeout` in parallel so no `git`
    /// process is left behind when the home stops or restarts.
    pub(crate) fn cancel_all_and_wait(&mut self, timeout: Duration) -> bool {
        self.repo_list = RepoListState::Idle;
        self.checkout_search = None;
        self.pending_probes.clear();

        let mut jobs = Vec::new();
        for (_, active) in self.active_clones.drain() {
            if let ActiveCloneStage::Running { job, .. } = active.stage {
                job.cancel();
                jobs.push(job);
            }
        }

        let deadline = Instant::now() + timeout;
        let mut all_finished = true;
        for mut job in jobs {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if !job.cancel_and_wait_for(remaining) {
                all_finished = false;
            }
        }
        all_finished
    }

    fn start_repo_list(&mut self) {
        let list = match &self.gh_program {
            Some(program) => GhClient::with_program(program.clone()).spawn_list(),
            None => spawn_repo_list(),
        };
        self.repo_list = RepoListState::Loading(list);
    }

    fn poll_repo_list(&mut self, now: Instant) {
        let RepoListState::Loading(list) = &self.repo_list else {
            return;
        };
        match list.try_recv() {
            Ok(Ok(repos)) => {
                self.repo_list = RepoListState::Loaded { repos, fetched_at: now };
            }
            Ok(Err(error)) => {
                self.repo_list = RepoListState::Failed {
                    status: map_gh_error(&error),
                    failed_at: now,
                };
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.repo_list = RepoListState::Failed {
                    status: RepoSearchStatus::GhFailed,
                    failed_at: now,
                };
            }
        }
    }

    fn ensure_checkouts_started(&mut self, now: Instant) {
        if self.disable_checkout_scan || self.checkout_search.is_some() {
            return;
        }
        let fresh = self
            .checkouts_fetched_at
            .is_some_and(|at| now.saturating_duration_since(at) < CHECKOUT_INDEX_TTL);
        if fresh {
            return;
        }
        if let Some(home_dir) = &self.home_dir {
            self.checkout_search = spawn_checkout_search_in(home_dir.clone());
        }
    }

    fn poll_checkouts(&mut self, now: Instant) {
        let mut finished = false;
        if let Some(search) = &self.checkout_search {
            loop {
                match search.try_recv() {
                    Ok(CheckoutSearchEvent::Batch(batch)) => {
                        self.checkouts.extend(batch);
                    }
                    Ok(CheckoutSearchEvent::Done(result)) => {
                        self.checkouts = result.checkouts;
                        self.checkouts_fetched_at = Some(now);
                        finished = true;
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        finished = true;
                        break;
                    }
                }
            }
        }
        if finished {
            self.checkout_search = None;
        }
    }

    fn poll_probes(&mut self, now: Instant, out: &mut Vec<RepoCloneProbeReply>) {
        let mut idx = 0;
        while idx < self.pending_probes.len() {
            let reply = match self.pending_probes[idx].rx.try_recv() {
                Ok((reply, resolved)) => Some(self.mark_running_clone_destination(reply, resolved.as_deref())),
                Err(TryRecvError::Disconnected) => {
                    let item = &self.pending_probes[idx];
                    Some(repo_clone_probe_error_reply(
                        item.node_id.clone(),
                        item.request_id,
                        RepoCloneProbeOutcome::Unavailable,
                    ))
                }
                Err(TryRecvError::Empty) if now >= self.pending_probes[idx].deadline => {
                    let item = &self.pending_probes[idx];
                    Some(repo_clone_probe_error_reply(
                        item.node_id.clone(),
                        item.request_id,
                        RepoCloneProbeOutcome::Unavailable,
                    ))
                }
                Err(TryRecvError::Empty) => None,
            };
            if let Some(reply) = reply {
                out.push(reply);
                self.pending_probes.swap_remove(idx);
            } else {
                idx += 1;
            }
        }
    }

    /// A folder that a clone still writes can look like a complete checkout. Report it as occupied,
    /// so no workspace opens in it before the clone ends.
    fn mark_running_clone_destination(
        &self,
        mut reply: RepoCloneProbeReply,
        resolved: Option<&Path>,
    ) -> RepoCloneProbeReply {
        let running = resolved.is_some_and(|key| {
            self.active_clones.values().any(|active| {
                !matches!(active.stage, ActiveCloneStage::AwaitingWorkspace { .. })
                    && active.resolved_key.as_deref() == Some(key)
            })
        });
        if running {
            reply.destination_state = RepoCloneDestinationState::Occupied as i32;
        }
        reply
    }

    fn poll_active_clones(&mut self, now: Instant, out: &mut RepoClonePollOutput) {
        let request_ids: Vec<u64> = self.active_clones.keys().copied().collect();
        let options = self.clone_job_options();
        let ws_timeout = self.workspace_create_timeout;
        let mut taken: Vec<PathBuf> = self
            .active_clones
            .values()
            .filter_map(|active| active.resolved_key.clone())
            .collect();

        for request_id in request_ids {
            let Some(active) = self.active_clones.get_mut(&request_id) else {
                continue;
            };
            let outcome = poll_one_active_clone(request_id, active, now, &options, ws_timeout, &mut taken, out);
            if let Some(dest) = outcome.completed_dest {
                if let Some(root) = clone_root_from_destination(&dest) {
                    self.last_clone_root = Some(root);
                }
                self.checkouts_fetched_at = None;
            }
            if outcome.remove {
                self.active_clones.remove(&request_id);
            }
        }
    }

    fn clone_job_options(&self) -> CloneJobOptions {
        CloneJobOptions {
            use_gh_for_github: false,
            gh_program: self.gh_program.clone(),
            git_program: self.git_program.clone(),
            stall_timeout: self.stall_timeout,
        }
    }
}

fn run_probe_worker(
    node_id: String,
    request_id: u64,
    source: &CloneSource,
    requested_dest: &str,
    home_dir: Option<&Path>,
    last_clone_root: Option<&Path>,
    checkouts: &[Checkout],
) -> (RepoCloneProbeReply, Option<PathBuf>) {
    let dest_path = if requested_dest.is_empty() {
        let Some(home) = home_dir else {
            return (
                repo_clone_probe_error_reply(node_id, request_id, RepoCloneProbeOutcome::Unavailable),
                None,
            );
        };
        let suggested = suggested_clone_root(checkouts, home);
        default_clone_destination(source, last_clone_root, &suggested)
    } else {
        PathBuf::from(requested_dest)
    };

    let Some(dest_str) = dest_path
        .to_str()
        .filter(|path| validate_folder_abs_path(path, "repo_clone_probe_reply.destination").is_ok())
        .map(str::to_owned)
    else {
        return (
            repo_clone_probe_error_reply(node_id, request_id, RepoCloneProbeOutcome::Invalid),
            None,
        );
    };

    let check_result = check_destination(&dest_path);
    let dest_state = map_destination_state(source, &check_result);

    let reply = RepoCloneProbeReply {
        node_id,
        request_id,
        outcome: RepoCloneProbeOutcome::Ok as i32,
        host: source.host.clone(),
        name_with_owner: source.owner_repo(),
        destination: dest_str,
        destination_state: dest_state as i32,
    };
    (reply, Some(dest_path))
}

struct ClonePollStep {
    remove: bool,
    completed_dest: Option<PathBuf>,
}

fn poll_one_active_clone(
    request_id: u64,
    active: &mut ActiveClone,
    now: Instant,
    options: &CloneJobOptions,
    ws_timeout: Duration,
    taken: &mut Vec<PathBuf>,
    out: &mut RepoClonePollOutput,
) -> ClonePollStep {
    match &mut active.stage {
        ActiveCloneStage::CheckingDestination { .. } => {
            poll_checking_clone(request_id, active, now, options, taken, out)
        }
        ActiveCloneStage::Running { .. } => poll_running_clone(request_id, active, now, ws_timeout, out),
        ActiveCloneStage::AwaitingWorkspace { deadline } => {
            if now >= *deadline {
                out.events
                    .push(done_event(&active.node_id, request_id, &active.destination_str, None));
                ClonePollStep {
                    remove: true,
                    completed_dest: None,
                }
            } else {
                ClonePollStep {
                    remove: false,
                    completed_dest: None,
                }
            }
        }
    }
}

fn poll_checking_clone(
    request_id: u64,
    active: &mut ActiveClone,
    now: Instant,
    options: &CloneJobOptions,
    taken: &mut Vec<PathBuf>,
    out: &mut RepoClonePollOutput,
) -> ClonePollStep {
    let ActiveCloneStage::CheckingDestination { source, rx, deadline } = &active.stage else {
        return ClonePollStep {
            remove: false,
            completed_dest: None,
        };
    };
    match rx.try_recv() {
        Ok((_, resolved)) if taken.contains(&resolved) => {
            // Another text for the folder of a running clone (a symlink, or another letter case on macOS).
            out.events.push(repo_clone_refused_event(
                &active.node_id,
                request_id,
                RepoCloneRefusal::Busy,
                RepoCloneDestinationState::Unspecified,
                &active.destination_str,
            ));
            ClonePollStep {
                remove: true,
                completed_dest: None,
            }
        }
        Ok((result, resolved)) => {
            let dest_state = map_destination_state(source, &result);
            if matches!(
                dest_state,
                RepoCloneDestinationState::Free | RepoCloneDestinationState::EmptyFolder
            ) {
                let job = CloneJob::start_with_options(source.clone(), active.destination.clone(), options.clone());
                taken.push(resolved.clone());
                active.resolved_key = Some(resolved);
                active.stage = ActiveCloneStage::Running {
                    job,
                    last_progress_sent: None,
                    latest_progress: None,
                    pending_progress: None,
                };
                out.events
                    .push(started_event(&active.node_id, request_id, &active.destination_str));
                ClonePollStep {
                    remove: false,
                    completed_dest: None,
                }
            } else {
                out.events.push(repo_clone_refused_event(
                    &active.node_id,
                    request_id,
                    RepoCloneRefusal::Destination,
                    dest_state,
                    &active.destination_str,
                ));
                ClonePollStep {
                    remove: true,
                    completed_dest: None,
                }
            }
        }
        Err(TryRecvError::Disconnected) => {
            out.events.push(repo_clone_refused_event(
                &active.node_id,
                request_id,
                RepoCloneRefusal::Unavailable,
                RepoCloneDestinationState::Unspecified,
                &active.destination_str,
            ));
            ClonePollStep {
                remove: true,
                completed_dest: None,
            }
        }
        Err(TryRecvError::Empty) if now >= *deadline => {
            out.events.push(repo_clone_refused_event(
                &active.node_id,
                request_id,
                RepoCloneRefusal::Unavailable,
                RepoCloneDestinationState::Unspecified,
                &active.destination_str,
            ));
            ClonePollStep {
                remove: true,
                completed_dest: None,
            }
        }
        Err(TryRecvError::Empty) => ClonePollStep {
            remove: false,
            completed_dest: None,
        },
    }
}

fn poll_running_clone(
    request_id: u64,
    active: &mut ActiveClone,
    now: Instant,
    ws_timeout: Duration,
    out: &mut RepoClonePollOutput,
) -> ClonePollStep {
    let ActiveCloneStage::Running {
        job,
        last_progress_sent,
        latest_progress,
        pending_progress,
    } = &mut active.stage
    else {
        return ClonePollStep {
            remove: false,
            completed_dest: None,
        };
    };

    let mut completed_dest: Option<PathBuf> = None;
    let mut remove = false;
    loop {
        match job.try_recv() {
            Ok(CloneEvent::Progress(update)) => {
                *latest_progress = Some(update);
                *pending_progress = Some((Some(update), false));
            }
            Ok(CloneEvent::Stalled) => {
                *pending_progress = Some((*latest_progress, true));
            }
            Ok(CloneEvent::Done(path)) => {
                completed_dest = Some(path);
                break;
            }
            Ok(CloneEvent::Failed(error)) => {
                match map_clone_error(&error) {
                    None => out
                        .events
                        .push(cancelled_event(&active.node_id, request_id, &active.destination_str)),
                    Some((kind, detail)) => out.events.push(failed_event(
                        &active.node_id,
                        request_id,
                        &active.destination_str,
                        kind,
                        detail,
                    )),
                }
                remove = true;
                break;
            }
            Err(TryRecvError::Empty) => break,
            Err(TryRecvError::Disconnected) => {
                out.events.push(failed_event(
                    &active.node_id,
                    request_id,
                    &active.destination_str,
                    RepoCloneErrorKind::Other,
                    "clone worker stopped unexpectedly".to_owned(),
                ));
                remove = true;
                break;
            }
        }
    }

    if completed_dest.is_some() {
        out.workspace_requests.push(SyncRepoCloneWorkspaceRequest {
            request_id,
            workspace_name: active.workspace_name.clone(),
            color_idx: active.color_idx,
            cwd: active.destination_str.clone(),
        });
        active.stage = ActiveCloneStage::AwaitingWorkspace {
            deadline: now + ws_timeout,
        };
    } else if !remove
        && let Some((prog, stalled)) = *pending_progress
        && last_progress_sent.is_none_or(|last| now.saturating_duration_since(last) >= PROGRESS_MIN_INTERVAL)
    {
        *pending_progress = None;
        *last_progress_sent = Some(now);
        out.events.push(progress_event(
            &active.node_id,
            request_id,
            &active.destination_str,
            prog,
            stalled,
        ));
    }

    ClonePollStep { remove, completed_dest }
}
