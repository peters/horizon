//! Folder allowlist for `story-actions-v1`.
//!
//! `FolderGrantTracker` records raw paths returned by `folder-list-v1` per
//! away-device connection without any filesystem calls. Only the single folder
//! named by an action is resolved on the `horizon-stories` worker thread, where
//! its canonical path is compared against the canonical form of the matching
//! granted or active path.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use horizon_sync_protocol::{
    FolderListOutcome, FolderListReply, StoryActionStatus, validate_folder_abs_path, validate_folder_entry_name,
};

const MAX_TRACKED_CONNECTIONS: usize = 64;
const MAX_GRANTS_PER_CONNECTION: usize = 1_024;

#[derive(Default)]
struct ConnectionGrants {
    order: VecDeque<PathBuf>,
    set: HashSet<PathBuf>,
}

impl ConnectionGrants {
    fn insert(&mut self, path: PathBuf) {
        if self.set.contains(&path) {
            return;
        }
        if self.order.len() >= MAX_GRANTS_PER_CONNECTION
            && let Some(oldest) = self.order.pop_front()
        {
            self.set.remove(&oldest);
        }
        self.order.push_back(path.clone());
        self.set.insert(path);
    }
}

/// Bounded in-memory tracker of raw folders returned by `folder-list-v1`
/// per away-device connection. Performs zero filesystem I/O.
#[derive(Default)]
pub struct FolderGrantTracker {
    order: VecDeque<u64>,
    by_conn: HashMap<u64, ConnectionGrants>,
}

impl FolderGrantTracker {
    /// Clears all connection grants (called when the publisher reconnects).
    pub fn clear(&mut self) {
        self.order.clear();
        self.by_conn.clear();
    }

    /// Removes all grants held for `conn_id` when that connection ends.
    pub fn remove_connection(&mut self, conn_id: u64) {
        if self.by_conn.remove(&conn_id).is_some() {
            self.order.retain(|&id| id != conn_id);
        }
    }

    /// Keeps only connections for which `keep(conn_id)` returns `true`.
    pub fn retain_connections(&mut self, mut keep: impl FnMut(u64) -> bool) {
        self.order.retain(|&conn_id| {
            let alive = keep(conn_id);
            if !alive {
                self.by_conn.remove(&conn_id);
            }
            alive
        });
    }

    /// Whether any folder grants are currently stored for `conn_id`.
    #[must_use]
    pub fn has_connection(&self, conn_id: u64) -> bool {
        self.by_conn.contains_key(&conn_id)
    }

    /// Records every raw folder revealed by an `Ok` [`FolderListReply`] for `conn_id`
    /// without touching the filesystem.
    pub fn record_reply(&mut self, conn_id: u64, reply: &FolderListReply) {
        if reply.outcome != FolderListOutcome::Ok as i32 {
            return;
        }
        let mut candidates = Vec::new();
        if !reply.path.is_empty() {
            let base = PathBuf::from(&reply.path);
            for entry in &reply.entries {
                if !entry.name.is_empty() && validate_folder_entry_name(&entry.name).is_ok() {
                    candidates.push(base.join(&entry.name));
                }
            }
            candidates.push(base);
        }
        if !reply.parent.is_empty() {
            candidates.push(PathBuf::from(&reply.parent));
        }
        if !reply.home.is_empty() {
            candidates.push(PathBuf::from(&reply.home));
        }
        for recent in &reply.recent {
            if !recent.is_empty() {
                candidates.push(PathBuf::from(recent));
            }
        }
        self.record_paths(conn_id, candidates);
    }

    /// Records raw folder paths directly for `conn_id` without touching the filesystem.
    pub fn record_paths(&mut self, conn_id: u64, paths: impl IntoIterator<Item = PathBuf>) {
        if !self.by_conn.contains_key(&conn_id) {
            if self.order.len() >= MAX_TRACKED_CONNECTIONS
                && let Some(oldest) = self.order.pop_front()
            {
                self.by_conn.remove(&oldest);
            }
            self.order.push_back(conn_id);
        }
        let entry = self.by_conn.entry(conn_id).or_default();
        for path in paths {
            if !path.as_os_str().is_empty() {
                entry.insert(path);
            }
        }
    }

    /// Returns the matching raw grant for `conn_id` when its path text equals `requested`.
    #[must_use]
    pub fn matching_grant(&self, conn_id: u64, requested: &Path) -> Option<PathBuf> {
        self.by_conn.get(&conn_id)?.set.get(requested).cloned()
    }

    /// Returns the raw folders granted to `conn_id` on this connection.
    #[must_use]
    pub fn granted_for(&self, conn_id: u64) -> Vec<PathBuf> {
        self.by_conn
            .get(&conn_id)
            .map(|grants| grants.order.iter().cloned().collect())
            .unwrap_or_default()
    }
}

/// Validates and canonicalizes only the single `requested_cwd` named by an action
/// against active panel/workspace folders and per-connection `folder-list-v1` grants.
///
/// Must run on the `horizon-stories` worker thread (never the UI or publisher thread).
/// A path that no active folder or grant names with the same path text is immediately
/// rejected with [`StoryActionStatus::BadFolder`] without canonicalizing other paths.
///
/// # Errors
/// Returns [`StoryActionStatus::BadFolder`] when the path is invalid, unnamed by any
/// grant or active folder, missing, not a directory, or resolves differently from its
/// matched grant.
pub fn resolve_allowed_folder(
    requested_cwd: &str,
    workspace_cwd: Option<&Path>,
    active_folders: &[PathBuf],
    granted_folders: &[PathBuf],
) -> Result<PathBuf, StoryActionStatus> {
    if requested_cwd.trim().is_empty() {
        let fallback = workspace_cwd.ok_or(StoryActionStatus::BadFolder)?;
        let canon = std::fs::canonicalize(fallback).map_err(|_| StoryActionStatus::BadFolder)?;
        return canon.is_dir().then_some(canon).ok_or(StoryActionStatus::BadFolder);
    }

    if validate_folder_abs_path(requested_cwd, "story_action.cwd").is_err() {
        return Err(StoryActionStatus::BadFolder);
    }
    let requested_path = Path::new(requested_cwd);
    let matched = active_folders
        .iter()
        .map(PathBuf::as_path)
        .chain(granted_folders.iter().map(PathBuf::as_path))
        .chain(workspace_cwd)
        .find(|allowed| *allowed == requested_path)
        .ok_or(StoryActionStatus::BadFolder)?;

    let canon_target = std::fs::canonicalize(requested_path).map_err(|_| StoryActionStatus::BadFolder)?;
    if !canon_target.is_dir() {
        return Err(StoryActionStatus::BadFolder);
    }
    let canon_granted = std::fs::canonicalize(matched).map_err(|_| StoryActionStatus::BadFolder)?;
    if canon_target == canon_granted {
        Ok(canon_target)
    } else {
        Err(StoryActionStatus::BadFolder)
    }
}
