//! Pure state machine and display text helpers for the clone step of the New
//! workspace picker.

use std::path::{Path, PathBuf};

use super::super::child::sanitize_untrusted_text;
use super::super::destination::{DestinationError, DestinationState};
use super::super::job::{CloneError, CloneEvent, ClonePhase, CloneProgress};
use super::super::source::CloneSource;
use super::{default_clone_destination, same_clone_source};

const MAX_DISPLAY_ERROR_CHARS: usize = 200;

/// Status of the destination check for the current path in [`CloneStep::Confirm`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DestinationCheckState {
    /// A worker thread is inspecting the current destination path.
    Checking,
    /// A remote home has not yet suggested the first destination, and the
    /// person has not edited the destination.
    AwaitingSuggestion,
    /// The worker thread finished inspecting the current destination path.
    Checked(DestinationState),
    /// The remote destination holds a different repository whose name is not reported.
    ExistingOtherRepo,
    /// The destination path failed validation or could not be inspected.
    Invalid(DestinationError),
    /// A remote probe failed with a sanitized one-line error message.
    Error(String),
}

/// Primary confirm action available in [`CloneStep::Confirm`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfirmAction {
    /// Start cloning the repository into the chosen folder.
    Clone,
    /// Open the existing local checkout of the same repository instead of cloning.
    OpenExisting,
}

/// State of the clone step in the New workspace picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloneStep {
    /// Reviewing and optionally editing the destination folder before cloning.
    Confirm {
        source: CloneSource,
        destination: PathBuf,
        destination_state: DestinationCheckState,
    },
    /// Clone is running on a worker thread.
    Cloning {
        source: CloneSource,
        destination: PathBuf,
        progress: Option<CloneProgress>,
        stalled: bool,
    },
    /// Clone finished (or an existing checkout was confirmed) and is ready to open.
    Done { source: CloneSource, path: PathBuf },
    /// Clone failed with a typed error.
    Failed {
        source: CloneSource,
        destination: PathBuf,
        error: CloneError,
        can_retry: bool,
    },
    /// Clone step was cancelled by the user or by a cancelled job.
    Cancelled { source: CloneSource, destination: PathBuf },
}

/// Events fed into [`CloneStep::handle`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloneStepEvent {
    /// The user edited the destination path in the confirm step.
    EditDestination(PathBuf),
    /// A worker finished running `check_destination` for `path`.
    DestinationChecked {
        path: PathBuf,
        result: Result<DestinationState, DestinationError>,
    },
    /// A remote home finished probing a destination (or suggesting the initial one).
    RemoteDestinationProbed {
        destination: PathBuf,
        state: DestinationCheckState,
        fill_destination: bool,
    },
    /// The user confirmed the current destination (Clone or Open existing folder).
    Confirm,
    /// The user cancelled the confirm step or the running clone.
    Cancel,
    /// The user asked to retry after a retryable failure.
    Retry,
    /// The user returned from a failed or cancelled state to edit the destination.
    BackToConfirm,
    /// A [`CloneEvent`] arrived from the running clone worker.
    Clone(CloneEvent),
    /// A remote clone failed or was refused with an explicit retry policy.
    RemoteFailed { error: CloneError, can_retry: bool },
}

/// Side effect requested by [`CloneStep`] for the caller to run off the UI
/// thread (or open as a workspace).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloneEffect {
    /// Run `check_destination` on a worker thread for this path.
    CheckDestination(PathBuf),
    /// Start a `CloneJob` on a worker thread for this source and destination.
    StartClone { source: CloneSource, destination: PathBuf },
    /// Call `CloneJob::cancel` on the active clone handle.
    CancelClone,
    /// Open the finished or existing repository folder as a workspace.
    OpenWorkspace(PathBuf),
}

impl CloneStep {
    /// Enters the confirm step for `source` and `destination`, returning the
    /// initial state and the [`CloneEffect::CheckDestination`] effect to run on
    /// a worker thread.
    #[must_use]
    pub fn start_confirm(source: CloneSource, destination: PathBuf) -> (Self, CloneEffect) {
        let effect = CloneEffect::CheckDestination(destination.clone());
        let step = Self::Confirm {
            source,
            destination,
            destination_state: DestinationCheckState::Checking,
        };
        (step, effect)
    }

    /// Enters the confirm step using [`default_clone_destination`] to pick the
    /// initial destination path.
    #[must_use]
    pub fn start_confirm_for_root(
        source: CloneSource,
        last_clone_root: Option<&Path>,
        suggested_root: &Path,
    ) -> (Self, CloneEffect) {
        let destination = default_clone_destination(&source, last_clone_root, suggested_root);
        Self::start_confirm(source, destination)
    }

    /// Enters the confirm step for a remote home where the initial probe
    /// suggests the destination folder.
    #[must_use]
    pub fn start_confirm_remote(source: CloneSource) -> (Self, CloneEffect) {
        let (mut step, effect) = Self::start_confirm(source, PathBuf::new());
        if let Self::Confirm { destination_state, .. } = &mut step {
            *destination_state = DestinationCheckState::AwaitingSuggestion;
        }
        (step, effect)
    }

    /// Returns the [`CloneSource`] targeted by this step.
    #[must_use]
    pub const fn source(&self) -> &CloneSource {
        match self {
            Self::Confirm { source, .. }
            | Self::Cloning { source, .. }
            | Self::Done { source, .. }
            | Self::Failed { source, .. }
            | Self::Cancelled { source, .. } => source,
        }
    }

    /// Returns the primary confirm action available in [`Self::Confirm`], or
    /// `None` when the step is not in confirm or the destination blocks confirm.
    #[must_use]
    pub fn confirm_action(&self) -> Option<ConfirmAction> {
        let Self::Confirm {
            source,
            destination_state,
            ..
        } = self
        else {
            return None;
        };
        confirm_action_for(source, destination_state)
    }

    /// Applies `event` to the state machine and returns any [`CloneEffect`] for
    /// the caller to execute.
    ///
    /// Events that do not fit the current state (for example a stale
    /// destination check or a clone event while not cloning) leave the state
    /// unchanged and return `None`.
    pub fn handle(&mut self, event: CloneStepEvent) -> Option<CloneEffect> {
        match event {
            CloneStepEvent::EditDestination(new_path) => self.handle_edit_destination(new_path),
            CloneStepEvent::DestinationChecked { path, result } => {
                self.handle_destination_checked(&path, result);
                None
            }
            CloneStepEvent::RemoteDestinationProbed {
                destination,
                state,
                fill_destination,
            } => {
                self.handle_remote_destination_probed(&destination, state, fill_destination);
                None
            }
            CloneStepEvent::Confirm => self.handle_confirm(),
            CloneStepEvent::Cancel => self.handle_cancel(),
            CloneStepEvent::Retry => self.handle_retry(),
            CloneStepEvent::BackToConfirm => self.handle_back_to_confirm(),
            CloneStepEvent::Clone(clone_event) => self.handle_clone_event(clone_event),
            CloneStepEvent::RemoteFailed { error, can_retry } => {
                self.handle_remote_failed(error, can_retry);
                None
            }
        }
    }

    fn handle_edit_destination(&mut self, new_path: PathBuf) -> Option<CloneEffect> {
        let Self::Confirm {
            destination,
            destination_state,
            ..
        } = self
        else {
            return None;
        };
        destination.clone_from(&new_path);
        *destination_state = DestinationCheckState::Checking;
        Some(CloneEffect::CheckDestination(new_path))
    }

    fn handle_destination_checked(&mut self, path: &Path, result: Result<DestinationState, DestinationError>) {
        let Self::Confirm {
            destination,
            destination_state,
            ..
        } = self
        else {
            return;
        };
        if destination.as_path() != path {
            return;
        }
        *destination_state = match result {
            Ok(state) => DestinationCheckState::Checked(state),
            Err(error) => DestinationCheckState::Invalid(error),
        };
    }

    fn handle_remote_destination_probed(
        &mut self,
        probed_path: &Path,
        state: DestinationCheckState,
        fill_destination: bool,
    ) {
        let Self::Confirm {
            destination,
            destination_state,
            ..
        } = self
        else {
            return;
        };
        // Only the first suggestion may set the destination. An edit ends the
        // wait, so a suggestion that arrives after it is stale.
        if *destination_state == DestinationCheckState::AwaitingSuggestion {
            if !fill_destination {
                return;
            }
            if !probed_path.as_os_str().is_empty() {
                *destination = probed_path.to_path_buf();
            }
            *destination_state = state;
            return;
        }
        if fill_destination || destination.as_path() != probed_path {
            return;
        }
        *destination_state = state;
    }

    fn handle_remote_failed(&mut self, error: CloneError, can_retry: bool) {
        let Self::Cloning {
            source, destination, ..
        } = self
        else {
            return;
        };
        *self = Self::Failed {
            source: source.clone(),
            destination: destination.clone(),
            error,
            can_retry,
        };
    }

    fn handle_confirm(&mut self) -> Option<CloneEffect> {
        let Self::Confirm {
            source,
            destination,
            destination_state,
        } = self
        else {
            return None;
        };
        match confirm_action_for(source, destination_state)? {
            ConfirmAction::Clone => {
                let source = source.clone();
                let destination = destination.clone();
                let effect = CloneEffect::StartClone {
                    source: source.clone(),
                    destination: destination.clone(),
                };
                *self = Self::Cloning {
                    source,
                    destination,
                    progress: None,
                    stalled: false,
                };
                Some(effect)
            }
            ConfirmAction::OpenExisting => {
                let source = source.clone();
                let path = destination.clone();
                let effect = CloneEffect::OpenWorkspace(path.clone());
                *self = Self::Done { source, path };
                Some(effect)
            }
        }
    }

    fn handle_cancel(&mut self) -> Option<CloneEffect> {
        match self {
            Self::Confirm {
                source, destination, ..
            } => {
                *self = Self::Cancelled {
                    source: source.clone(),
                    destination: destination.clone(),
                };
                None
            }
            Self::Cloning {
                source, destination, ..
            } => {
                *self = Self::Cancelled {
                    source: source.clone(),
                    destination: destination.clone(),
                };
                Some(CloneEffect::CancelClone)
            }
            Self::Done { .. } | Self::Failed { .. } | Self::Cancelled { .. } => None,
        }
    }

    fn handle_retry(&mut self) -> Option<CloneEffect> {
        let Self::Failed {
            source,
            destination,
            can_retry: true,
            ..
        } = self
        else {
            return None;
        };
        let source = source.clone();
        let destination = destination.clone();
        let effect = CloneEffect::StartClone {
            source: source.clone(),
            destination: destination.clone(),
        };
        *self = Self::Cloning {
            source,
            destination,
            progress: None,
            stalled: false,
        };
        Some(effect)
    }

    fn handle_back_to_confirm(&mut self) -> Option<CloneEffect> {
        let (source, destination) = match self {
            Self::Failed {
                source, destination, ..
            }
            | Self::Cancelled { source, destination } => (source.clone(), destination.clone()),
            Self::Confirm { .. } | Self::Cloning { .. } | Self::Done { .. } => return None,
        };
        let (next, effect) = Self::start_confirm(source, destination);
        *self = next;
        Some(effect)
    }

    fn handle_clone_event(&mut self, event: CloneEvent) -> Option<CloneEffect> {
        let Self::Cloning {
            source,
            destination,
            progress,
            stalled,
        } = self
        else {
            return None;
        };
        match event {
            CloneEvent::Progress(update) => {
                *progress = Some(update);
                *stalled = false;
                None
            }
            CloneEvent::Stalled => {
                *stalled = true;
                None
            }
            CloneEvent::Done(path) => {
                let source = source.clone();
                let effect = CloneEffect::OpenWorkspace(path.clone());
                *self = Self::Done { source, path };
                Some(effect)
            }
            CloneEvent::Failed(CloneError::Cancelled) => {
                *self = Self::Cancelled {
                    source: source.clone(),
                    destination: destination.clone(),
                };
                None
            }
            CloneEvent::Failed(error) => {
                let can_retry = can_retry_clone_error(&error);
                *self = Self::Failed {
                    source: source.clone(),
                    destination: destination.clone(),
                    error,
                    can_retry,
                };
                None
            }
        }
    }
}

fn confirm_action_for(source: &CloneSource, state: &DestinationCheckState) -> Option<ConfirmAction> {
    match state {
        DestinationCheckState::Checked(DestinationState::Free | DestinationState::EmptyFolder) => {
            Some(ConfirmAction::Clone)
        }
        DestinationCheckState::Checked(DestinationState::ExistingCheckoutOf(existing))
            if same_clone_source(source, existing) =>
        {
            Some(ConfirmAction::OpenExisting)
        }
        DestinationCheckState::Checking
        | DestinationCheckState::AwaitingSuggestion
        | DestinationCheckState::Checked(DestinationState::ExistingCheckoutOf(_) | DestinationState::Occupied)
        | DestinationCheckState::ExistingOtherRepo
        | DestinationCheckState::Invalid(_)
        | DestinationCheckState::Error(_) => None,
    }
}

/// Returns `true` when retrying the same destination makes sense after `error`.
#[must_use]
pub const fn can_retry_clone_error(error: &CloneError) -> bool {
    match error {
        CloneError::AuthRequired | CloneError::NotFound | CloneError::Network | CloneError::Other(_) => true,
        CloneError::DestinationExists | CloneError::Cancelled => false,
    }
}

/// Returns the window title text for the current [`CloneStep`].
#[must_use]
pub fn step_title(step: &CloneStep) -> String {
    let owner_repo = step.source().owner_repo();
    match step {
        CloneStep::Confirm { .. } => format!("Clone {owner_repo}"),
        CloneStep::Cloning { .. } => format!("Cloning {owner_repo}"),
        CloneStep::Done { .. } => format!("Cloned {owner_repo}"),
        CloneStep::Failed { .. } => format!("Clone failed: {owner_repo}"),
        CloneStep::Cancelled { .. } => format!("Clone cancelled: {owner_repo}"),
    }
}

/// Returns the button label for a [`ConfirmAction`].
#[must_use]
pub const fn confirm_action_label(action: ConfirmAction) -> &'static str {
    match action {
        ConfirmAction::Clone => "Clone",
        ConfirmAction::OpenExisting => "Open existing folder",
    }
}

/// Returns the one-line destination status or block reason shown in
/// [`CloneStep::Confirm`], or `None` when the folder is free and ready.
#[must_use]
pub fn destination_reason(source: &CloneSource, state: &DestinationCheckState) -> Option<String> {
    match state {
        DestinationCheckState::Checking | DestinationCheckState::AwaitingSuggestion => {
            Some("Checking folder...".to_owned())
        }
        DestinationCheckState::Checked(DestinationState::Free) => None,
        DestinationCheckState::Checked(DestinationState::EmptyFolder) => {
            Some("Folder exists and is empty. Ready to clone.".to_owned())
        }
        DestinationCheckState::Checked(DestinationState::ExistingCheckoutOf(existing)) => {
            if same_clone_source(source, existing) {
                Some("This repository is already cloned here. Open the existing folder instead.".to_owned())
            } else {
                Some(format!(
                    "Folder already holds {}. Choose a different folder.",
                    existing.owner_repo()
                ))
            }
        }
        DestinationCheckState::Checked(DestinationState::Occupied) => {
            Some("Folder already exists and is not empty. Choose a different folder.".to_owned())
        }
        DestinationCheckState::ExistingOtherRepo => {
            Some("Folder already holds another repository. Choose a different folder.".to_owned())
        }
        DestinationCheckState::Invalid(error) => Some(destination_error_line(error)),
        DestinationCheckState::Error(reason) => {
            let clean = sanitize_untrusted_text(reason, MAX_DISPLAY_ERROR_CHARS);
            if clean.is_empty() {
                Some("Could not check folder.".to_owned())
            } else {
                Some(clean)
            }
        }
    }
}

fn destination_error_line(error: &DestinationError) -> String {
    match error {
        DestinationError::NotAbsolute => "Enter a folder name or a full path.".to_owned(),
        DestinationError::InvalidName => "Folder name is not valid.".to_owned(),
        DestinationError::InsideGitDir => "Destination cannot be inside a .git folder.".to_owned(),
        DestinationError::ParentNotDirectory => "Parent path is not a folder.".to_owned(),
        DestinationError::ParentNotCreatable => "Cannot create the folders above this folder.".to_owned(),
        DestinationError::Io(reason) => {
            let clean = sanitize_untrusted_text(reason, MAX_DISPLAY_ERROR_CHARS);
            if clean.is_empty() {
                "Could not check folder.".to_owned()
            } else {
                format!("Could not check folder: {clean}")
            }
        }
    }
}

/// Formats the progress line shown during [`CloneStep::Cloning`], such as
/// `"Receiving objects 42%"`.
#[must_use]
pub fn progress_label(progress: Option<CloneProgress>, stalled: bool) -> String {
    match (progress, stalled) {
        (Some(update), false) => format_progress(update),
        (Some(update), true) => format!("{} (waiting for remote...)", format_progress(update)),
        (None, false) => "Starting clone...".to_owned(),
        (None, true) => "Waiting for remote...".to_owned(),
    }
}

fn format_progress(progress: CloneProgress) -> String {
    let phase = match progress.phase {
        ClonePhase::CountingObjects => "Counting objects",
        ClonePhase::CompressingObjects => "Compressing objects",
        ClonePhase::ReceivingObjects => "Receiving objects",
        ClonePhase::ResolvingDeltas => "Resolving deltas",
        ClonePhase::UpdatingFiles => "Updating files",
    };
    match progress.percent {
        Some(percent) => format!("{phase} {percent}%"),
        None => phase.to_owned(),
    }
}

/// Returns the one-line error text shown for a [`CloneError`].
#[must_use]
pub fn clone_error_line(error: &CloneError) -> String {
    match error {
        CloneError::AuthRequired => {
            "Authentication failed. Sign in with `gh auth login` or check your Git credentials and SSH keys.".to_owned()
        }
        CloneError::NotFound => "Repository not found, or you do not have access to it.".to_owned(),
        CloneError::DestinationExists => "Destination folder already exists. Choose a different folder.".to_owned(),
        CloneError::Network => "Could not reach the remote host. Check your network connection.".to_owned(),
        CloneError::Cancelled => "Clone was cancelled.".to_owned(),
        CloneError::Other(detail) => {
            let clean = sanitize_untrusted_text(detail, MAX_DISPLAY_ERROR_CHARS);
            if clean.is_empty() {
                "Clone failed.".to_owned()
            } else {
                clean
            }
        }
    }
}
