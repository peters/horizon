//! Pure, I/O-free model for the GitHub section and clone step of the New
//! workspace picker.
//!
//! This module computes GitHub rows, pasted clone rows, section status text,
//! default clone roots, and clone-step state transitions. It performs no
//! filesystem, process, or network I/O, with one exception that is named so:
//! [`suggested_clone_root`] examines folders and runs on a worker. The caller executes emitted
//! [`CloneEffect`] values on worker threads and feeds results back as
//! [`CloneStepEvent`] values.

mod machine;
mod remote;
mod section;

use std::path::{Path, PathBuf};

use crate::dir_search::{Checkout, RemoteName};

use super::destination::{default_destination, suggest_clone_root};
use super::source::{CloneSource, DEFAULT_GITHUB_HOST};

pub use machine::{
    CloneEffect, CloneStep, CloneStepEvent, ConfirmAction, DestinationCheckState, can_retry_clone_error,
    clone_error_line, confirm_action_label, destination_reason, progress_label, step_title,
};
pub use remote::{
    HOME_CLONE_CANCELLING_NOTICE, HOME_CLONE_CONNECTION_LOST_NOTICE, HOME_CLONE_RECONNECT_DONE_NOTICE,
    HOME_CLONE_STILL_RUNNING_NOTICE, HOME_TOO_OLD_CLONE_NOTICE, HomeGitHubRepoRow, HomeRepoCloneAvailability,
    abbreviate_remote_home, home_github_section_rows, home_github_status_line,
    home_pasted_clone_row, home_pasted_old_home_notice, map_remote_clone_error, map_remote_destination_state,
    map_remote_probe_error, map_remote_progress, remote_clone_error_line, remote_destination_state_reason,
    remote_refusal_can_retry, remote_refusal_message, remote_workspace_name,
};
pub use section::{
    GitHubRepoRow, GitHubSectionStatus, MAX_GITHUB_ROWS, PastedCloneRow, github_section_rows, github_section_status,
    pasted_clone_row,
};

/// Returns `true` when two parsed repository identities name the same
/// repository on the same host.
///
/// Hosts always compare without ASCII case, a single trailing `.git` suffix on
/// the repository name is ignored, and `github.com` owner and repository names
/// compare without ASCII case. Non-GitHub hosts compare owner and repository
/// names with exact case.
#[must_use]
pub fn same_remote_repo(host_a: &str, owner_a: &str, repo_a: &str, host_b: &str, owner_b: &str, repo_b: &str) -> bool {
    if !host_a.eq_ignore_ascii_case(host_b) {
        return false;
    }
    let clean_repo_a = strip_ascii_git_suffix(repo_a);
    let clean_repo_b = strip_ascii_git_suffix(repo_b);

    if host_a.eq_ignore_ascii_case(DEFAULT_GITHUB_HOST) {
        owner_a.eq_ignore_ascii_case(owner_b) && clean_repo_a.eq_ignore_ascii_case(clean_repo_b)
    } else {
        owner_a == owner_b && clean_repo_a == clean_repo_b
    }
}

/// Returns `true` when a [`CloneSource`] and a local checkout's [`RemoteName`]
/// refer to the same repository on the same host.
#[must_use]
pub fn source_matches_remote(source: &CloneSource, remote: &RemoteName) -> bool {
    same_remote_repo(
        &source.host,
        &source.owner,
        &source.repo,
        &remote.host,
        &remote.owner,
        &remote.repo,
    )
}

/// Returns `true` when two [`CloneSource`] values refer to the same repository
/// on the same host under [`same_remote_repo`] rules.
#[must_use]
pub fn same_clone_source(a: &CloneSource, b: &CloneSource) -> bool {
    same_remote_repo(&a.host, &a.owner, &a.repo, &b.host, &b.owner, &b.repo)
}

/// Chooses the default parent folder for a new clone, with no file system access.
///
/// Prefers `last_clone_root` from an earlier clone in this run when it is a
/// non-empty absolute path; otherwise the result is `suggested_root`, which the
/// caller gets from [`suggested_clone_root`] on a worker thread.
#[must_use]
pub fn choose_clone_root(last_clone_root: Option<&Path>, suggested_root: &Path) -> PathBuf {
    if let Some(root) = last_clone_root
        && !root.as_os_str().is_empty()
        && root.is_absolute()
    {
        return root.to_path_buf();
    }
    suggested_root.to_path_buf()
}

/// Suggests a clone root from the local checkouts and the home folder.
///
/// This is the one function of the flow that reads the file system: it examines
/// a small set of folders below `home` through [`suggest_clone_root`]. Call it
/// on a worker thread, never on the UI thread, and give its result to
/// [`choose_clone_root`].
#[must_use]
pub fn suggested_clone_root(local_checkouts: &[Checkout], home: &Path) -> PathBuf {
    suggest_clone_root(
        local_checkouts.iter().filter_map(|checkout| checkout.path.parent()),
        home,
    )
}

/// Computes the default clone destination `<clone_root>/<repo>` using
/// [`choose_clone_root`], with no file system access.
#[must_use]
pub fn default_clone_destination(
    source: &CloneSource,
    last_clone_root: Option<&Path>,
    suggested_root: &Path,
) -> PathBuf {
    let root = choose_clone_root(last_clone_root, suggested_root);
    default_destination(source, &root)
}

/// Extracts the parent clone root to remember for subsequent clones in this
/// run from a completed clone destination path.
#[must_use]
pub fn clone_root_from_destination(destination: &Path) -> Option<PathBuf> {
    destination
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty() && parent.is_absolute())
        .map(Path::to_path_buf)
}

/// Turns the text of the destination field into a path, with no file system access.
///
/// - `~` and `~/...` expand against `home` when it is known.
/// - An absolute path stays as it is.
/// - Other text, such as `accesspad` or `team/accesspad`, is a path below `base_folder`, the
///   folder of the suggested destination.
///
/// The result is not checked: `check_destination` refuses `..`, a `.git` folder, an empty
/// name, and a path that stays relative (empty text, `~name`, or `~` when `home` is unknown).
#[must_use]
pub fn resolve_destination_input(raw: &str, base_folder: &Path, home: Option<&Path>) -> PathBuf {
    let text = raw.trim();
    if text.is_empty() {
        return PathBuf::new();
    }
    if let Some(rest) = text.strip_prefix('~') {
        let below_home = rest.strip_prefix('/').map(|tail| tail.trim_start_matches('/'));
        return match (home, rest.is_empty(), below_home) {
            (Some(home), true, _) | (Some(home), false, Some("")) => home.to_path_buf(),
            (Some(home), false, Some(tail)) => home.join(tail),
            _ => PathBuf::from(text),
        };
    }
    let path = Path::new(text);
    if path.is_absolute() || !base_folder.is_absolute() {
        path.to_path_buf()
    } else {
        base_folder.join(path)
    }
}

fn strip_ascii_git_suffix(repo: &str) -> &str {
    const SUFFIX: &str = ".git";
    // `get` gives `None` when the split is inside a character, so a name that is not ASCII
    // cannot cause a panic.
    let Some(split) = repo.len().checked_sub(SUFFIX.len()) else {
        return repo;
    };
    match (repo.get(..split), repo.get(split..)) {
        (Some(name), Some(suffix)) if suffix.eq_ignore_ascii_case(SUFFIX) => name,
        _ => repo,
    }
}
