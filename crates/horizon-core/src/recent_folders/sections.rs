//! Pure section-building and display formatting for the "New workspace" picker.
//!
//! All functions in this module are pure (no file-system I/O), so they can run
//! cheaply when query results change and be tested directly.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::dir_search::{self, Checkout, RemoteName};
use crate::folder_id::lexical_folder_identity;

use super::{RecentFolderSnapshot, folder_display_name};

/// Maximum number of recent rows shown when the search field is empty.
pub const MAX_RECENT_EMPTY_QUERY: usize = 8;

/// Maximum number of local Git checkout rows shown in the "ON THIS COMPUTER" section.
pub const MAX_CHECKOUT_ROWS: usize = 8;

const SECTION_RECENT: &str = "RECENT";
const SECTION_ON_THIS_COMPUTER: &str = "ON THIS COMPUTER";
const SECTION_FOLDERS: &str = "FOLDERS";

const MINUTE_SECS: u64 = 60;
const HOUR_SECS: u64 = 60 * MINUTE_SECS;
const DAY_SECS: u64 = 24 * HOUR_SECS;
const WEEK_SECS: u64 = 7 * DAY_SECS;
const MONTH_SECS: u64 = 30 * DAY_SECS;

/// One folder result ready for section building (pre-checked off the UI thread).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderCandidate {
    pub path: PathBuf,
    pub is_project: bool,
}

/// One selectable row in the "New workspace" picker.
///
/// Later lanes can add variants (such as local repositories or GitHub
/// repositories) without rewriting the modal or section layout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PickerRow {
    Recent {
        path: PathBuf,
        name: String,
        display_path: String,
        meta: String,
        is_open: bool,
    },
    Checkout {
        path: PathBuf,
        name: String,
        display_path: String,
        meta: String,
    },
    Folder {
        path: PathBuf,
        name: String,
        display_path: String,
        is_project: bool,
    },
}

impl PickerRow {
    /// The folder path represented by this row.
    #[must_use]
    pub fn path(&self) -> &Path {
        match self {
            Self::Recent { path, .. } | Self::Checkout { path, .. } | Self::Folder { path, .. } => path.as_path(),
        }
    }
}

/// One titled or untitled group of rows in the "New workspace" picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickerSection {
    pub label: Option<&'static str>,
    pub rows: Vec<PickerRow>,
}

/// Build the sections shown by the "New workspace" picker for `query`.
///
/// - Path query (`/`, `~`, or containing a path separator): one untitled
///   section with the path completion results. Exception: a query of the form
///   `owner/repo` with no leading `/`, `~` or `.` and one `/` is treated as a
///   name query when at least one checkout matches it.
/// - Empty query: `"RECENT"` (up to [`MAX_RECENT_EMPTY_QUERY`] rows) followed
///   by `"FOLDERS"` (deduplicated against the shown recents).
/// - Bare-name query: `"RECENT"`, then `"ON THIS COMPUTER"` (up to
///   [`MAX_CHECKOUT_ROWS`] matching checkouts, deduplicated against `"RECENT"`),
///   then `"FOLDERS"` (deduplicated against both earlier sections).
#[must_use]
pub fn build_workspace_picker_sections(
    query: &str,
    recents: &[RecentFolderSnapshot],
    checkouts: &[Checkout],
    folder_results: &[FolderCandidate],
    open_directories: &[PathBuf],
    now_secs: u64,
) -> Vec<PickerSection> {
    let home = dir_search::own_home();
    build_workspace_picker_sections_for_home(
        query,
        recents,
        checkouts,
        folder_results,
        open_directories,
        home.as_deref(),
        now_secs,
    )
}

/// As [`build_workspace_picker_sections`], with `home` passed explicitly so
/// callers and tests do not depend on environment variables.
#[must_use]
pub fn build_workspace_picker_sections_for_home(
    query: &str,
    recents: &[RecentFolderSnapshot],
    checkouts: &[Checkout],
    folder_results: &[FolderCandidate],
    open_directories: &[PathBuf],
    home: Option<&Path>,
    now_secs: u64,
) -> Vec<PickerSection> {
    let trimmed = query.trim();

    let Some(matched_checkouts) = resolve_query_mode(trimmed, checkouts, home) else {
        let rows: Vec<PickerRow> = folder_results.iter().map(|c| folder_row(c, home)).collect();
        if rows.is_empty() {
            return Vec::new();
        }
        return vec![PickerSection { label: None, rows }];
    };

    let open_set: HashSet<PathBuf> = open_directories
        .iter()
        .map(|path| lexical_folder_identity(path))
        .collect();

    let mut shown_ids = HashSet::new();
    let mut recent_rows = Vec::new();

    if trimmed.is_empty() {
        for snapshot in recents.iter().take(MAX_RECENT_EMPTY_QUERY) {
            let id = lexical_folder_identity(&snapshot.entry.path);
            if !shown_ids.insert(id.clone()) {
                continue;
            }
            let is_open = open_set.contains(&id);
            recent_rows.push(recent_row(snapshot, is_open, now_secs, home));
        }
    } else {
        let query_lower = trimmed.to_lowercase();
        let words: Vec<&str> = query_lower.split_whitespace().collect();
        for snapshot in recents {
            if !matches_all_words(snapshot, &words, home) {
                continue;
            }
            let id = lexical_folder_identity(&snapshot.entry.path);
            if !shown_ids.insert(id.clone()) {
                continue;
            }
            let is_open = open_set.contains(&id);
            recent_rows.push(recent_row(snapshot, is_open, now_secs, home));
        }
    }

    let mut checkout_rows = Vec::new();
    for checkout in matched_checkouts {
        if checkout_rows.len() >= MAX_CHECKOUT_ROWS {
            break;
        }
        let id = lexical_folder_identity(&checkout.path);
        if !shown_ids.insert(id) {
            continue;
        }
        checkout_rows.push(checkout_row(checkout, home));
    }

    let folder_rows: Vec<PickerRow> = folder_results
        .iter()
        .filter(|candidate| !shown_ids.contains(&lexical_folder_identity(&candidate.path)))
        .map(|candidate| folder_row(candidate, home))
        .collect();

    let mut sections = Vec::new();
    if !recent_rows.is_empty() {
        sections.push(PickerSection {
            label: Some(SECTION_RECENT),
            rows: recent_rows,
        });
    }
    if !checkout_rows.is_empty() {
        sections.push(PickerSection {
            label: Some(SECTION_ON_THIS_COMPUTER),
            rows: checkout_rows,
        });
    }
    if !folder_rows.is_empty() {
        sections.push(PickerSection {
            label: Some(SECTION_FOLDERS),
            rows: folder_rows,
        });
    }
    sections
}

/// Whether `query` is handled as a path-completion query rather than a
/// sectioned name query, taking into account the `owner/repo` checkout rule.
#[must_use]
pub fn is_workspace_path_query(query: &str, checkouts: &[Checkout], home: Option<&Path>) -> bool {
    resolve_query_mode(query.trim(), checkouts, home).is_none()
}

/// Format the right-aligned metadata text (`owner/repo · branch`) for a local
/// Git checkout row, including only the parts that exist.
#[must_use]
pub fn format_checkout_meta(remote: Option<&RemoteName>, branch: Option<&str>) -> String {
    let remote_part = remote.map(RemoteName::owner_repo).filter(|value| !value.is_empty());
    let branch_part = branch.map(str::trim).filter(|value| !value.is_empty());
    match (remote_part, branch_part) {
        (Some(owner_repo), Some(branch_name)) => format!("{owner_repo} · {branch_name}"),
        (Some(owner_repo), None) => owner_repo,
        (None, Some(branch_name)) => branch_name.to_string(),
        (None, None) => String::new(),
    }
}

fn resolve_query_mode<'a>(trimmed: &str, checkouts: &'a [Checkout], home: Option<&Path>) -> Option<Vec<&'a Checkout>> {
    if trimmed.is_empty() {
        return Some(Vec::new());
    }
    if dir_search::resolve_query_path(trimmed).is_some() {
        if is_owner_repo_query(trimmed) {
            // Only the `owner/repo` of the remote makes this text a name query. A match in the
            // path of a checkout does not: `work/billing` stays the typed folder.
            let wanted = trimmed.to_lowercase();
            let matched: Vec<&Checkout> = dir_search::match_checkouts_for_home(trimmed, checkouts, home)
                .into_iter()
                .filter(|checkout| {
                    checkout
                        .remote
                        .as_ref()
                        .is_some_and(|remote| remote.owner_repo().to_lowercase().contains(&wanted))
                })
                .collect();
            if !matched.is_empty() {
                return Some(matched);
            }
        }
        return None;
    }
    Some(dir_search::match_checkouts_for_home(trimmed, checkouts, home))
}

fn is_owner_repo_query(trimmed: &str) -> bool {
    if trimmed.is_empty()
        || trimmed.starts_with(['/', '~', '.', '\\'])
        || trimmed.contains('\\')
        || Path::new(trimmed).is_absolute()
    {
        return false;
    }
    let Some((owner, repo)) = trimmed.split_once('/') else {
        return false;
    };
    !owner.is_empty() && !repo.is_empty() && !repo.contains('/')
}

/// Format the right-aligned metadata text for a recent folder row.
#[must_use]
pub fn format_recent_meta(branch: Option<&str>, is_open: bool, last_used_secs: u64, now_secs: u64) -> String {
    let time_part = if is_open {
        "open now".to_string()
    } else {
        format_relative_time(now_secs, last_used_secs)
    };
    match branch.map(str::trim).filter(|value| !value.is_empty()) {
        Some(branch_name) => format!("{branch_name} · {time_part}"),
        None => time_part,
    }
}

/// Format elapsed seconds between `then_secs` and `now_secs` for the picker.
///
/// Boundaries:
/// - `< 60 s`: `just now`
/// - `< 60 min`: `N min ago`
/// - `< 24 h`: `N h ago`
/// - `< 7 d`: `N d ago`
/// - `< 30 d`: `1 week ago` / `N weeks ago`
/// - `>= 30 d`: `1 month ago` / `N months ago`
#[must_use]
pub fn format_relative_time(now_secs: u64, then_secs: u64) -> String {
    let elapsed = now_secs.saturating_sub(then_secs);
    if elapsed < MINUTE_SECS {
        return "just now".to_string();
    }
    if elapsed < HOUR_SECS {
        let minutes = elapsed / MINUTE_SECS;
        return format!("{minutes} min ago");
    }
    if elapsed < DAY_SECS {
        let hours = elapsed / HOUR_SECS;
        return format!("{hours} h ago");
    }
    if elapsed < WEEK_SECS {
        let days = elapsed / DAY_SECS;
        return format!("{days} d ago");
    }
    if elapsed < MONTH_SECS {
        let weeks = elapsed / WEEK_SECS;
        return if weeks == 1 {
            "1 week ago".to_string()
        } else {
            format!("{weeks} weeks ago")
        };
    }
    let months = (elapsed / MONTH_SECS).max(1);
    if months == 1 {
        "1 month ago".to_string()
    } else {
        format!("{months} months ago")
    }
}

fn recent_row(snapshot: &RecentFolderSnapshot, is_open: bool, now_secs: u64, home: Option<&Path>) -> PickerRow {
    let display_path = dir_search::abbreviate_home_for(&snapshot.entry.path, home);
    let meta = format_recent_meta(
        snapshot.branch.as_deref(),
        is_open,
        snapshot.entry.last_used_secs,
        now_secs,
    );
    PickerRow::Recent {
        path: snapshot.entry.path.clone(),
        name: snapshot.entry.name.clone(),
        display_path,
        meta,
        is_open,
    }
}

fn checkout_row(checkout: &Checkout, home: Option<&Path>) -> PickerRow {
    let display_path = dir_search::abbreviate_home_for(&checkout.path, home);
    let meta = format_checkout_meta(checkout.remote.as_ref(), checkout.branch.as_deref());
    let name = if checkout.name.trim().is_empty() {
        folder_display_name(&checkout.path)
    } else {
        checkout.name.clone()
    };
    PickerRow::Checkout {
        path: checkout.path.clone(),
        name,
        display_path,
        meta,
    }
}

fn folder_row(candidate: &FolderCandidate, home: Option<&Path>) -> PickerRow {
    let display_path = dir_search::abbreviate_home_for(&candidate.path, home);
    let name = folder_display_name(&candidate.path);
    PickerRow::Folder {
        path: candidate.path.clone(),
        name,
        display_path,
        is_project: candidate.is_project,
    }
}

fn matches_all_words(snapshot: &RecentFolderSnapshot, words: &[&str], home: Option<&Path>) -> bool {
    let name_lower = snapshot.entry.name.to_lowercase();
    let path_lower = snapshot.entry.path.to_string_lossy().to_lowercase();
    let abbrev_lower = dir_search::abbreviate_home_for(&snapshot.entry.path, home).to_lowercase();
    words
        .iter()
        .all(|word| name_lower.contains(word) || path_lower.contains(word) || abbrev_lower.contains(word))
}
