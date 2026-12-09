//! Pure, I/O-free model for the home-picker GITHUB section, pasted clone row,
//! and remote clone-step text and state mappings.

use std::path::PathBuf;

use horizon_sync_protocol::{RepoCloneDestinationState, RepoCloneErrorKind, RepoClonePhase};

use crate::sync::{RepoCloneProbeError, RepoCloneRefusalReason, RepoSearchError, RepoSearchRow};

use super::super::child::sanitize_untrusted_text;
use super::super::destination::{DestinationError, DestinationState};
use super::super::job::{CloneError, ClonePhase, CloneProgress};
use super::super::source::{CloneSource, parse_clone_source_with_shorthand};
use super::machine::{DestinationCheckState, clone_error_line};
use super::section::{MAX_GITHUB_ROWS, PastedCloneRow};

const MAX_DISPLAY_TEXT_CHARS: usize = 200;

/// Notice shown when a person pastes a clone source into a home picker whose
/// home or hub does not support `repo-clone-v1`.
pub const HOME_TOO_OLD_CLONE_NOTICE: &str = "This home cannot clone repositories yet. Update the home.";

/// Notice shown in the clone step when the connection to the home drops while
/// a clone runs.
pub const HOME_CLONE_CONNECTION_LOST_NOTICE: &str =
    "The connection to the home is lost. The clone goes on at the home.";

/// Notice shown after reconnecting when a destination probe confirms that the
/// clone finished while disconnected.
pub const HOME_CLONE_RECONNECT_DONE_NOTICE: &str = "The clone finished while disconnected. Open the existing folder.";

/// Notice shown after reconnecting while the clone still runs at the home.
pub const HOME_CLONE_STILL_RUNNING_NOTICE: &str = "The clone still runs at the home.";

/// Notice shown while waiting for the home to confirm cancellation of a
/// running clone.
pub const HOME_CLONE_CANCELLING_NOTICE: &str = "Cancelling clone...";

/// Availability of remote repository cloning for the currently targeted home
/// node in the "New workspace on home" picker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HomeRepoCloneAvailability {
    /// Device has Full access and the hub/home advertise `repo-clone-v1`.
    Available,
    /// Device has Full access, but the hub or home does not support
    /// `repo-clone-v1`.
    OldHomeOrHub,
    /// Device has View and approve access only.
    RoleDenied,
    /// Subscriber is offline or the home node is offline.
    Offline,
}

/// One validated row painted in the GITHUB section of the home workspace
/// picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomeGitHubRepoRow {
    pub source: CloneSource,
    pub owner_repo: String,
    pub description: Option<String>,
    pub is_private: bool,
    pub fork: bool,
    pub local_path: Option<String>,
    pub local_display_path: Option<String>,
}

/// Converts validated home [`RepoSearchRow`] entries into at most
/// [`MAX_GITHUB_ROWS`] picker rows, abbreviating any existing `local_path`
/// against `known_home`. Never touches the local filesystem.
#[must_use]
pub fn home_github_section_rows(rows: &[RepoSearchRow], known_home: Option<&str>) -> Vec<HomeGitHubRepoRow> {
    let mut out = Vec::with_capacity(rows.len().min(MAX_GITHUB_ROWS));
    for row in rows {
        if out.len() >= MAX_GITHUB_ROWS {
            break;
        }
        let Some(source) = parse_clone_source_with_shorthand(&row.name_with_owner, true) else {
            continue;
        };
        let description = sanitize_untrusted_text(&row.description, MAX_DISPLAY_TEXT_CHARS);
        let local_path = row
            .local_path
            .as_deref()
            .map(str::trim)
            .filter(|p| p.starts_with('/'))
            .map(str::to_owned);
        let local_display_path = local_path.as_deref().map(|p| abbreviate_remote_home(p, known_home));
        out.push(HomeGitHubRepoRow {
            owner_repo: source.owner_repo(),
            source,
            description: (!description.is_empty()).then_some(description),
            is_private: row.is_private,
            fork: row.is_fork,
            local_path,
            local_display_path,
        });
    }
    out
}

/// Returns the one-line status text for the home GITHUB section, or `None`
/// when no status line should be shown.
#[must_use]
pub fn home_github_status_line(error: Option<RepoSearchError>, loading: bool) -> Option<String> {
    match error {
        Some(RepoSearchError::Loading) => Some("Loading GitHub repositories on the home...".to_owned()),
        Some(RepoSearchError::GhMissing) => {
            Some("Install GitHub CLI (gh) on the home to list repositories, or paste a Git URL.".to_owned())
        }
        Some(RepoSearchError::GhSignedOut) => {
            Some("Sign in with `gh auth login` on the home to list repositories, or paste a Git URL.".to_owned())
        }
        Some(
            RepoSearchError::GhFailed
            | RepoSearchError::TimedOut
            | RepoSearchError::Unavailable
            | RepoSearchError::Invalid,
        ) => Some("Could not load GitHub repositories on the home.".to_owned()),
        Some(RepoSearchError::HomeTooOld) => Some(HOME_TOO_OLD_CLONE_NOTICE.to_owned()),
        Some(RepoSearchError::HomeOffline) => Some("The home is offline.".to_owned()),
        Some(RepoSearchError::RoleDenied | RepoSearchError::Superseded) => None,
        None => loading.then(|| "Loading GitHub repositories on the home...".to_owned()),
    }
}

/// Returns the single `"Clone <owner/repo> to the home"` row when `query`
/// parses as a valid clone source, or `None` when it does not.
#[must_use]
pub fn home_pasted_clone_row(query: &str, home_folder_matched: bool) -> Option<PastedCloneRow> {
    let source = parse_clone_source_with_shorthand(query, !home_folder_matched)?;
    let owner_repo = source.owner_repo();
    let label = format!("Clone {owner_repo} to the home");
    Some(PastedCloneRow {
        source,
        owner_repo,
        label,
    })
}

/// Returns the dim notice for a pasted clone source when the home or hub is
/// too old for `repo-clone-v1`, or `None` in every other case.
#[must_use]
pub fn home_pasted_old_home_notice(
    query: &str,
    availability: HomeRepoCloneAvailability,
    home_folder_matched: bool,
) -> Option<&'static str> {
    if availability != HomeRepoCloneAvailability::OldHomeOrHub {
        return None;
    }
    parse_clone_source_with_shorthand(query, !home_folder_matched).map(|_| HOME_TOO_OLD_CLONE_NOTICE)
}

/// Abbreviates an absolute path on the home using `~` against `known_home`.
/// Never reads the local `$HOME` environment variable.
#[must_use]
pub fn abbreviate_remote_home(path: &str, known_home: Option<&str>) -> String {
    let Some(home) = known_home.map(|h| h.trim_end_matches('/')).filter(|h| !h.is_empty()) else {
        return path.to_owned();
    };
    if path == home {
        return "~".to_owned();
    }
    if let Some(rest) = path.strip_prefix(home)
        && rest.starts_with('/')
    {
        return format!("~{rest}");
    }
    path.to_owned()
}

/// Expands a leading `~` or `~/` against the home's `known_home`. Never reads
/// the local `$HOME` environment variable.
#[must_use]
pub fn expand_remote_tilde(raw: &str, known_home: Option<&str>) -> PathBuf {
    let trimmed = raw.trim();
    if let Some(home) = known_home.map(|h| h.trim_end_matches('/')).filter(|h| !h.is_empty()) {
        if trimmed == "~" {
            return PathBuf::from(home);
        }
        if let Some(rest) = trimmed.strip_prefix("~/") {
            return PathBuf::from(format!("{home}/{rest}"));
        }
    }
    PathBuf::from(trimmed)
}

/// Maps a wire [`RepoCloneDestinationState`] into the shared
/// [`DestinationCheckState`] used by `CloneStep`.
#[must_use]
pub fn map_remote_destination_state(source: &CloneSource, state: RepoCloneDestinationState) -> DestinationCheckState {
    match state {
        RepoCloneDestinationState::Free => DestinationCheckState::Checked(DestinationState::Free),
        RepoCloneDestinationState::EmptyFolder => DestinationCheckState::Checked(DestinationState::EmptyFolder),
        RepoCloneDestinationState::ExistingSameRepo => {
            DestinationCheckState::Checked(DestinationState::ExistingCheckoutOf(source.clone()))
        }
        RepoCloneDestinationState::ExistingOtherRepo => DestinationCheckState::ExistingOtherRepo,
        RepoCloneDestinationState::Occupied => DestinationCheckState::Checked(DestinationState::Occupied),
        RepoCloneDestinationState::InvalidPath => DestinationCheckState::Invalid(DestinationError::InvalidName),
        RepoCloneDestinationState::Unspecified => {
            DestinationCheckState::Error("Could not check folder on the home.".to_owned())
        }
    }
}

/// Returns the user-facing status text for a [`RepoCloneDestinationState`], or
/// `None` when the destination is free.
#[must_use]
pub fn remote_destination_state_reason(state: RepoCloneDestinationState) -> Option<String> {
    match state {
        RepoCloneDestinationState::Free => None,
        RepoCloneDestinationState::EmptyFolder => Some("Folder exists and is empty. Ready to clone.".to_owned()),
        RepoCloneDestinationState::ExistingSameRepo => {
            Some("This repository is already cloned here. Open the existing folder instead.".to_owned())
        }
        RepoCloneDestinationState::ExistingOtherRepo => {
            Some("Folder already holds another repository. Choose a different folder.".to_owned())
        }
        RepoCloneDestinationState::Occupied => {
            Some("Folder already exists and is not empty. Choose a different folder.".to_owned())
        }
        RepoCloneDestinationState::InvalidPath => Some("Folder name is not valid.".to_owned()),
        RepoCloneDestinationState::Unspecified => Some("Could not check folder on the home.".to_owned()),
    }
}

/// Maps a [`RepoCloneProbeError`] into a one-line user-facing message, or
/// `None` when the probe was superseded by a newer one.
#[must_use]
pub fn map_remote_probe_error(err: RepoCloneProbeError) -> Option<String> {
    match err {
        RepoCloneProbeError::InvalidSource => Some("Repository address is not valid.".to_owned()),
        RepoCloneProbeError::HomeOffline => Some("The home is offline.".to_owned()),
        RepoCloneProbeError::HomeTooOld => Some(HOME_TOO_OLD_CLONE_NOTICE.to_owned()),
        RepoCloneProbeError::RoleDenied => Some("This device can view and approve only.".to_owned()),
        RepoCloneProbeError::Unavailable | RepoCloneProbeError::TimedOut => {
            Some("The home did not answer. Try again.".to_owned())
        }
        RepoCloneProbeError::Invalid => Some("Folder path is not valid.".to_owned()),
        RepoCloneProbeError::Superseded => None,
    }
}

/// Converts wire progress fields into a shared [`CloneProgress`].
#[must_use]
pub fn map_remote_progress(phase: Option<RepoClonePhase>, percent: Option<u32>) -> Option<CloneProgress> {
    let phase = match phase? {
        RepoClonePhase::CountingObjects => ClonePhase::CountingObjects,
        RepoClonePhase::CompressingObjects => ClonePhase::CompressingObjects,
        RepoClonePhase::ReceivingObjects => ClonePhase::ReceivingObjects,
        RepoClonePhase::ResolvingDeltas => ClonePhase::ResolvingDeltas,
        RepoClonePhase::UpdatingFiles => ClonePhase::UpdatingFiles,
        RepoClonePhase::Unspecified => return None,
    };
    let percent = percent.map(|p| u8::try_from(p.min(100)).unwrap_or(100));
    Some(CloneProgress { phase, percent })
}

/// Converts a wire [`RepoCloneErrorKind`] and optional `detail` into the
/// shared [`CloneError`]. `detail` is kept only for `Other` and sanitized to
/// one bounded line.
#[must_use]
pub fn map_remote_clone_error(kind: RepoCloneErrorKind, detail: Option<&str>) -> CloneError {
    match kind {
        RepoCloneErrorKind::AuthRequired => CloneError::AuthRequired,
        RepoCloneErrorKind::NotFound => CloneError::NotFound,
        RepoCloneErrorKind::DestinationExists => CloneError::DestinationExists,
        RepoCloneErrorKind::Network => CloneError::Network,
        RepoCloneErrorKind::Other => {
            let clean = detail
                .map(|d| sanitize_untrusted_text(d, MAX_DISPLAY_TEXT_CHARS))
                .unwrap_or_default();
            CloneError::Other(clean)
        }
        RepoCloneErrorKind::Unspecified => CloneError::Other(String::new()),
    }
}

/// Returns the one-line user-facing message for a clone that failed on a
/// home. The texts name the home, because the person must act there.
#[must_use]
pub fn remote_clone_error_line(error: &CloneError) -> String {
    match error {
        CloneError::AuthRequired => "Authentication failed on the home. Sign in with `gh auth login` on the home, \
             or check its Git credentials and SSH keys."
            .to_owned(),
        CloneError::Network => {
            "The home could not reach the remote host. Check the network connection of the home.".to_owned()
        }
        other => clone_error_line(other),
    }
}

/// Returns the one-line user-facing message for a remote clone refusal.
#[must_use]
pub fn remote_refusal_message(
    refusal: RepoCloneRefusalReason,
    destination_state: Option<RepoCloneDestinationState>,
) -> String {
    match refusal {
        RepoCloneRefusalReason::Busy => {
            "The home already runs a clone. Wait for it to finish and try again.".to_owned()
        }
        RepoCloneRefusalReason::Destination => destination_state
            .and_then(remote_destination_state_reason)
            .unwrap_or_else(|| {
                "Destination folder is not available for cloning. Choose a different folder.".to_owned()
            }),
        RepoCloneRefusalReason::RoleDenied => "This device can view and approve only.".to_owned(),
        RepoCloneRefusalReason::HomeTooOld => HOME_TOO_OLD_CLONE_NOTICE.to_owned(),
        RepoCloneRefusalReason::HomeOffline => "The home is offline. Try again when the home is connected.".to_owned(),
        RepoCloneRefusalReason::Unavailable => "The home cannot clone right now. Try again.".to_owned(),
        RepoCloneRefusalReason::InvalidSource => "Repository address is not valid.".to_owned(),
        RepoCloneRefusalReason::Invalid => "The clone request was rejected by the home.".to_owned(),
    }
}

/// Returns `true` when retrying the same destination makes sense after a
/// remote clone refusal.
#[must_use]
pub const fn remote_refusal_can_retry(refusal: RepoCloneRefusalReason) -> bool {
    matches!(
        refusal,
        RepoCloneRefusalReason::Busy | RepoCloneRefusalReason::HomeOffline | RepoCloneRefusalReason::Unavailable
    )
}

/// Derives a workspace name from a remote destination path, falling back to
/// `source.repo`.
#[must_use]
pub fn remote_workspace_name(destination: &str, source: &CloneSource) -> String {
    let trimmed = destination.trim_end_matches('/');
    if let Some(last) = trimmed.rsplit('/').next()
        && !last.is_empty()
    {
        return last.to_owned();
    }
    source.repo.clone()
}
