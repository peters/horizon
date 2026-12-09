//! Shared types and named constants for the `conversation-pictures-v1`
//! identity-bound dimension probe state machine.

use std::fs::Metadata;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

/// Maximum cached picture probe entries retained in RAM per panel.
/// Matches `DocumentLimits::MAX_BLOCKS` so every picture in one max-size document
/// stays resident without eviction thrashing.
pub(crate) const MAX_PROBED_DIMENSIONS_PER_PANEL: usize = 4_096;

/// Maximum cached picture probe entries retained in RAM across all panels.
pub(crate) const MAX_PROBED_DIMENSIONS_TOTAL: usize = 8_192;

/// Maximum cheap metadata `stat` identity re-checks performed per worker document on
/// `horizon-sync-pub`. Bounds per-document filesystem work to O(1) even for documents
/// with thousands of pictures.
pub(crate) const MAX_IDENTITY_RECHECKS_PER_DOCUMENT: usize = 64;

/// Maximum changed or revalidating pictures re-probed inline (header-only `open_resolved_asset`)
/// in one worker document or scheduled step. Further changed or revalidating pictures in the
/// same document keep their current `Found` stamp (`revalidating = Some(token)`) and queue an
/// async probe on `horizon-sync-convo-pic`.
pub(crate) const MAX_INLINE_REPROBES_PER_DOCUMENT: usize = 8;

/// Short settle window for freshly modified files. A file whose `mtime` is within this
/// window of the current wall clock (or whose size/mtime changed between two checks) is
/// treated as unsettled and never produces a [`PictureState::PermanentFailure`].
pub(crate) const PICTURE_WRITE_SETTLE_WINDOW: Duration = Duration::from_millis(250);

/// Initial backoff before retrying a temporary dimension probe failure
/// (`NotFound` or `PartialOrUnreadable`).
pub(crate) const DIMENSION_PROBE_RETRY_BASE_INTERVAL: Duration = Duration::from_secs(1);

/// Maximum backoff between retries of a temporary dimension probe failure.
pub(crate) const DIMENSION_PROBE_RETRY_MAX_INTERVAL: Duration = Duration::from_secs(16);

/// Maximum timer-driven retry attempts for a persistently missing (`NotFound`) file
/// before stopping background timer polling and falling back to worker-document re-checks.
pub(crate) const MAX_DIMENSION_PROBE_ATTEMPTS: u8 = 5;

/// File identity taken from the same `open_resolved_asset` handle that probes or serves a picture.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PictureIdentity {
    pub(crate) canonical_path: PathBuf,
    pub(crate) byte_len: u64,
    pub(crate) modified: Option<SystemTime>,
}

impl PictureIdentity {
    /// Construct a [`PictureIdentity`] from an already-opened regular file handle's metadata.
    #[must_use]
    pub(crate) fn from_opened(canonical_path: PathBuf, meta: &Metadata) -> Self {
        Self {
            canonical_path,
            byte_len: meta.len(),
            modified: meta.modified().ok(),
        }
    }
}

use super::state_machine::{JobToken, RevalidationToken};

/// Return whether a file modification timestamp is within [`PICTURE_WRITE_SETTLE_WINDOW`]
/// of `wall_now`, indicating the file may still be in the middle of a rewrite.
#[must_use]
pub(crate) fn is_within_settle_window(modified: Option<SystemTime>, wall_now: SystemTime) -> bool {
    let Some(mtime) = modified else {
        return false;
    };
    match wall_now.duration_since(mtime) {
        Ok(age) => age < PICTURE_WRITE_SETTLE_WINDOW,
        Err(err) => err.duration() < PICTURE_WRITE_SETTLE_WINDOW,
    }
}

/// Permanent dimension probe failure whose cause will not clear while the underlying
/// file identity (if any) is unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PermanentProbeFailure {
    /// Invalid asset syntax or URL/network path (no local file can ever satisfy this ref).
    InvalidAsset,
    /// File size exceeds `roots.max_bytes` or declared image dimensions exceed picture caps.
    TooLarge,
    /// Settled file content is not a supported image format.
    NotAnImage,
}

/// Temporary dimension probe failure whose cause may clear on a later probe, identity
/// change, or roots change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TemporaryProbeFailure {
    /// File does not exist yet (`AssetResolveError::Missing`) or is not a regular file.
    NotFound,
    /// Asset is outside the panel's current allowed roots (for example an attached file
    /// whose catalog has not been republished yet).
    NotAllowedYet,
    /// File is empty, partially written, or temporarily unreadable (IO/permission error).
    PartialOrUnreadable,
    /// File is actively being rewritten (size/mtime changed between checks, or mtime
    /// within [`PICTURE_WRITE_SETTLE_WINDOW`]).
    Unsettled,
}

/// Typed state of one `(panel_id, AssetRef)` in the single probe state map.
///
/// Every variant carries a monotonic observation sequence number `seq` bumped whenever a
/// newer identity, root change, probe start, eviction, or panel close is observed.
/// [`PictureState::Absent`] represents absence from the bounded LRU map (initial state,
/// after LRU eviction, or after panel close).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PictureState {
    Absent {
        seq: u64,
        roots_fp: Option<u64>,
        stream_epoch: u64,
    },
    Probing {
        seq: u64,
        attempts: u8,
        previous_identity: Option<PictureIdentity>,
        roots_fp: u64,
        stream_epoch: u64,
    },
    Found {
        seq: u64,
        identity: PictureIdentity,
        dims: [u32; 2],
        roots_fp: u64,
        stream_epoch: u64,
        recheck_after: Option<Instant>,
        revalidating: Option<RevalidationToken>,
    },
    PermanentFailure {
        seq: u64,
        kind: PermanentProbeFailure,
        identity: Option<PictureIdentity>,
        roots_fp: u64,
        stream_epoch: u64,
    },
    TemporaryFailure {
        seq: u64,
        kind: TemporaryProbeFailure,
        identity: Option<PictureIdentity>,
        roots_fp: u64,
        stream_epoch: u64,
        attempts: u8,
        retry_after: Option<Instant>,
    },
}

impl PictureState {
    /// Return the monotonic observation sequence number of this state.
    #[must_use]
    pub(crate) const fn seq(&self) -> u64 {
        match self {
            Self::Absent { seq, .. }
            | Self::Probing { seq, .. }
            | Self::Found { seq, .. }
            | Self::PermanentFailure { seq, .. }
            | Self::TemporaryFailure { seq, .. } => *seq,
        }
    }

    /// Return the current observed [`PictureIdentity`] bound to this state, if any.
    #[must_use]
    pub(crate) const fn current_identity(&self) -> Option<&PictureIdentity> {
        match self {
            Self::Found { identity, .. } => Some(identity),
            Self::PermanentFailure { identity, .. } | Self::TemporaryFailure { identity, .. } => identity.as_ref(),
            Self::Absent { .. } | Self::Probing { .. } => None,
        }
    }

    /// Return the current roots fingerprint bound to this state, if known.
    #[must_use]
    pub(crate) const fn current_roots_fp(&self) -> Option<u64> {
        match self {
            Self::Absent { roots_fp, .. } => *roots_fp,
            Self::Probing { roots_fp, .. }
            | Self::Found { roots_fp, .. }
            | Self::PermanentFailure { roots_fp, .. }
            | Self::TemporaryFailure { roots_fp, .. } => Some(*roots_fp),
        }
    }

    /// Return the stream epoch bound to this state.
    #[must_use]
    pub(crate) const fn stream_epoch(&self) -> u64 {
        match self {
            Self::Absent { stream_epoch, .. }
            | Self::Probing { stream_epoch, .. }
            | Self::Found { stream_epoch, .. }
            | Self::PermanentFailure { stream_epoch, .. }
            | Self::TemporaryFailure { stream_epoch, .. } => *stream_epoch,
        }
    }

    /// Return the stamped `[width, height]` represented by this state (`None` when `[0, 0]`).
    #[cfg(test)]
    #[must_use]
    pub(crate) const fn stamped_dims(&self) -> Option<[u32; 2]> {
        match self {
            Self::Found { dims, .. } => Some(*dims),
            Self::Absent { .. }
            | Self::Probing { .. }
            | Self::PermanentFailure { .. }
            | Self::TemporaryFailure { .. } => None,
        }
    }

    /// Return whether an asynchronous probe or revalidation is currently in flight.
    #[must_use]
    pub(crate) const fn is_in_flight(&self) -> bool {
        matches!(
            self,
            Self::Probing { .. }
                | Self::Found {
                    revalidating: Some(_),
                    ..
                }
        )
    }

    /// Resolve how this state maps into a published `[width, height]` stamp under the
    /// stale-while-revalidating invariant.
    #[must_use]
    pub(crate) const fn stamp_resolution(&self) -> StampResolution {
        match self {
            Self::Found { dims, .. } => StampResolution::Dims(*dims),
            Self::PermanentFailure { .. }
            | Self::TemporaryFailure {
                kind: TemporaryProbeFailure::NotFound | TemporaryProbeFailure::NotAllowedYet,
                ..
            } => StampResolution::Clear,
            Self::Absent { .. }
            | Self::Probing { .. }
            | Self::TemporaryFailure {
                kind: TemporaryProbeFailure::PartialOrUnreadable | TemporaryProbeFailure::Unsettled,
                ..
            } => StampResolution::KeepPrevious,
        }
    }
}

/// How a [`PictureState`] resolves into the published `[width, height]` of an image embed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StampResolution {
    /// Positive verified dimension stamp from [`PictureState::Found`].
    Dims([u32; 2]),
    /// Positive knowledge that no valid picture exists for the current roots or identity
    /// (`PermanentFailure`, `TemporaryFailure(NotFound | NotAllowedYet)`): clear to `[0, 0]`.
    Clear,
    /// Pending or transient state (`Absent`, `Probing`, `TemporaryFailure(Unsettled |
    /// PartialOrUnreadable)`): keep any carried-forward stamp from the previous published
    /// document, or `[0, 0]` if never stamped.
    KeepPrevious,
}

/// Every event that can drive a `(panel_id, AssetRef)` state transition.
///
/// Every completion event (`ProbeResult*` and `BytesRequest*`) requires a non-cloneable
/// [`JobToken`] handed out when the corresponding job started.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PictureEvent {
    DocumentContainsPicture {
        roots_fp: u64,
        now: Instant,
        in_recheck_window: bool,
    },
    IdentityRecheckSame {
        now: Instant,
    },
    IdentityRecheckChanged {
        roots_fp: u64,
        now: Instant,
        settled: bool,
    },
    IdentityRecheckMissing {
        roots_fp: u64,
        now: Instant,
    },
    ProbeResultOk {
        token: JobToken,
        dims: [u32; 2],
        identity: PictureIdentity,
        now: Instant,
    },
    ProbeResultNotAPicture {
        token: JobToken,
        kind: PermanentProbeFailure,
        identity: Option<PictureIdentity>,
        settled: bool,
        now: Instant,
    },
    ProbeResultTooLarge {
        token: JobToken,
        identity: Option<PictureIdentity>,
        settled: bool,
        now: Instant,
    },
    ProbeResultIoError {
        token: JobToken,
        kind: TemporaryProbeFailure,
        identity: Option<PictureIdentity>,
        now: Instant,
    },
    ProbeResultNotAllowed {
        token: JobToken,
        now: Instant,
    },
    BytesRequestOk {
        token: JobToken,
        dims: [u32; 2],
        identity: PictureIdentity,
        now: Instant,
    },
    BytesRequestDecodeFailure {
        token: JobToken,
        kind: PermanentProbeFailure,
        identity: PictureIdentity,
        settled: bool,
        now: Instant,
    },
    BytesRequestIoError {
        token: JobToken,
        kind: TemporaryProbeFailure,
        identity: Option<PictureIdentity>,
        now: Instant,
    },
    BytesRequestNotAllowed {
        token: JobToken,
        now: Instant,
    },
    RootsChange {
        roots_fp: u64,
        now: Instant,
    },
    Eviction,
    PanelClose,
}

impl PictureEvent {
    /// Return the completion [`JobToken`] carried by this event, if it is a completion of
    /// earlier asynchronous or deferred work.
    #[must_use]
    pub(crate) const fn completion_token(&self) -> Option<&JobToken> {
        match self {
            Self::ProbeResultOk { token, .. }
            | Self::ProbeResultNotAPicture { token, .. }
            | Self::ProbeResultTooLarge { token, .. }
            | Self::ProbeResultIoError { token, .. }
            | Self::ProbeResultNotAllowed { token, .. }
            | Self::BytesRequestOk { token, .. }
            | Self::BytesRequestDecodeFailure { token, .. }
            | Self::BytesRequestIoError { token, .. }
            | Self::BytesRequestNotAllowed { token, .. } => Some(token),
            Self::DocumentContainsPicture { .. }
            | Self::IdentityRecheckSame { .. }
            | Self::IdentityRecheckChanged { .. }
            | Self::IdentityRecheckMissing { .. }
            | Self::RootsChange { .. }
            | Self::Eviction
            | Self::PanelClose => None,
        }
    }
}

/// Probe or timer action requested by one [`super::state_machine::transition`] step.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) enum ProbeAction {
    #[default]
    None,
    /// Queue an async probe on `horizon-sync-convo-pic` using the issued [`JobToken`].
    QueueProbe {
        token: JobToken,
        previous_identity: Option<PictureIdentity>,
    },
    /// Re-probe a changed/re-checked entry (inline if within per-document budget, else async)
    /// using the issued [`JobToken`].
    ReprobeChanged { token: JobToken },
    /// Schedule a wake/retry at this monotonic instant.
    ScheduleRetryAt(Instant),
}

/// Side effects returned by [`super::state_machine::transition`].
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct TransitionEffects {
    /// Caller should publish a new document revision if the active document's embed dims differ.
    pub(crate) publish_revision: bool,
    /// Probe or timer action to perform.
    pub(crate) action: ProbeAction,
    /// Refresh LRU recency on a `Found` cache hit.
    pub(crate) touch_lru: bool,
    /// True when a late or mismatched completion event was dropped without changing state.
    pub(crate) stale: bool,
}

impl TransitionEffects {
    /// Construct the typed stale-completion effect (no state change, no revision, no action).
    #[must_use]
    pub(crate) const fn stale() -> Self {
        Self {
            publish_revision: false,
            action: ProbeAction::None,
            touch_lru: false,
            stale: true,
        }
    }
}

/// Compute the bounded exponential backoff interval after `attempts` failed probes.
#[must_use]
pub(crate) fn retry_backoff_interval(attempts: u8) -> Duration {
    let shift = u32::from(attempts.saturating_sub(1).min(4));
    DIMENSION_PROBE_RETRY_BASE_INTERVAL
        .saturating_mul(1_u32 << shift)
        .min(DIMENSION_PROBE_RETRY_MAX_INTERVAL)
}

/// Compute the bounded backoff interval for an unsettled file rewrite.
#[must_use]
pub(crate) fn unsettled_backoff_interval(attempts: u8) -> Duration {
    let shift = u32::from(attempts.saturating_sub(1).min(6));
    PICTURE_WRITE_SETTLE_WINDOW
        .saturating_mul(1_u32 << shift)
        .min(DIMENSION_PROBE_RETRY_MAX_INTERVAL)
}
