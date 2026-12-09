//! Off-UI-thread, off-publisher-loop repository search and destination probe
//! manager for a home node (`repo-clone-v1`).

mod mapping;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    MAX_REPO_SEARCH_RESULTS, RepoCloneProbeOutcome, RepoCloneProbeReply, RepoCloneProbeRequest, RepoSearchReply,
    RepoSearchRequest, RepoSearchStatus, repo_clone_probe_error_reply, repo_search_error_reply,
    validate_folder_abs_path,
};

use self::mapping::{build_search_row, map_destination_state, map_gh_error};
use crate::dir_search::{Checkout, CheckoutSearch, CheckoutSearchEvent, spawn_checkout_search_in};
use crate::repo_clone::flow::suggested_clone_root;
use crate::repo_clone::{
    CloneSource, GhClient, GhRepo, RepoList, check_destination, default_clone_destination, match_repos,
    parse_clone_source_with_shorthand, spawn_repo_list,
};

/// Repository list cache lifetime before a search triggers a background refresh.
pub const DEFAULT_REPO_LIST_TTL: Duration = Duration::from_mins(5);
/// Short cooldown after a failed `gh` list so follow-up polls see the failure status.
const FAILED_REPO_LIST_COOLDOWN: Duration = Duration::from_secs(15);
/// Local checkout index refresh interval.
const CHECKOUT_INDEX_TTL: Duration = Duration::from_secs(60);
/// Maximum time allowed for one off-thread destination probe.
pub const DEFAULT_REPO_CLONE_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
/// Maximum number of concurrent destination probes on a home.
const MAX_INFLIGHT_PROBES: usize = 8;

/// Optional overrides for [`RepoCloneNodeService`], used by tests and custom home roots.
#[derive(Clone, Debug, Default)]
pub struct RepoCloneNodeConfig {
    /// Home folder root used for checkout indexing and destination suggestions.
    pub home_dir: Option<PathBuf>,
    /// Explicit `gh` executable path (resolves on `PATH` when `None`).
    pub gh_program: Option<PathBuf>,
    /// Cache TTL for the `gh` repository list (defaults to 5 minutes).
    pub repo_list_ttl: Option<Duration>,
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
    rx: Receiver<RepoCloneProbeReply>,
}

/// Replies produced by one poll pass.
#[derive(Default)]
pub(crate) struct RepoClonePollOutput {
    pub(crate) probe_replies: Vec<RepoCloneProbeReply>,
}

/// Home-side service handling `repo-clone-v1` repository search and destination probe.
pub(crate) struct RepoCloneNodeService {
    home_dir: Option<PathBuf>,
    gh_program: Option<PathBuf>,
    repo_list_ttl: Duration,
    disable_checkout_scan: bool,
    repo_list: RepoListState,
    checkout_search: Option<CheckoutSearch>,
    checkouts: Vec<Checkout>,
    checkouts_fetched_at: Option<Instant>,
    pending_probes: Vec<PendingProbe>,
    active_probe_workers: Arc<AtomicUsize>,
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
            repo_list_ttl: config.repo_list_ttl.unwrap_or(DEFAULT_REPO_LIST_TTL),
            disable_checkout_scan: config.disable_checkout_scan,
            repo_list: RepoListState::Idle,
            checkout_search: None,
            checkouts: Vec::new(),
            checkouts_fetched_at: None,
            pending_probes: Vec::new(),
            active_probe_workers: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// Returns `true` when any background search or probe needs polling.
    pub(crate) fn has_active_work(&self) -> bool {
        matches!(self.repo_list, RepoListState::Loading(_))
            || self.checkout_search.is_some()
            || !self.pending_probes.is_empty()
    }

    /// Earliest instant when a probe timeout becomes due.
    pub(crate) fn next_wake(&self) -> Option<Instant> {
        let mut earliest: Option<Instant> = None;
        for probe in &self.pending_probes {
            earliest = Some(earliest.map_or(probe.deadline, |prev| prev.min(probe.deadline)));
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
        let checkouts = self.checkouts.clone();
        let requested_dest = req.destination;

        self.active_probe_workers.fetch_add(1, Ordering::AcqRel);
        let worker_counter = Arc::clone(&self.active_probe_workers);
        let spawned = std::thread::Builder::new()
            .name("horizon-repo-probe".into())
            .spawn(move || {
                let _guard = ActiveWorkerGuard(worker_counter);
                let reply = run_probe_worker(
                    node_id,
                    request_id,
                    &source,
                    &requested_dest,
                    home_dir.as_deref(),
                    &checkouts,
                );
                let _ = tx.send(reply);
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

    /// Polls all off-thread workers (repo list, checkouts, probes) without blocking.
    pub(crate) fn poll(&mut self, now: Instant) -> RepoClonePollOutput {
        self.poll_repo_list(now);
        self.poll_checkouts(now);

        let mut out = RepoClonePollOutput::default();
        self.poll_probes(now, &mut out.probe_replies);
        out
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
                Ok(reply) => Some(reply),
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
}

fn run_probe_worker(
    node_id: String,
    request_id: u64,
    source: &CloneSource,
    requested_dest: &str,
    home_dir: Option<&Path>,
    checkouts: &[Checkout],
) -> RepoCloneProbeReply {
    let dest_path = if requested_dest.is_empty() {
        let Some(home) = home_dir else {
            return repo_clone_probe_error_reply(node_id, request_id, RepoCloneProbeOutcome::Unavailable);
        };
        let suggested = suggested_clone_root(checkouts, home);
        default_clone_destination(source, None, &suggested)
    } else {
        PathBuf::from(requested_dest)
    };

    let Some(dest_str) = dest_path
        .to_str()
        .filter(|path| validate_folder_abs_path(path, "repo_clone_probe_reply.destination").is_ok())
        .map(str::to_owned)
    else {
        return repo_clone_probe_error_reply(node_id, request_id, RepoCloneProbeOutcome::Invalid);
    };

    let check_result = check_destination(&dest_path);
    let dest_state = map_destination_state(source, &check_result);

    RepoCloneProbeReply {
        node_id,
        request_id,
        outcome: RepoCloneProbeOutcome::Ok as i32,
        host: source.host.clone(),
        name_with_owner: source.owner_repo(),
        destination: dest_str,
        destination_state: dest_state as i32,
    }
}
