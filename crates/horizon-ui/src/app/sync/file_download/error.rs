//! Exhaustive mapping from conversation sent-file save and fetch errors to UI row outcomes.

use horizon_core::sync::{ConversationFileFetchError, ConversationFileSaveError};

use crate::conversation_view::SentFileFailure;

/// Outcome of a failed sent-file download request or save worker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SaveErrorOutcome {
    /// Retryable failure with one of the four approved user-facing texts.
    Failed(SentFileFailure),
    /// The file exceeds `MAX_CONVERSATION_FILE_BYTES`; carries the real size when reported.
    TooLarge { total_size: u64 },
    /// The away client queue is full; keep the row Ready with the busy hover text.
    Busy,
    /// Transfer was cancelled; return the row to Ready without showing an error.
    Cancelled,
}

/// Map every variant of [`ConversationFileSaveError`] and its nested
/// [`ConversationFileFetchError`] to a [`SaveErrorOutcome`] without any wildcard arm.
#[must_use]
pub(crate) const fn classify_save_error(error: ConversationFileSaveError) -> SaveErrorOutcome {
    match error {
        ConversationFileSaveError::Fetch(fetch) => match fetch {
            ConversationFileFetchError::NotFound => SaveErrorOutcome::Failed(SentFileFailure::NoLongerThere),
            ConversationFileFetchError::NotAllowed
            | ConversationFileFetchError::NotASentFile
            | ConversationFileFetchError::Refused
            | ConversationFileFetchError::RoleDenied
            | ConversationFileFetchError::Unsupported
            | ConversationFileFetchError::RateLimited => SaveErrorOutcome::Failed(SentFileFailure::HomeRefused),
            ConversationFileFetchError::Offline
            | ConversationFileFetchError::Unavailable
            | ConversationFileFetchError::TimedOut
            | ConversationFileFetchError::Disconnected => SaveErrorOutcome::Failed(SentFileFailure::ConnectionLost),
            ConversationFileFetchError::Protocol => SaveErrorOutcome::Failed(SentFileFailure::CouldNotSave),
            ConversationFileFetchError::TooLarge { total_size } => SaveErrorOutcome::TooLarge { total_size },
            ConversationFileFetchError::Busy => SaveErrorOutcome::Busy,
            ConversationFileFetchError::Cancelled => SaveErrorOutcome::Cancelled,
        },
        ConversationFileSaveError::Disk(_) | ConversationFileSaveError::SizeMismatch => {
            SaveErrorOutcome::Failed(SentFileFailure::CouldNotSave)
        }
    }
}

/// Map a [`ConversationFileFetchError`] directly through [`classify_save_error`].
#[cfg(test)]
#[must_use]
pub(crate) const fn classify_fetch_error(error: ConversationFileFetchError) -> SaveErrorOutcome {
    classify_save_error(ConversationFileSaveError::Fetch(error))
}
