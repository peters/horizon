//! App-level GitHub repository cache, per-picker background workers, and
//! unified workspace picker section assembly.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::dir_search::{self, Checkout};
use horizon_core::recent_folders::{PickerRow, PickerSection, RecentFolderSnapshot, is_workspace_path_query};
use horizon_core::repo_clone::flow::{
    GitHubRepoRow, GitHubSectionStatus, HomeGitHubRepoRow, PastedCloneRow, clone_root_from_destination,
    github_section_rows, github_section_status, pasted_clone_row, suggested_clone_root,
};
use horizon_core::repo_clone::{GhClient, GhListResult, GhRepo, GhStatus};

const GITHUB_CACHE_TTL: Duration = Duration::from_mins(5);
const LIST_POLL_INTERVAL: Duration = Duration::from_millis(50);
const SECTION_GITHUB: &str = "GITHUB";

/// One selectable row in the "New workspace" picker across all sources.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum WorkspaceRow {
    Local(PickerRow),
    GitHub(GitHubRepoRow),
    HomeGitHub(HomeGitHubRepoRow),
    PastedClone(PastedCloneRow),
}

/// One titled or untitled group of rows (with an optional dim status line) in
/// the "New workspace" picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WorkspaceSection {
    pub(super) label: Option<&'static str>,
    pub(super) status_line: Option<String>,
    pub(super) rows: Vec<WorkspaceRow>,
}

/// App-owned cache for `gh` status, listed repositories, and the remembered
/// clone root for the current Horizon run.
#[derive(Default)]
pub struct GitHubRepoCache {
    status: Option<GhStatus>,
    list_result: Option<GhListResult>,
    fetched_at: Option<Instant>,
    last_clone_root: Option<PathBuf>,
    needs_refresh_after_clone: bool,
}

impl GitHubRepoCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_fresh(&self) -> bool {
        !self.needs_refresh_after_clone
            && self
                .fetched_at
                .is_some_and(|fetched_at| fetched_at.elapsed() < GITHUB_CACHE_TTL)
    }

    pub fn snapshot(&self) -> GitHubCacheSnapshot {
        GitHubCacheSnapshot {
            status: self.status.clone(),
            list_result: self.list_result.clone(),
            cache_fresh: self.is_fresh(),
            last_clone_root: self.last_clone_root.clone(),
        }
    }

    pub fn record_status(&mut self, status: GhStatus) {
        self.status = Some(status);
    }

    /// Stores the result of a repository list. Only a list that loaded starts
    /// the cache period, so a failed list is tried again when the picker opens
    /// the next time.
    pub fn record_list(&mut self, result: GhListResult) {
        if result.is_ok() {
            self.fetched_at = Some(Instant::now());
            self.needs_refresh_after_clone = false;
        } else {
            self.fetched_at = None;
        }
        self.list_result = Some(result);
    }

    pub fn record_clone_completed(&mut self, destination: &Path) {
        if let Some(root) = clone_root_from_destination(destination) {
            self.last_clone_root = Some(root);
        }
        self.needs_refresh_after_clone = true;
    }
}

/// Snapshot passed from [`GitHubRepoCache`] into a newly opened workspace picker.
#[derive(Clone, Debug, Default)]
pub struct GitHubCacheSnapshot {
    pub(super) status: Option<GhStatus>,
    pub(super) list_result: Option<GhListResult>,
    pub(super) cache_fresh: bool,
    pub(super) last_clone_root: Option<PathBuf>,
}

/// Updates produced by [`GitHubPickerState`] for [`GitHubRepoCache`] to store.
#[derive(Default)]
pub struct GitHubCacheUpdates {
    pub status: Option<GhStatus>,
    pub list_result: Option<GhListResult>,
    pub completed_clone_destination: Option<PathBuf>,
}

enum GitHubWorkerMessage {
    Status(GhStatus),
    List(GhListResult),
}

/// Per-picker state and background workers for GitHub status, repository list,
/// and the suggested clone root.
pub(super) struct GitHubPickerState {
    status: Option<GhStatus>,
    list_result: Option<GhListResult>,
    cache_fresh: bool,
    last_clone_root: Option<PathBuf>,
    suggested_root: Option<PathBuf>,
    github_started: bool,
    root_started: bool,
    worker_rx: Option<mpsc::Receiver<GitHubWorkerMessage>>,
    root_rx: Option<mpsc::Receiver<PathBuf>>,
    cancel: Arc<AtomicBool>,
    pending_updates: GitHubCacheUpdates,
    #[cfg(test)]
    suppress_workers_for_test: bool,
}

impl GitHubPickerState {
    pub(super) fn new(snapshot: GitHubCacheSnapshot) -> Self {
        Self {
            status: snapshot.status,
            list_result: snapshot.list_result,
            cache_fresh: snapshot.cache_fresh,
            last_clone_root: snapshot.last_clone_root,
            suggested_root: None,
            github_started: false,
            root_started: false,
            worker_rx: None,
            root_rx: None,
            cancel: Arc::new(AtomicBool::new(false)),
            pending_updates: GitHubCacheUpdates::default(),
            #[cfg(test)]
            suppress_workers_for_test: false,
        }
    }

    pub(super) fn take_updates(&mut self) -> GitHubCacheUpdates {
        std::mem::take(&mut self.pending_updates)
    }

    pub(super) fn record_completed_clone(&mut self, destination: &Path) {
        if let Some(root) = clone_root_from_destination(destination) {
            self.last_clone_root = Some(root);
        }
        self.pending_updates.completed_clone_destination = Some(destination.to_path_buf());
    }

    pub(super) fn last_clone_root(&self) -> Option<&Path> {
        self.last_clone_root.as_deref()
    }

    pub(super) fn suggested_root_or_fallback(&self) -> PathBuf {
        self.suggested_root
            .clone()
            .unwrap_or_else(|| dir_search::expand_tilde("~"))
    }

    pub(super) fn has_suggested_root(&self) -> bool {
        self.suggested_root.is_some()
    }

    pub(super) fn repos(&self) -> &[GhRepo] {
        match &self.list_result {
            Some(Ok(repos)) => repos.as_slice(),
            _ => &[],
        }
    }

    pub(super) fn section_status(&self) -> GitHubSectionStatus {
        github_section_status(self.status.as_ref(), self.list_result.as_ref())
    }

    /// Starts the `gh` status/list worker and `suggested_clone_root` worker the
    /// first time the picker needs them for a name query.
    pub(super) fn ensure_github_started(&mut self, checkouts: &[Checkout], repaint_ctx: Option<Context>) {
        self.ensure_suggested_root_started(checkouts, repaint_ctx.clone());
        #[cfg(test)]
        if self.suppress_workers_for_test {
            return;
        }
        if self.github_started || self.cache_fresh {
            return;
        }
        self.github_started = true;
        self.worker_rx = Some(spawn_github_worker(Arc::clone(&self.cancel), repaint_ctx));
    }

    /// Starts the `suggested_clone_root` worker on demand (for example when
    /// cloning from a pasted URL before any name query ran).
    pub(super) fn ensure_suggested_root_started(&mut self, checkouts: &[Checkout], repaint_ctx: Option<Context>) {
        #[cfg(test)]
        if self.suppress_workers_for_test {
            return;
        }
        if self.root_started || self.suggested_root.is_some() {
            return;
        }
        self.root_started = true;
        self.root_rx = Some(spawn_suggested_root_worker(checkouts.to_vec(), repaint_ctx));
    }

    /// Non-blocking poll for worker results. Returns `(sections_changed, suggested_root_arrived)`.
    pub(super) fn poll(&mut self) -> (bool, Option<PathBuf>) {
        let mut sections_changed = false;
        let mut arrived_root = None;

        while let Some(rx) = &self.worker_rx {
            match rx.try_recv() {
                Ok(GitHubWorkerMessage::Status(status)) => {
                    self.status = Some(status.clone());
                    self.pending_updates.status = Some(status);
                    sections_changed = true;
                }
                Ok(GitHubWorkerMessage::List(result)) => {
                    self.list_result = Some(result.clone());
                    self.pending_updates.list_result = Some(result);
                    self.cache_fresh = true;
                    self.worker_rx = None;
                    sections_changed = true;
                    break;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.worker_rx = None;
                    break;
                }
            }
        }

        if let Some(rx) = &self.root_rx {
            match rx.try_recv() {
                Ok(root) => {
                    self.suggested_root = Some(root.clone());
                    self.root_rx = None;
                    arrived_root = Some(root);
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.root_rx = None;
                }
            }
        }

        (sections_changed, arrived_root)
    }

    #[cfg(test)]
    pub(super) fn inject_for_test(
        &mut self,
        status: Option<GhStatus>,
        list_result: Option<GhListResult>,
        suggested_root: PathBuf,
    ) {
        self.suppress_workers_for_test = true;
        self.status = status;
        self.list_result = list_result;
        self.suggested_root = Some(suggested_root);
        self.github_started = true;
        self.root_started = true;
        self.worker_rx = None;
        self.root_rx = None;
    }
}

impl Drop for GitHubPickerState {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

fn spawn_github_worker(cancel: Arc<AtomicBool>, repaint_ctx: Option<Context>) -> mpsc::Receiver<GitHubWorkerMessage> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let Some(client) = GhClient::resolve() else {
            let _ = tx.send(GitHubWorkerMessage::Status(GhStatus::NotInstalled));
            if let Some(ctx) = &repaint_ctx {
                ctx.request_repaint();
            }
            return;
        };
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let status = client.probe_status();
        let is_ready = status == GhStatus::Ready;
        let _ = tx.send(GitHubWorkerMessage::Status(status));
        if let Some(ctx) = &repaint_ctx {
            ctx.request_repaint();
        }
        if !is_ready || cancel.load(Ordering::Relaxed) {
            return;
        }
        let list = client.spawn_list();
        loop {
            if cancel.load(Ordering::Relaxed) {
                drop(list);
                return;
            }
            match list.recv_timeout(LIST_POLL_INTERVAL) {
                Ok(result) => {
                    let _ = tx.send(GitHubWorkerMessage::List(result));
                    if let Some(ctx) = &repaint_ctx {
                        ctx.request_repaint();
                    }
                    return;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
    });
    rx
}

fn spawn_suggested_root_worker(checkouts: Vec<Checkout>, repaint_ctx: Option<Context>) -> mpsc::Receiver<PathBuf> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let home = dir_search::expand_tilde("~");
        let root = suggested_clone_root(&checkouts, &home);
        let _ = tx.send(root);
        if let Some(ctx) = repaint_ctx {
            ctx.request_repaint();
        }
    });
    rx
}

/// Combines the local picker sections (`RECENT`, `ON THIS COMPUTER`, `FOLDERS`)
/// with the pasted clone row (first) and the `GITHUB` section (last, on a name
/// query).
pub(super) fn build_workspace_sections(
    query: &str,
    local_sections: Vec<PickerSection>,
    recents: &[RecentFolderSnapshot],
    checkouts: &[Checkout],
    repos: &[GhRepo],
    github_status: &GitHubSectionStatus,
    home: Option<&Path>,
) -> Vec<WorkspaceSection> {
    let trimmed = query.trim();
    let is_path_query = is_workspace_path_query(trimmed, checkouts, home);
    let local_checkout_matched = !trimmed.is_empty()
        && !is_path_query
        && !dir_search::match_checkouts_for_home(trimmed, checkouts, home).is_empty();

    let mut sections = Vec::new();

    if let Some(pasted) = pasted_clone_row(trimmed, local_checkout_matched) {
        sections.push(WorkspaceSection {
            label: None,
            status_line: None,
            rows: vec![WorkspaceRow::PastedClone(pasted)],
        });
    }

    for section in local_sections {
        sections.push(WorkspaceSection {
            label: section.label,
            status_line: None,
            rows: section.rows.into_iter().map(WorkspaceRow::Local).collect(),
        });
    }

    if !trimmed.is_empty() && !is_path_query {
        let recent_paths: Vec<PathBuf> = recents.iter().map(|snapshot| snapshot.entry.path.clone()).collect();
        let github_rows: Vec<WorkspaceRow> = github_section_rows(trimmed, repos, checkouts, &recent_paths)
            .into_iter()
            .map(WorkspaceRow::GitHub)
            .collect();
        let status_line = github_status.line();
        if !github_rows.is_empty() || status_line.is_some() {
            sections.push(WorkspaceSection {
                label: Some(SECTION_GITHUB),
                status_line,
                rows: github_rows,
            });
        }
    }

    sections
}
