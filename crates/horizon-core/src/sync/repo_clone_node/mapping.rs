//! Exhaustive wire mappings for home-side `repo-clone-v1` search and probe.

use horizon_sync_protocol::{
    MAX_REPO_DESCRIPTION_CHARS, RepoCloneDestinationState, RepoSearchRow, RepoSearchStatus, sanitize_label,
    validate_folder_abs_path,
};

use crate::dir_search::Checkout;
#[cfg(test)]
use crate::repo_clone::GhStatus;
use crate::repo_clone::{
    CloneSource, DestinationError, DestinationState, GhError, GhRepo, same_clone_source, source_matches_remote,
};

/// Exhaustive mapping from [`check_destination`](crate::repo_clone::check_destination) output
/// to the wire [`RepoCloneDestinationState`].
#[must_use]
pub(crate) fn map_destination_state(
    source: &CloneSource,
    result: &Result<DestinationState, DestinationError>,
) -> RepoCloneDestinationState {
    match result {
        Ok(DestinationState::Free) => RepoCloneDestinationState::Free,
        Ok(DestinationState::EmptyFolder) => RepoCloneDestinationState::EmptyFolder,
        Ok(DestinationState::ExistingCheckoutOf(existing)) => {
            if same_clone_source(source, existing) {
                RepoCloneDestinationState::ExistingSameRepo
            } else {
                RepoCloneDestinationState::ExistingOtherRepo
            }
        }
        Ok(DestinationState::Occupied) => RepoCloneDestinationState::Occupied,
        Err(
            DestinationError::NotAbsolute
            | DestinationError::InvalidName
            | DestinationError::InsideGitDir
            | DestinationError::ParentNotDirectory
            | DestinationError::ParentNotCreatable
            | DestinationError::Io(_),
        ) => RepoCloneDestinationState::InvalidPath,
    }
}

/// Maps a [`GhError`] from repository listing to its wire [`RepoSearchStatus`].
#[must_use]
pub(crate) const fn map_gh_error(error: &GhError) -> RepoSearchStatus {
    match error {
        GhError::NotInstalled => RepoSearchStatus::GhMissing,
        GhError::NotSignedIn => RepoSearchStatus::GhSignedOut,
        GhError::TimedOut
        | GhError::OutputTooLarge
        | GhError::InvalidJson
        | GhError::Cancelled
        | GhError::CommandFailed(_) => RepoSearchStatus::GhFailed,
    }
}

/// Maps a [`GhStatus`] probe result to its wire [`RepoSearchStatus`].
#[cfg(test)]
#[must_use]
pub(crate) const fn map_gh_status(status: &GhStatus) -> RepoSearchStatus {
    match status {
        GhStatus::Ready => RepoSearchStatus::Ok,
        GhStatus::NotInstalled => RepoSearchStatus::GhMissing,
        GhStatus::NotSignedIn => RepoSearchStatus::GhSignedOut,
        GhStatus::Unknown(_) => RepoSearchStatus::GhFailed,
    }
}

/// Converts a listed [`GhRepo`] into a wire [`RepoSearchRow`], attaching the home's
/// matching checkout path when one is indexed and valid for the wire.
#[must_use]
pub(crate) fn build_search_row(repo: &GhRepo, checkouts: &[Checkout]) -> RepoSearchRow {
    let local_path = checkouts
        .iter()
        .find(|checkout| {
            checkout
                .remote
                .as_ref()
                .is_some_and(|remote| source_matches_remote(&repo.source, remote))
        })
        .and_then(|checkout| checkout.path.to_str())
        .filter(|path| validate_folder_abs_path(path, "repo_search_row.local_path").is_ok())
        .map(str::to_owned)
        .unwrap_or_default();

    RepoSearchRow {
        name_with_owner: repo.source.owner_repo(),
        description: sanitize_label(repo.description.as_deref().unwrap_or(""), MAX_REPO_DESCRIPTION_CHARS),
        is_private: repo.is_private,
        is_fork: repo.fork,
        local_path,
    }
}
