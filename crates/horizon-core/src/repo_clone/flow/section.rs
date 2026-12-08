//! Pure builders for the GITHUB section rows, pasted clone row, and section
//! status line of the New workspace picker.

use std::path::PathBuf;

use crate::dir_search::Checkout;

use super::super::child::sanitize_untrusted_text;
use super::super::github::{GhError, GhListResult, GhRepo, GhStatus, match_repos};
use super::super::source::{CloneSource, parse_clone_source_with_shorthand};
use super::{same_clone_source, source_matches_remote};

/// Maximum number of GitHub repository rows shown in the GITHUB section.
pub const MAX_GITHUB_ROWS: usize = 8;

const MAX_STATUS_REASON_CHARS: usize = 200;

/// One row painted in the GITHUB section of the New workspace picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubRepoRow {
    pub source: CloneSource,
    pub owner_repo: String,
    pub description: Option<String>,
    pub is_private: bool,
    pub archived: bool,
    pub fork: bool,
}

/// One "Clone <owner/repo>" row offered when the query text is a valid clone
/// source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PastedCloneRow {
    pub source: CloneSource,
    pub owner_repo: String,
    pub label: String,
}

/// Status of the GITHUB section derived from `gh` auth status and the listing
/// result.
///
/// A pasted Git URL works in every one of these states because `git` clones it
/// directly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitHubSectionStatus {
    /// `gh` is not installed on this computer.
    NotInstalled,
    /// `gh` is installed but not signed in (`gh auth login` is needed).
    NotSignedIn,
    /// Repository list is currently loading on a worker thread.
    Loading,
    /// Repository list failed to load (carries a sanitized reason).
    Failed(String),
    /// Repository list is ready.
    Ready,
}

impl GitHubSectionStatus {
    /// Returns `true` when the GitHub repository list is ready.
    #[must_use]
    pub const fn is_ready(&self) -> bool {
        matches!(self, Self::Ready)
    }

    /// Returns the status line text to paint in the GITHUB section, or `None`
    /// when the list is ready.
    #[must_use]
    pub fn line(&self) -> Option<String> {
        match self {
            Self::NotInstalled => {
                Some("Install GitHub CLI (gh) to list your repositories, or paste a Git URL.".to_owned())
            }
            Self::NotSignedIn => {
                Some("Sign in with `gh auth login` to list your repositories, or paste a Git URL.".to_owned())
            }
            Self::Loading => Some("Loading GitHub repositories...".to_owned()),
            Self::Failed(reason) => {
                let clean = sanitize_untrusted_text(reason, MAX_STATUS_REASON_CHARS);
                if clean.is_empty() {
                    Some("Could not load GitHub repositories.".to_owned())
                } else {
                    Some(format!("Could not load GitHub repositories: {clean}"))
                }
            }
            Self::Ready => None,
        }
    }
}

/// Builds up to [`MAX_GITHUB_ROWS`] rows for the GITHUB section from the
/// current query, listed [`GhRepo`] items, local [`Checkout`] entries, and
/// recent folder paths.
///
/// Uses [`match_repos`] for local ranking and omits any repository that already
/// has a local checkout with the same `owner/repo` on the same host (those show
/// under ON THIS COMPUTER or RECENT instead). `recent_paths` is accepted for
/// section-builder parity; matching is done only through validated checkout
/// remotes, never by guessing from bare folder names.
#[must_use]
pub fn github_section_rows(
    query: &str,
    repos: &[GhRepo],
    local_checkouts: &[Checkout],
    _recent_paths: &[PathBuf],
) -> Vec<GitHubRepoRow> {
    let mut rows: Vec<GitHubRepoRow> = Vec::new();
    for repo in match_repos(query, repos) {
        if rows.len() >= MAX_GITHUB_ROWS {
            break;
        }
        let has_local_checkout = local_checkouts.iter().any(|checkout| {
            checkout
                .remote
                .as_ref()
                .is_some_and(|remote| source_matches_remote(&repo.source, remote))
        });
        if has_local_checkout {
            continue;
        }
        if rows
            .iter()
            .any(|existing| same_clone_source(&existing.source, &repo.source))
        {
            continue;
        }
        rows.push(GitHubRepoRow {
            owner_repo: repo.source.owner_repo(),
            source: repo.source.clone(),
            description: repo.description.clone(),
            is_private: repo.is_private,
            archived: repo.archived,
            fork: repo.fork,
        });
    }
    rows
}

/// Returns the single `"Clone <owner/repo>"` row when `query` parses as a valid
/// clone source, or `None` when it does not.
///
/// Explicit URLs (`https://...`, `git@...:...`, `ssh://...`) and pasted
/// `git clone` / `gh repo clone` commands are always accepted when valid.
/// Bare `owner/repo` shorthand is accepted only when `local_checkout_matched`
/// is `false`. Invalid text returns `None` with no error text.
#[must_use]
pub fn pasted_clone_row(query: &str, local_checkout_matched: bool) -> Option<PastedCloneRow> {
    let source = parse_clone_source_with_shorthand(query, !local_checkout_matched)?;
    let owner_repo = source.owner_repo();
    let label = format!("Clone {owner_repo}");
    Some(PastedCloneRow {
        source,
        owner_repo,
        label,
    })
}

/// Derives the [`GitHubSectionStatus`] from the `gh` status probe and the
/// repository listing result.
#[must_use]
pub fn github_section_status(gh_status: Option<&GhStatus>, list_result: Option<&GhListResult>) -> GitHubSectionStatus {
    match list_result {
        Some(Ok(_)) => GitHubSectionStatus::Ready,
        Some(Err(GhError::NotInstalled)) => GitHubSectionStatus::NotInstalled,
        Some(Err(GhError::NotSignedIn)) => GitHubSectionStatus::NotSignedIn,
        Some(Err(error)) => GitHubSectionStatus::Failed(format_gh_error(error)),
        None => match gh_status {
            Some(GhStatus::NotInstalled) => GitHubSectionStatus::NotInstalled,
            Some(GhStatus::NotSignedIn) => GitHubSectionStatus::NotSignedIn,
            Some(GhStatus::Unknown(reason)) => {
                let clean = sanitize_untrusted_text(reason, MAX_STATUS_REASON_CHARS);
                if clean.is_empty() {
                    GitHubSectionStatus::Failed("Could not check GitHub CLI status".to_owned())
                } else {
                    GitHubSectionStatus::Failed(clean)
                }
            }
            Some(GhStatus::Ready) | None => GitHubSectionStatus::Loading,
        },
    }
}

fn format_gh_error(error: &GhError) -> String {
    match error {
        GhError::NotInstalled => "gh is not installed".to_owned(),
        GhError::NotSignedIn => "gh is not signed in".to_owned(),
        GhError::TimedOut => "request timed out".to_owned(),
        GhError::OutputTooLarge => "response exceeded size limit".to_owned(),
        GhError::InvalidJson => "response could not be read".to_owned(),
        GhError::Cancelled => "request was cancelled".to_owned(),
        GhError::CommandFailed(reason) => {
            let clean = sanitize_untrusted_text(reason, MAX_STATUS_REASON_CHARS);
            if clean.is_empty() {
                "gh command failed".to_owned()
            } else {
                clean
            }
        }
    }
}
