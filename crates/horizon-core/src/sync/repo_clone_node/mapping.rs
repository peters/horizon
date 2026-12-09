//! Exhaustive wire mappings and event builders for home-side `repo-clone-v1`.

use horizon_sync_protocol::{
    MAX_REPO_CLONE_ERROR_DETAIL_CHARS, MAX_REPO_DESCRIPTION_CHARS, RepoCloneDestinationState, RepoCloneErrorKind,
    RepoCloneEvent, RepoClonePhase, RepoCloneState, RepoSearchRow, RepoSearchStatus, sanitize_label,
    validate_folder_abs_path, validate_sync_id,
};

use crate::dir_search::Checkout;
#[cfg(test)]
use crate::repo_clone::GhStatus;
use crate::repo_clone::{
    CloneError, ClonePhase, CloneProgress, CloneSource, DestinationError, DestinationState, GhError, GhRepo,
    clone_error_line, same_clone_source, source_matches_remote,
};

/// Exhaustive mapping from [`check_destination`](crate::repo_clone::check_destination) output
/// to the wire [`RepoCloneDestinationState`], shared by probe and start.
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

/// Maps a [`ClonePhase`] from the clone engine to the wire [`RepoClonePhase`].
#[must_use]
pub(crate) const fn map_clone_phase(phase: ClonePhase) -> RepoClonePhase {
    match phase {
        ClonePhase::CountingObjects => RepoClonePhase::CountingObjects,
        ClonePhase::CompressingObjects => RepoClonePhase::CompressingObjects,
        ClonePhase::ReceivingObjects => RepoClonePhase::ReceivingObjects,
        ClonePhase::ResolvingDeltas => RepoClonePhase::ResolvingDeltas,
        ClonePhase::UpdatingFiles => RepoClonePhase::UpdatingFiles,
    }
}

/// Maps a non-cancelled [`CloneError`] to `(RepoCloneErrorKind, error_detail)`.
///
/// Returns `None` for [`CloneError::Cancelled`], which emits `RepoCloneState::Cancelled` instead.
/// `error_detail` is populated only for `Other` using the sanitized single-line `clone_error_line`.
#[must_use]
pub(crate) fn map_clone_error(error: &CloneError) -> Option<(RepoCloneErrorKind, String)> {
    match error {
        CloneError::Cancelled => None,
        CloneError::AuthRequired => Some((RepoCloneErrorKind::AuthRequired, String::new())),
        CloneError::NotFound => Some((RepoCloneErrorKind::NotFound, String::new())),
        CloneError::DestinationExists => Some((RepoCloneErrorKind::DestinationExists, String::new())),
        CloneError::Network => Some((RepoCloneErrorKind::Network, String::new())),
        CloneError::Other(_) => {
            let detail = sanitize_label(&clone_error_line(error), MAX_REPO_CLONE_ERROR_DETAIL_CHARS);
            Some((RepoCloneErrorKind::Other, detail))
        }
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

#[must_use]
pub(crate) fn started_event(node_id: &str, request_id: u64, destination: &str) -> RepoCloneEvent {
    RepoCloneEvent {
        node_id: node_id.to_owned(),
        request_id,
        state: RepoCloneState::Started as i32,
        destination: destination.to_owned(),
        ..RepoCloneEvent::default()
    }
}

#[must_use]
pub(crate) fn progress_event(
    node_id: &str,
    request_id: u64,
    destination: &str,
    progress: Option<CloneProgress>,
    stalled: bool,
) -> RepoCloneEvent {
    let (phase, percent) = match progress {
        Some(update) => (
            map_clone_phase(update.phase) as i32,
            update.percent.map(|pct| u32::from(pct.min(100))),
        ),
        None => (RepoClonePhase::Unspecified as i32, None),
    };
    RepoCloneEvent {
        node_id: node_id.to_owned(),
        request_id,
        state: RepoCloneState::Progress as i32,
        phase,
        percent,
        stalled,
        destination: destination.to_owned(),
        ..RepoCloneEvent::default()
    }
}

#[must_use]
pub(crate) fn done_event(
    node_id: &str,
    request_id: u64,
    destination: &str,
    workspace_id: Option<&str>,
) -> RepoCloneEvent {
    let valid_ws_id = workspace_id
        .filter(|id| !id.is_empty() && validate_sync_id(id, "repo_clone_event.workspace_id").is_ok())
        .map(str::to_owned)
        .unwrap_or_default();
    RepoCloneEvent {
        node_id: node_id.to_owned(),
        request_id,
        state: RepoCloneState::Done as i32,
        destination: destination.to_owned(),
        workspace_id: valid_ws_id,
        ..RepoCloneEvent::default()
    }
}

#[must_use]
pub(crate) fn failed_event(
    node_id: &str,
    request_id: u64,
    destination: &str,
    error: RepoCloneErrorKind,
    error_detail: String,
) -> RepoCloneEvent {
    RepoCloneEvent {
        node_id: node_id.to_owned(),
        request_id,
        state: RepoCloneState::Failed as i32,
        error: error as i32,
        error_detail,
        destination: destination.to_owned(),
        ..RepoCloneEvent::default()
    }
}

#[must_use]
pub(crate) fn cancelled_event(node_id: &str, request_id: u64, destination: &str) -> RepoCloneEvent {
    RepoCloneEvent {
        node_id: node_id.to_owned(),
        request_id,
        state: RepoCloneState::Cancelled as i32,
        destination: destination.to_owned(),
        ..RepoCloneEvent::default()
    }
}
