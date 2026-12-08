//! Persistent store of recently used workspace folders, process-free Git branch
//! reading, and pure section-building for the "New workspace" picker.
//!
//! Persistence uses an owner-only (`0600`) atomic JSON file in the active
//! Horizon data folder (`recent-folders.json`), bounded to
//! [`MAX_RECENT_FOLDERS_BYTES`] on read and [`MAX_RECENT_FOLDERS`] entries.
//! Reads and writes run off the UI thread via [`RecentFoldersWorker`].

mod git_head;
mod io;
pub mod sections;
#[cfg(test)]
mod tests;
mod worker;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::folder_id::folder_identity;
use crate::horizon_home::HorizonHome;
use crate::session_pickup::one_line;

pub use git_head::{MAX_GIT_HEAD_BYTES, read_git_branch};
pub use sections::{
    FolderCandidate, MAX_CHECKOUT_ROWS, MAX_RECENT_EMPTY_QUERY, PickerRow, PickerSection,
    build_workspace_picker_sections, build_workspace_picker_sections_for_home, format_checkout_meta,
    format_recent_meta, format_relative_time, is_workspace_path_query,
};
pub use worker::RecentFoldersWorker;

/// Maximum number of recent folders kept in the store.
pub const MAX_RECENT_FOLDERS: usize = 50;

/// Maximum size in bytes accepted when reading `recent-folders.json`.
pub const MAX_RECENT_FOLDERS_BYTES: u64 = 256 * 1024;

/// Maximum characters kept in a stored folder display name.
const MAX_NAME_CHARS: usize = 128;

/// Maximum characters accepted in a stored folder path string.
const MAX_PATH_CHARS: usize = 4096;

/// Typed errors for recent-folders persistence.
#[derive(Debug, thiserror::Error)]
pub enum RecentFoldersError {
    #[error("recent folders path {} must have a parent directory", .0.display())]
    InvalidPath(PathBuf),
    #[error("recent folders path {} must not be a symbolic link", .0.display())]
    Symlink(PathBuf),
    #[error("recent folders parent {} is not a directory", .0.display())]
    NotDirectory(PathBuf),
    #[error("recent folders file {} is not a regular file", .0.display())]
    NotRegularFile(PathBuf),
    #[error("recent folders path {} belongs to another user", .0.display())]
    NotOwned(PathBuf),
    #[error("recent folders file {} is open to group/others; use chmod 600", .0.display())]
    NotPrivate(PathBuf),
    #[error("recent folders file {} exceeds {limit} bytes", path.display())]
    TooLarge { path: PathBuf, limit: u64 },
    #[error("recent folders I/O error at {}: {source}", path.display())]
    Io { path: PathBuf, source: std::io::Error },
    #[error("recent folders JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

/// One recently used workspace folder entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecentFolder {
    pub path: PathBuf,
    pub name: String,
    pub last_used_secs: u64,
}

/// A recent folder verified to still exist on disk, with its Git branch text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentFolderSnapshot {
    pub entry: RecentFolder,
    pub branch: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecentFoldersFile {
    entries: Vec<RecentFolder>,
}

/// In-memory list of recently used workspace folders, newest first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecentFoldersStore {
    entries: Vec<RecentFolder>,
}

impl RecentFoldersStore {
    /// Current stored entries, ordered newest first.
    #[must_use]
    pub fn entries(&self) -> &[RecentFolder] {
        &self.entries
    }

    /// Record a folder as used at `now_secs` (UTC seconds).
    ///
    /// Deduplicates against existing entries by canonical folder identity
    /// (falling back to lexical identity when the path cannot be canonicalized),
    /// places the updated entry in newest-first order, and caps at
    /// [`MAX_RECENT_FOLDERS`].
    pub fn record(&mut self, path: PathBuf, name: &str, now_secs: u64) {
        if !is_valid_path(&path) {
            return;
        }
        let target_id = folder_identity(&path);
        let clean_name = sanitize_name(name, &path);
        self.entries
            .retain(|existing| folder_identity(&existing.path) != target_id);
        self.entries.insert(
            0,
            RecentFolder {
                path,
                name: clean_name,
                last_used_secs: now_secs,
            },
        );
        self.sort_and_cap();
    }

    /// Refresh the timestamp of a folder when its workspace is closed or removed.
    ///
    /// If the folder is already tracked, updates its `last_used_secs` and keeps
    /// its stored name; otherwise records it with its derived folder name.
    pub fn refresh(&mut self, path: PathBuf, now_secs: u64) {
        if !is_valid_path(&path) {
            return;
        }
        let target_id = folder_identity(&path);
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| folder_identity(&entry.path) == target_id)
        {
            let mut existing = self.entries.remove(index);
            existing.last_used_secs = now_secs;
            self.entries.insert(0, existing);
            self.sort_and_cap();
            return;
        }
        let name = folder_display_name(&path);
        self.record(path, &name, now_secs);
    }

    /// Load recent folders from `path`, treating the file as untrusted input.
    ///
    /// Returns an empty store if the file is missing, oversized, corrupt, or
    /// fails security checks, logging a warning on errors other than missing.
    #[must_use]
    pub fn load_from_path(path: &Path) -> Self {
        match Self::try_load_from_path(path) {
            Ok(store) => store,
            Err(error) => {
                tracing::warn!(%error, path = %path.display(), "ignoring unreadable recent folders file");
                Self::default()
            }
        }
    }

    /// Fallible load helper for tests and callers that need the error reason.
    ///
    /// # Errors
    ///
    /// Returns [`RecentFoldersError`] if the file fails permission/type/size
    /// checks or contains invalid JSON.
    pub fn try_load_from_path(path: &Path) -> Result<Self, RecentFoldersError> {
        let Some(bytes) = io::read_recent_folders_bytes(path)? else {
            return Ok(Self::default());
        };
        let parsed: RecentFoldersFile = serde_json::from_slice(&bytes)?;
        let mut store = Self::default();
        let mut seen = HashSet::new();
        for raw in parsed.entries {
            if !is_valid_path(&raw.path) {
                continue;
            }
            let id = folder_identity(&raw.path);
            if !seen.insert(id) {
                continue;
            }
            let name = sanitize_name(&raw.name, &raw.path);
            store.entries.push(RecentFolder {
                path: raw.path,
                name,
                last_used_secs: raw.last_used_secs,
            });
        }
        store.sort_and_cap();
        Ok(store)
    }

    /// Persist the store atomically with owner-only (`0600`) permissions.
    ///
    /// # Errors
    ///
    /// Returns [`RecentFoldersError`] on serialization or I/O failure.
    pub fn save_to_path(&self, path: &Path) -> Result<(), RecentFoldersError> {
        let payload = RecentFoldersFile {
            entries: self.entries.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&payload)?;
        io::write_recent_folders_bytes(path, &bytes)
    }

    /// Build the picker snapshot on a worker thread: keeps only entries whose
    /// folder still exists on disk and attaches each folder's Git branch text.
    ///
    /// Entries whose folder no longer exists are omitted from the returned
    /// snapshot without being deleted from the store.
    #[must_use]
    pub fn snapshot_existing(&self) -> Vec<RecentFolderSnapshot> {
        self.entries
            .iter()
            .filter(|entry| entry.path.is_dir())
            .map(|entry| RecentFolderSnapshot {
                entry: entry.clone(),
                branch: read_git_branch(&entry.path),
            })
            .collect()
    }

    fn sort_and_cap(&mut self) {
        self.entries
            .sort_by_key(|entry| std::cmp::Reverse(entry.last_used_secs));
        self.entries.truncate(MAX_RECENT_FOLDERS);
    }
}

/// Resolve the recent-folders file path for a run.
///
/// Uses `<config_dir>/recent-folders.json` when `--config` points outside
/// `home.root()`, and `<home.root()>/recent-folders.json` otherwise.
#[must_use]
pub fn recent_folders_path_for(home: &HorizonHome, config_path: &Path) -> PathBuf {
    if let Some(config_dir) = config_path.parent().filter(|parent| !parent.as_os_str().is_empty())
        && config_dir != home.root()
    {
        return config_dir.join("recent-folders.json");
    }
    home.recent_folders_path()
}

/// Current UTC time in whole seconds since the Unix epoch.
#[must_use]
pub fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

/// Derive a clean single-line display name for a folder path.
#[must_use]
pub fn folder_display_name(path: &Path) -> String {
    let raw = path
        .file_name()
        .map(|name| name.to_string_lossy())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| path.to_string_lossy());
    let cleaned = one_line(&raw, MAX_NAME_CHARS);
    if cleaned.is_empty() { "/".to_string() } else { cleaned }
}

fn sanitize_name(name: &str, path: &Path) -> String {
    let cleaned = one_line(name, MAX_NAME_CHARS);
    if cleaned.is_empty() {
        folder_display_name(path)
    } else {
        cleaned
    }
}

fn is_valid_path(path: &Path) -> bool {
    let text = path.to_string_lossy();
    !text.is_empty() && text.chars().count() <= MAX_PATH_CHARS && !text.chars().any(char::is_control)
}
