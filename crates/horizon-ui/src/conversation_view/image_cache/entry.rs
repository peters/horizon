//! Phase of one picture entry in [`super::ConversationImageCache`].
//!
//! [`EntryJobState`] is the one place that tells where the load of a picture is. Two things are
//! derived from it and from nothing else:
//!
//! - **What is painted.** [`ImageEntry::paint`] is a total function of the phase and the uploaded
//!   texture. It has no wildcard arm and reads no counter.
//! - **What is requested.** A request to the decode backend is sent only on a transition into
//!   `Probing`, `ReprobingMissing` or `Decoding`. A request is cancelled only on a transition out
//!   of one of these three phases by `ScrolledOut`, `Refetch` or `PanelOffscreen`. A remote
//!   backend can replace the wire request of a request in flight one time, when the delivered
//!   size is not the stamp. The phase stays in flight and the cache sees one request.
//!
//! Each field has one meaning. `missing_retries` counts re-probes of a missing picture and is
//! stored only in `Missing` and `ReprobingMissing`. [`ImageEntry::transient_attempts`] counts
//! transient failures in sequence and decides only the wait of `RetryWait`.
//!
//! # Failure classes
//!
//! [`classify_failure`] puts each [`ImageLoadFailure`] in one class:
//!
//! | Class | Failures | Painted | Retry |
//! |---|---|---|---|
//! | Transient | `Transient` | Placeholder, or the picture if a texture is kept | After a bounded wait, on a new document revision, and on a wake |
//! | Missing | `Missing` | Failure tile | Re-probe after a bounded wait, on a new document revision, and on a wake. The tile stays while the re-probe is in flight |
//! | Final | `Refused`, `TooLarge`, `DecodeError` | Failure tile | None, until `Refetch` or until the cache is made again |
//!
//! Only a remote backend gives `Transient`. The local worker never gives it, so `RetryWait` does
//! not occur for local pictures.
//!
//! # Painted state
//!
//! | Phase | Texture | Painted |
//! |---|---|---|
//! | `Idle`, `Probing`, `Decoding`, `ReadyToUpload`, `WaitingForBudget`, `RetryWait` | no | Placeholder with the reserved box |
//! | `Idle`, `Probing`, `Decoding`, `ReadyToUpload`, `WaitingForBudget`, `RetryWait` | yes | Picture |
//! | `ReprobingMissing`, `Missing` | any | Failure tile (`Missing`) |
//! | `Failed(f)` | any | Failure tile (`f`) |
//!
//! The box of a placeholder or a picture comes from `ImageEntry::known_size`, or from the valid
//! dimensions of the embed if the entry has no size. With no size, the box has the default height.
//! For a remote panel, the backend sets `known_size` only from the box source of the content
//! state of the entry (`horizon_core::sync::AwayPictureContent::box_source`).
//!
//! # Transitions
//!
//! "in flight" is `Probing`, `ReprobingMissing { n }` or `Decoding`. `T` is the texture.
//!
//! | Phase | Event | Next phase | Request | Texture |
//! |---|---|---|---|---|
//! | no entry, or `Idle` without size | Visible, request budget free | `Probing` | Send | Keep |
//! | `Idle` or `WaitingForBudget`, size known, no `T` | Visible, texture budget free | `Decoding` | Send | Keep |
//! | `Idle` or `WaitingForBudget`, size known, no `T` | Visible, texture budget full | `WaitingForBudget` | None | Keep |
//! | `Idle`, `T` | Visible, planned size differs | `Decoding` | Send | Keep |
//! | `Probing`, `ReprobingMissing { n }` | `Header` | `Idle` | None | Keep |
//! | `Probing`, `ReprobingMissing { n }`, `Decoding` | `Decoded` | `ReadyToUpload` | None | Keep |
//! | `Probing`, `Decoding` | `Err(Transient)` | `RetryWait` | None | Keep |
//! | `ReprobingMissing { n }` | `Err(Transient)` | `Missing { n }` | None | Keep |
//! | not in flight | `Err(Transient)` | no change | None | Keep |
//! | `ReprobingMissing { n }`, `Missing { n }` | `Err(Missing)` | `Missing { n }` | None | Drop |
//! | all other phases | `Err(Missing)` | `Missing { 0 }` | None | Drop |
//! | all phases | `Err(Final f)` | `Failed(f)` | None | Drop |
//! | `RetryWait`, size known | `RetryDue` | `Idle` | None | Keep |
//! | `RetryWait`, no size | `RetryDue` | `Probing` | Send | Keep |
//! | `Missing { n }` | `RetryDue` | `ReprobingMissing { n + 1 }` | Send | Keep |
//! | `RetryWait` | `Wake` | `Idle` | None | Keep |
//! | `Missing { n }` | `Wake` | `Missing { 0 }`, due immediately | None | Keep |
//! | all other phases | `Wake` | no change | None | Keep |
//! | `ReadyToUpload` | Visible, texture budget free | `Idle` with new `T` | None | Replace |
//! | `ReadyToUpload`, no `T` | Visible, texture budget full | `WaitingForBudget` | None | Keep |
//! | in flight | `ScrolledOut` | `Idle` | Cancel | Keep |
//! | `ReadyToUpload`, `WaitingForBudget` | `ScrolledOut` | `Idle` | None | Keep |
//! | `Idle`, `RetryWait`, `Missing { n }`, `Failed(f)` | `ScrolledOut` | no change | None | Keep |
//! | in flight | `Refetch(size)` | `Idle` with `size` | Cancel | Drop |
//! | not in flight | `Refetch(size)` | `Idle` with `size` | None | Drop |
//! | in flight | `PanelOffscreen` | `Idle` | Cancel | Drop |
//! | `Idle`, `ReadyToUpload`, `WaitingForBudget` | `PanelOffscreen` | `Idle` | None | Drop |
//! | `RetryWait`, `Missing { n }`, `Failed(f)` | `PanelOffscreen` | no change | None | Drop |
//!
//! `RetryDue` occurs for a visible entry when its wait ended or the document revision advanced,
//! the request budget is free and the per-picture decode rate permits one more request.
//! `Wake` is [`super::ConversationImageCache::wake_transient_retries`] (a sync reconnect).
//! `Refetch` is [`super::ConversationImageCache::refetch_asset`] (the picture content changed).

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use egui::{TextureHandle, TextureId};
use horizon_core::conversation_assets::ImageLoadFailure;
use horizon_core::picture::PreviewPicture;

use super::super::embed::{ImageEmbedPaintState, PlaceholderVisual, SHIMMER_REPAINT_INTERVAL};
use super::super::image_budget::{MAX_REDECODES_PER_IMAGE_PER_WINDOW, REDECODE_WINDOW};

/// Delay before showing the loading picture skeleton so fast loads (< 120 ms)
/// never flash.
pub const LOADING_SHOW_DELAY_SECS: f64 = 0.120;

/// Minimum dwell time once the loading picture skeleton becomes visible
/// (250 ms) so loads finishing just after 120 ms never flicker.
pub const LOADING_MIN_VISIBLE_SECS: f64 = 0.250;

/// Floating-point tolerance (1 microsecond) so stepped-clock boundary checks at
/// exact `started_at + 0.120` or `shown_at + 0.250` never miss by `1e-16` s.
const GATE_TIME_EPSILON_SECS: f64 = 1e-6;

/// Output of advancing [`PlaceholderLoadingGate`] for one visible frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadingGateOutput {
    /// Whether the loading skeleton is visible on this frame.
    pub visible: bool,
    /// Optional delay after which the UI should wake to cross the 120 ms delay,
    /// advance the shimmer, or finish the 250 ms minimum dwell. `None` when
    /// idle or when reduced motion suppresses shimmer repaints.
    pub next_wake: Option<Duration>,
}

#[derive(Clone, Copy, Debug, Default)]
enum LoadingGatePhase {
    #[default]
    Idle,
    Pending {
        started_at: f64,
    },
    Visible {
        shown_at: f64,
    },
}

/// Deterministic stepped-clock anti-flash gate for picture placeholders: shown
/// only after [`LOADING_SHOW_DELAY_SECS`] (120 ms), then held visible for at
/// least [`LOADING_MIN_VISIBLE_SECS`] (250 ms).
#[derive(Clone, Copy, Debug, Default)]
pub struct PlaceholderLoadingGate {
    phase: LoadingGatePhase,
}

impl PlaceholderLoadingGate {
    pub const fn reset(&mut self) {
        self.phase = LoadingGatePhase::Idle;
    }

    #[must_use]
    pub fn update(&mut self, loading: bool, now_secs: f64, reduced_motion: bool) -> LoadingGateOutput {
        let now = if now_secs.is_finite() { now_secs } else { 0.0 };
        match self.phase {
            LoadingGatePhase::Idle => {
                if loading {
                    self.phase = LoadingGatePhase::Pending { started_at: now };
                    LoadingGateOutput {
                        visible: false,
                        next_wake: Some(Duration::from_secs_f64(LOADING_SHOW_DELAY_SECS)),
                    }
                } else {
                    LoadingGateOutput {
                        visible: false,
                        next_wake: None,
                    }
                }
            }
            LoadingGatePhase::Pending { started_at } => {
                if !loading {
                    self.phase = LoadingGatePhase::Idle;
                    return LoadingGateOutput {
                        visible: false,
                        next_wake: None,
                    };
                }
                if now < started_at {
                    self.phase = LoadingGatePhase::Pending { started_at: now };
                    return LoadingGateOutput {
                        visible: false,
                        next_wake: Some(Duration::from_secs_f64(LOADING_SHOW_DELAY_SECS)),
                    };
                }
                let elapsed = now - started_at;
                if elapsed + GATE_TIME_EPSILON_SECS >= LOADING_SHOW_DELAY_SECS {
                    self.phase = LoadingGatePhase::Visible { shown_at: now };
                    LoadingGateOutput {
                        visible: true,
                        next_wake: (!reduced_motion).then_some(SHIMMER_REPAINT_INTERVAL),
                    }
                } else {
                    let remaining = (LOADING_SHOW_DELAY_SECS - elapsed).max(0.001);
                    LoadingGateOutput {
                        visible: false,
                        next_wake: Some(Duration::from_secs_f64(remaining)),
                    }
                }
            }
            LoadingGatePhase::Visible { shown_at } => {
                if loading {
                    if now < shown_at {
                        self.phase = LoadingGatePhase::Visible { shown_at: now };
                    }
                    LoadingGateOutput {
                        visible: true,
                        next_wake: (!reduced_motion).then_some(SHIMMER_REPAINT_INTERVAL),
                    }
                } else if now < shown_at || (now - shown_at) + GATE_TIME_EPSILON_SECS >= LOADING_MIN_VISIBLE_SECS {
                    self.phase = LoadingGatePhase::Idle;
                    LoadingGateOutput {
                        visible: false,
                        next_wake: None,
                    }
                } else {
                    let remaining = (LOADING_MIN_VISIBLE_SECS - (now - shown_at)).max(0.001);
                    LoadingGateOutput {
                        visible: true,
                        next_wake: Some(Duration::from_secs_f64(remaining)),
                    }
                }
            }
        }
    }

    #[must_use]
    pub fn is_visible_at(&self, loading: bool, now_secs: f64) -> bool {
        let now = if now_secs.is_finite() { now_secs } else { 0.0 };
        match self.phase {
            LoadingGatePhase::Idle => false,
            LoadingGatePhase::Pending { started_at } => {
                loading && now >= started_at && (now - started_at) + GATE_TIME_EPSILON_SECS >= LOADING_SHOW_DELAY_SECS
            }
            LoadingGatePhase::Visible { shown_at } => {
                loading || (now >= shown_at && (now - shown_at) + GATE_TIME_EPSILON_SECS < LOADING_MIN_VISIBLE_SECS)
            }
        }
    }

    #[must_use]
    pub fn is_dwelling_at(&self, now_secs: f64) -> bool {
        let now = if now_secs.is_finite() { now_secs } else { 0.0 };
        matches!(
            self.phase,
            LoadingGatePhase::Visible { shown_at }
                if now >= shown_at && (now - shown_at) + GATE_TIME_EPSILON_SECS < LOADING_MIN_VISIBLE_SECS
        )
    }

    #[must_use]
    pub fn is_in_anti_flash_delay(&self, loading: bool, now_secs: f64) -> bool {
        let now = if now_secs.is_finite() { now_secs } else { 0.0 };
        match self.phase {
            LoadingGatePhase::Idle => loading,
            LoadingGatePhase::Pending { started_at } => {
                loading && (now < started_at || (now - started_at) + GATE_TIME_EPSILON_SECS < LOADING_SHOW_DELAY_SECS)
            }
            LoadingGatePhase::Visible { .. } => false,
        }
    }

    #[cfg(test)]
    #[must_use]
    pub const fn is_visible(&self) -> bool {
        matches!(self.phase, LoadingGatePhase::Visible { .. })
    }
}

pub(super) struct UploadedTexture {
    pub(super) texture: TextureHandle,
    pub(super) texture_bytes: usize,
    pub(super) decoded_max_side: u32,
    pub(super) requested_max_side: u32,
}

/// A failure that no retry can repair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FinalFailure {
    Refused,
    TooLarge,
    DecodeError,
}

impl FinalFailure {
    pub(super) const fn as_load_failure(self) -> ImageLoadFailure {
        match self {
            Self::Refused => ImageLoadFailure::Refused,
            Self::TooLarge => ImageLoadFailure::TooLarge,
            Self::DecodeError => ImageLoadFailure::DecodeError,
        }
    }
}

/// Class of an [`ImageLoadFailure`]. See the module documentation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FailureClass {
    Transient,
    Missing,
    Final(FinalFailure),
}

pub(super) const fn classify_failure(failure: ImageLoadFailure) -> FailureClass {
    match failure {
        ImageLoadFailure::Transient => FailureClass::Transient,
        ImageLoadFailure::Missing => FailureClass::Missing,
        ImageLoadFailure::Refused => FailureClass::Final(FinalFailure::Refused),
        ImageLoadFailure::TooLarge => FailureClass::Final(FinalFailure::TooLarge),
        ImageLoadFailure::DecodeError => FailureClass::Final(FinalFailure::DecodeError),
    }
}

pub(super) enum EntryJobState {
    Idle,
    /// A size probe is in flight: the first probe, or the retry of a transient failure.
    Probing {
        cancel: Arc<AtomicBool>,
        requested_max_side: u32,
    },
    /// A re-probe of a missing picture is in flight. The failure tile stays.
    ReprobingMissing {
        cancel: Arc<AtomicBool>,
        missing_retries: u8,
        requested_max_side: u32,
    },
    Decoding {
        cancel: Arc<AtomicBool>,
        is_shrink: bool,
        requested_max_side: u32,
    },
    ReadyToUpload {
        preview: PreviewPicture,
        requested_max_side: u32,
    },
    WaitingForBudget,
    /// A transient failure waits for its retry. The box or the texture stays.
    RetryWait {
        retry_at: Instant,
        failed_at_revision: u64,
    },
    /// The picture was not found. It is probed again after `retry_at`.
    Missing {
        retry_at: Instant,
        failed_at_revision: u64,
        missing_retries: u8,
    },
    Failed(FinalFailure),
}

/// What one entry paints. See the module documentation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EntryPaint {
    Placeholder,
    Picture(TextureId),
    FailureTile(ImageLoadFailure),
}

pub(super) struct ImageEntry {
    pub(super) known_size: Option<[u32; 2]>,
    pub(super) byte_len: Option<u64>,
    pub(super) uploaded: Option<UploadedTexture>,
    pub(super) job: EntryJobState,
    pub(super) last_used_frame: u64,
    /// Transient failures in sequence since the last decoded picture, refetch or wake.
    pub(super) transient_attempts: u8,
    pub(super) recent_decodes: [Option<Instant>; MAX_REDECODES_PER_IMAGE_PER_WINDOW as usize],
    pub(super) loading_gate: PlaceholderLoadingGate,
}

impl ImageEntry {
    pub(super) const fn new(known_size: Option<[u32; 2]>, job: EntryJobState, frame: u64) -> Self {
        Self {
            known_size,
            byte_len: None,
            uploaded: None,
            job,
            last_used_frame: frame,
            transient_attempts: 0,
            recent_decodes: [None; MAX_REDECODES_PER_IMAGE_PER_WINDOW as usize],
            loading_gate: PlaceholderLoadingGate {
                phase: LoadingGatePhase::Idle,
            },
        }
    }

    /// The one derivation of what this entry paints.
    pub(super) fn paint(&self) -> EntryPaint {
        match (&self.job, &self.uploaded) {
            (EntryJobState::Failed(failure), Some(_) | None) => EntryPaint::FailureTile(failure.as_load_failure()),
            (EntryJobState::Missing { .. } | EntryJobState::ReprobingMissing { .. }, Some(_) | None) => {
                EntryPaint::FailureTile(ImageLoadFailure::Missing)
            }
            (
                EntryJobState::Idle
                | EntryJobState::Probing { .. }
                | EntryJobState::Decoding { .. }
                | EntryJobState::ReadyToUpload { .. }
                | EntryJobState::WaitingForBudget
                | EntryJobState::RetryWait { .. },
                Some(uploaded),
            ) => EntryPaint::Picture(uploaded.texture.id()),
            (
                EntryJobState::Idle
                | EntryJobState::Probing { .. }
                | EntryJobState::Decoding { .. }
                | EntryJobState::ReadyToUpload { .. }
                | EntryJobState::WaitingForBudget
                | EntryJobState::RetryWait { .. },
                None,
            ) => EntryPaint::Placeholder,
        }
    }

    /// Derive the full [`ImageEmbedPaintState`] (including the anti-flash
    /// loading visual and dwell) for this entry at `frame_time_secs`.
    pub(super) fn paint_state(
        &self,
        hint_size: Option<[u32; 2]>,
        frame_time_secs: f64,
        reduced_motion: bool,
    ) -> ImageEmbedPaintState {
        let box_size = self.known_size.or(hint_size);
        match self.paint() {
            EntryPaint::FailureTile(failure) => ImageEmbedPaintState::Failed(failure),
            EntryPaint::Picture(texture_id) => {
                if self.loading_gate.is_dwelling_at(frame_time_secs) {
                    ImageEmbedPaintState::Placeholder {
                        known_size: box_size,
                        byte_len: self.byte_len,
                        visual: PlaceholderVisual::Loading { shimmer: false },
                    }
                } else {
                    ImageEmbedPaintState::Ready {
                        texture_id,
                        file_size: box_size.unwrap_or([1, 1]),
                        byte_len: self.byte_len,
                    }
                }
            }
            EntryPaint::Placeholder => {
                let loading_or_handoff = self.is_loading_or_handoff();
                let visual = if self.loading_gate.is_visible_at(loading_or_handoff, frame_time_secs) {
                    PlaceholderVisual::Loading {
                        shimmer: self.is_loading_placeholder() && !reduced_motion,
                    }
                } else if self
                    .loading_gate
                    .is_in_anti_flash_delay(loading_or_handoff, frame_time_secs)
                {
                    PlaceholderVisual::AntiFlashDelay
                } else {
                    PlaceholderVisual::Static
                };
                ImageEmbedPaintState::Placeholder {
                    known_size: box_size,
                    byte_len: self.byte_len,
                    visual,
                }
            }
        }
    }

    /// The cancel flag of the request in flight, if the phase has one.
    pub(super) const fn in_flight_cancel(&self) -> Option<&Arc<AtomicBool>> {
        match &self.job {
            EntryJobState::Probing { cancel, .. }
            | EntryJobState::ReprobingMissing { cancel, .. }
            | EntryJobState::Decoding { cancel, .. } => Some(cancel),
            EntryJobState::Idle
            | EntryJobState::ReadyToUpload { .. }
            | EntryJobState::WaitingForBudget
            | EntryJobState::RetryWait { .. }
            | EntryJobState::Missing { .. }
            | EntryJobState::Failed(_) => None,
        }
    }

    pub(super) const fn is_in_flight(&self) -> bool {
        self.in_flight_cancel().is_some()
    }

    /// `true` while an active off-UI-thread header probe or pixel decode is in
    /// flight for an entry without an uploaded texture. Maps the old
    /// `PendingHeader` / `Decoding` shimmer rule to [`EntryJobState`] phases,
    /// excluding `ReprobingMissing` (which keeps the failure tile).
    pub(super) const fn is_loading_placeholder(&self) -> bool {
        match (&self.job, &self.uploaded) {
            (EntryJobState::Probing { .. } | EntryJobState::Decoding { .. }, None) => true,
            (
                EntryJobState::Idle
                | EntryJobState::ReprobingMissing { .. }
                | EntryJobState::ReadyToUpload { .. }
                | EntryJobState::WaitingForBudget
                | EntryJobState::RetryWait { .. }
                | EntryJobState::Missing { .. }
                | EntryJobState::Failed(_),
                None,
            )
            | (_, Some(_)) => false,
        }
    }

    /// `true` during `paint_embed` while loading or in a single-frame
    /// `Header -> Decode` / `Decoded -> Upload` handoff before `end_frame`
    /// settles the next phase, preventing one-frame placeholder flicker.
    pub(super) const fn is_loading_or_handoff(&self) -> bool {
        match (&self.job, &self.uploaded) {
            (
                EntryJobState::Probing { .. }
                | EntryJobState::Decoding { .. }
                | EntryJobState::ReadyToUpload { .. }
                | EntryJobState::Idle,
                None,
            ) => true,
            (
                EntryJobState::ReprobingMissing { .. }
                | EntryJobState::WaitingForBudget
                | EntryJobState::RetryWait { .. }
                | EntryJobState::Missing { .. }
                | EntryJobState::Failed(_),
                None,
            )
            | (_, Some(_)) => false,
        }
    }

    /// `true` for `RetryWait`, `Missing` and `Failed`: phases that scheduling does not leave
    /// except through `RetryDue`, `Wake` or `Refetch`.
    pub(super) const fn is_failure_phase(&self) -> bool {
        match self.job {
            EntryJobState::RetryWait { .. } | EntryJobState::Missing { .. } | EntryJobState::Failed(_) => true,
            EntryJobState::Idle
            | EntryJobState::Probing { .. }
            | EntryJobState::ReprobingMissing { .. }
            | EntryJobState::Decoding { .. }
            | EntryJobState::ReadyToUpload { .. }
            | EntryJobState::WaitingForBudget => false,
        }
    }

    pub(super) const fn is_shrinking(&self) -> bool {
        matches!(self.job, EntryJobState::Decoding { is_shrink: true, .. })
    }

    pub(super) fn reset_request_rate(&mut self) {
        self.transient_attempts = 0;
        self.recent_decodes = [None; MAX_REDECODES_PER_IMAGE_PER_WINDOW as usize];
    }

    fn prune_expired_decodes(&mut self, now: Instant) {
        for slot in &mut self.recent_decodes {
            if let Some(t) = *slot
                && now.saturating_duration_since(t) >= REDECODE_WINDOW
            {
                *slot = None;
            }
        }
    }

    pub(super) fn can_start_decode(&mut self, now: Instant) -> bool {
        self.prune_expired_decodes(now);
        self.recent_decodes.iter().any(Option::is_none)
    }

    pub(super) fn record_decode_started(&mut self, now: Instant) {
        self.prune_expired_decodes(now);
        if let Some(slot) = self.recent_decodes.iter_mut().find(|s| s.is_none()) {
            *slot = Some(now);
        }
    }
}
