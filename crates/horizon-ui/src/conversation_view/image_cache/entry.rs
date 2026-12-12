//! Phase of one picture entry in [`super::ConversationImageCache`].
//!
//! [`EntryJobState`] is the one place that tells where the load of a picture is. Two things are
//! derived from it and from nothing else:
//!
//! - **What is painted.** [`visual_for`] is the one total function of [`PictureVisualState`]
//!   (entry state, gate phase, whether dimensions are known, and motion preference). It has
//!   no wildcard arm and reads no counter; gate scheduling and upload dwell derive from it
//!   rather than keeping separate loading predicates.
//! - **What is requested.** A request to the decode backend is sent only on a transition into
//!   `Probing`, `ReprobingMissing`, `RetryingDecode` or `Decoding`. A request is cancelled only on
//!   a transition out of one of these four phases by `ScrolledOut`, `Refetch` or `PanelOffscreen`. A remote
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
//! | Missing | `Missing` | Failure tile | Re-probe on each new document revision and on a wake, and at most [`MAX_MISSING_REPROBES`] times in sequence after a wait. The tile stays while the re-probe is in flight |
//! | Decode error | `DecodeError` | Failure tile | One request on each new document revision, because the file can be incomplete while it is written. No retry after a wait, thus no repaint at rest. The tile stays while the retry is in flight |
//! | Final | `Refused`, `TooLarge` and the refused requests | Failure tile | None, until `Refetch` or until the cache is made again |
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
//! | `RetryingDecode`, `DecodeFailed` | any | Failure tile (`DecodeError`) |
//! | `Failed(f)` | any | Failure tile (`f`) |
//!
//! The box of a row in each painted state comes from `ImageEntry::box_size`: the size of the
//! entry, or the valid dimensions of the embed. With no size, the row has the standard box. A
//! failure tile has the same box. See [`super::standard_box`] for a size that arrives late.
//! For a remote panel, the backend sets `known_size` only from the box source of the content
//! state of the entry (`horizon_core::sync::AwayPictureContent::box_source`).
//!
//! # Transitions
//!
//! "in flight" is `Probing`, `ReprobingMissing { n }`, `RetryingDecode` or `Decoding`. `T` is the
//! texture.
//!
//! | Phase | Event | Next phase | Request | Texture |
//! |---|---|---|---|---|
//! | no entry, or `Idle` without size | Visible, request budget free | `Probing` | Send | Keep |
//! | `Idle` or `WaitingForBudget`, size known, no `T` | Visible, texture budget free | `Decoding` | Send | Keep |
//! | `Idle` or `WaitingForBudget`, size known, no `T` | Visible, texture budget full | `WaitingForBudget` | None | Keep |
//! | `Idle`, `T` | Visible, planned size differs | `Decoding` | Send | Keep |
//! | `Probing`, `ReprobingMissing { n }`, `RetryingDecode` | `Header` | `Idle` | None | Keep |
//! | in flight | `Decoded` | `ReadyToUpload` | None | Keep |
//! | `Probing`, `RetryingDecode`, `Decoding` | `Err(Transient)` | `RetryWait` | None | Keep |
//! | `ReprobingMissing { n }` | `Err(Transient)` | `Missing { n }` | None | Keep |
//! | not in flight | `Err(Transient)` | no change | None | Keep |
//! | `ReprobingMissing { n }`, `Missing { n }` | `Err(Missing)` | `Missing { n }` | None | Drop |
//! | all other phases | `Err(Missing)` | `Missing { 0 }` | None | Drop |
//! | all phases | `Err(DecodeError)` | `DecodeFailed` | None | Drop |
//! | all phases | `Err(Final f)` | `Failed(f)` | None | Drop |
//! | `RetryWait`, size known | `RetryDue` | `Idle` | None | Keep |
//! | `RetryWait`, no size | `RetryDue` | `Probing` | Send | Keep |
//! | `Missing { n }` | `RetryDue`, new document revision | `ReprobingMissing { 1 }` | Send | Keep |
//! | `Missing { n }`, `n` below the limit | `RetryDue`, wait ended | `ReprobingMissing { n + 1 }` | Send | Keep |
//! | `Missing { n }`, `n` at the limit | Wait ended | no change | None | Keep |
//! | `DecodeFailed` | `RetryDue`, new document revision | `RetryingDecode` | Send | Keep |
//! | `RetryWait` | `Wake` | `Idle` | None | Keep |
//! | `Missing { n }` | `Wake` | `Missing { 0 }`, due immediately | None | Keep |
//! | all other phases | `Wake` | no change | None | Keep |
//! | `ReadyToUpload` | Visible, texture budget free | `Idle` with new `T` | None | Replace |
//! | `ReadyToUpload`, no `T` | Visible, texture budget full | `WaitingForBudget` | None | Keep |
//! | in flight | `ScrolledOut` | `Idle` | Cancel | Keep |
//! | `ReadyToUpload`, `WaitingForBudget` | `ScrolledOut` | `Idle` | None | Keep |
//! | `Idle`, `RetryWait`, `Missing { n }`, `DecodeFailed`, `Failed(f)` | `ScrolledOut` | no change | None | Keep |
//! | in flight | `Refetch(size)` | `Idle` with `size` | Cancel | Drop |
//! | not in flight | `Refetch(size)` | `Idle` with `size` | None | Drop |
//! | in flight | `PanelOffscreen` | `Idle` | Cancel | Drop |
//! | `Idle`, `ReadyToUpload`, `WaitingForBudget` | `PanelOffscreen` | `Idle` | None | Drop |
//! | `RetryWait`, `Missing { n }`, `DecodeFailed`, `Failed(f)` | `PanelOffscreen` | no change | None | Drop |
//!
//! `RetryDue` occurs for a visible entry when its wait ended or the document revision advanced,
//! the request budget is free and the per-picture decode rate permits one more request.
//! [`super::retry`] gives the rule and makes the decision.
//! `Wake` is [`super::ConversationImageCache::wake_transient_retries`] (a sync reconnect).
//! `Refetch` is [`super::ConversationImageCache::refetch_asset`] (the picture content changed).

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use egui::{TextureHandle, TextureId};
use horizon_core::conversation_assets::ImageLoadFailure;
use horizon_core::picture::PreviewPicture;

use super::super::embed::{ImageEmbedPaintState, PlaceholderVisual, SHIMMER_REPAINT_INTERVAL};
use super::super::image_budget::MAX_REDECODES_PER_IMAGE_PER_WINDOW;

/// A transient failure asks for its own repaint at the retry time only this
/// many times in sequence. Once reached, requests stop and the card paints the
/// failed state in its reserved box with a typed reason instead of a bare resting placeholder.
pub const MAX_SELF_SCHEDULED_TRANSIENT_RETRIES: u8 = 6;

/// Maximum number of re-probes in sequence that the end of a wait starts for a
/// missing (`NotFound`) picture. A new document revision or a wake starts the
/// sequence again, see [`super::retry`].
pub const MAX_MISSING_REPROBES: u8 = 4;

/// Delay before showing the loading picture skeleton so fast loads (< 120 ms)
/// never flash.
pub const LOADING_SHOW_DELAY_SECS: f64 = 0.120;

/// Minimum dwell time once the loading picture skeleton becomes visible
/// (250 ms) so loads finishing just after 120 ms never flicker.
pub const LOADING_MIN_VISIBLE_SECS: f64 = 0.250;

/// Floating-point tolerance (1 microsecond) so stepped-clock boundary checks at
/// exact `started_at + 0.120` or `shown_at + 0.250` never miss by `1e-16` s.
pub(super) const GATE_TIME_EPSILON_SECS: f64 = 1e-6;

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

/// Phase of the anti-flash loading gate supplied to [`visual_for`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadingGateStage {
    Idle,
    Pending,
    Visible,
    MinVisibleHold,
}

/// Whether pixel dimensions of the picture are known (from the document or cache).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PictureDimensions {
    Known,
    Unknown,
}

/// Whether reduced motion is active (`style.animation_time <= 0.0`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MotionMode {
    Normal,
    Reduced,
}

/// Complete state of one picture embed for [`visual_for`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PictureVisualState<T = (), F = ()> {
    Missing {
        gate: LoadingGateStage,
        dims: PictureDimensions,
        motion: MotionMode,
    },
    QueuedForProbe {
        gate: LoadingGateStage,
        dims: PictureDimensions,
        motion: MotionMode,
    },
    QueuedForDecode {
        gate: LoadingGateStage,
        dims: PictureDimensions,
        motion: MotionMode,
    },
    Probing {
        gate: LoadingGateStage,
        dims: PictureDimensions,
        motion: MotionMode,
    },
    Decoding {
        gate: LoadingGateStage,
        dims: PictureDimensions,
        motion: MotionMode,
    },
    HandoffFrame {
        gate: LoadingGateStage,
        dims: PictureDimensions,
        motion: MotionMode,
    },
    WaitingForBudget {
        gate: LoadingGateStage,
        dims: PictureDimensions,
        motion: MotionMode,
    },
    WaitingForCapacity {
        gate: LoadingGateStage,
        dims: PictureDimensions,
        motion: MotionMode,
    },
    RetryWait {
        gate: LoadingGateStage,
        dims: PictureDimensions,
        motion: MotionMode,
    },
    Ready {
        texture: T,
        gate: LoadingGateStage,
        dims: PictureDimensions,
        motion: MotionMode,
    },
    Failed {
        failure: F,
        gate: LoadingGateStage,
        dims: PictureDimensions,
        motion: MotionMode,
    },
}

impl<T, F> PictureVisualState<T, F> {
    #[must_use]
    pub const fn gate(&self) -> LoadingGateStage {
        match self {
            Self::Missing { gate, .. }
            | Self::QueuedForProbe { gate, .. }
            | Self::QueuedForDecode { gate, .. }
            | Self::Probing { gate, .. }
            | Self::Decoding { gate, .. }
            | Self::HandoffFrame { gate, .. }
            | Self::WaitingForBudget { gate, .. }
            | Self::WaitingForCapacity { gate, .. }
            | Self::RetryWait { gate, .. }
            | Self::Ready { gate, .. }
            | Self::Failed { gate, .. } => *gate,
        }
    }
}

/// Complete visual decision produced by [`visual_for`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PictureVisual<T = (), F = ()> {
    Placeholder(PlaceholderVisual),
    Ready(T),
    Failed(F),
}

/// Single total function deciding what a picture embed paints.
///
/// Contract:
/// - [`PlaceholderVisual::AntiFlashDelay`] is returned ONLY while the gate is
///   [`LoadingGateStage::Pending`] (for a loading or queued entry, bounded to
///   [`LOADING_SHOW_DELAY_SECS`]) or for [`PictureVisualState::HandoffFrame`]
///   while the gate is `Idle` or `Pending`.
/// - Queued entries (`QueuedForProbe`, `QueuedForDecode`), active entries
///   (`Probing`, `Decoding`), and `HandoffFrame` share the same loading visual
///   once the gate reaches [`LoadingGateStage::Visible`], with shimmer enabled
///   only under [`MotionMode::Normal`].
/// - [`LoadingGateStage::MinVisibleHold`] holds a non-shimmering loading
///   placeholder (`shimmer: false`) for every non-missing, non-failed state
///   until [`LOADING_MIN_VISIBLE_SECS`] expires.
/// - [`PictureVisualState::Missing`], [`PictureVisualState::WaitingForBudget`],
///   and [`PictureVisualState::RetryWait`] never paint `AntiFlashDelay`.
#[must_use]
pub const fn visual_for<T: Copy, F: Copy>(state: PictureVisualState<T, F>) -> PictureVisual<T, F> {
    use LoadingGateStage as G;
    use MotionMode as M;
    use PictureDimensions as D;
    use PictureVisual as V;
    use PictureVisualState as S;
    use PlaceholderVisual as P;

    match state {
        S::Missing {
            gate: G::Idle | G::Pending | G::Visible | G::MinVisibleHold,
            dims: D::Known | D::Unknown,
            motion: M::Normal | M::Reduced,
        } => V::Placeholder(P::Static),

        S::QueuedForProbe { gate, dims, motion }
        | S::QueuedForDecode { gate, dims, motion }
        | S::Probing { gate, dims, motion }
        | S::Decoding { gate, dims, motion } => match (gate, dims, motion) {
            (G::Idle, D::Known | D::Unknown, M::Normal | M::Reduced) => V::Placeholder(P::Static),
            (G::Pending, D::Known | D::Unknown, M::Normal | M::Reduced) => V::Placeholder(P::AntiFlashDelay),
            (G::Visible, D::Known | D::Unknown, M::Normal) => V::Placeholder(P::Loading { shimmer: true }),
            (G::Visible, D::Known | D::Unknown, M::Reduced)
            | (G::MinVisibleHold, D::Known | D::Unknown, M::Normal | M::Reduced) => {
                V::Placeholder(P::Loading { shimmer: false })
            }
        },

        S::HandoffFrame { gate, dims, motion } => match (gate, dims, motion) {
            (G::Idle | G::Pending, D::Known | D::Unknown, M::Normal | M::Reduced) => V::Placeholder(P::AntiFlashDelay),
            (G::Visible, D::Known | D::Unknown, M::Normal) => V::Placeholder(P::Loading { shimmer: true }),
            (G::Visible, D::Known | D::Unknown, M::Reduced)
            | (G::MinVisibleHold, D::Known | D::Unknown, M::Normal | M::Reduced) => {
                V::Placeholder(P::Loading { shimmer: false })
            }
        },

        S::WaitingForCapacity { gate, dims, motion } => match (gate, dims, motion) {
            (G::Pending, D::Known | D::Unknown, M::Normal | M::Reduced) => V::Placeholder(P::AntiFlashDelay),
            (G::Idle | G::Visible | G::MinVisibleHold, D::Known | D::Unknown, M::Normal | M::Reduced) => {
                V::Placeholder(P::Loading { shimmer: false })
            }
        },

        S::WaitingForBudget { gate, dims, motion } | S::RetryWait { gate, dims, motion } => {
            match (gate, dims, motion) {
                (G::Idle | G::Pending | G::Visible, D::Known | D::Unknown, M::Normal | M::Reduced) => {
                    V::Placeholder(P::Static)
                }
                (G::MinVisibleHold, D::Known | D::Unknown, M::Normal | M::Reduced) => {
                    V::Placeholder(P::Loading { shimmer: false })
                }
            }
        }

        S::Ready {
            texture,
            gate,
            dims,
            motion,
        } => match (gate, dims, motion) {
            (G::Idle | G::Pending | G::Visible, D::Known | D::Unknown, M::Normal | M::Reduced) => V::Ready(texture),
            (G::MinVisibleHold, D::Known | D::Unknown, M::Normal | M::Reduced) => {
                V::Placeholder(P::Loading { shimmer: false })
            }
        },

        S::Failed {
            failure,
            gate: G::Idle | G::Pending | G::Visible | G::MinVisibleHold,
            dims: D::Known | D::Unknown,
            motion: M::Normal | M::Reduced,
        } => V::Failed(failure),
    }
}

/// Gate repaint wake policy derived directly from [`visual_for`] and visibility.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateRepaintPolicy {
    None,
    UntilShowDelay,
    ShimmerInterval,
    UntilMinVisibleEnd,
}

/// Pure repaint wake policy for a picture state and on-screen visibility flag.
#[must_use]
pub const fn repaint_policy_for<T: Copy, F: Copy>(
    state: PictureVisualState<T, F>,
    on_screen: bool,
) -> GateRepaintPolicy {
    use GateRepaintPolicy as R;
    use LoadingGateStage as G;
    use PictureVisual as V;
    use PlaceholderVisual as P;

    if !on_screen {
        return R::None;
    }
    let gate = state.gate();
    match (visual_for(state), gate) {
        (V::Placeholder(P::AntiFlashDelay), G::Pending) => R::UntilShowDelay,
        (V::Placeholder(P::Loading { shimmer: true }), G::Visible) => R::ShimmerInterval,
        (V::Placeholder(P::Loading { shimmer: false }), G::MinVisibleHold) => R::UntilMinVisibleEnd,
        (V::Placeholder(P::AntiFlashDelay), G::Idle | G::Visible | G::MinVisibleHold)
        | (V::Placeholder(P::Loading { shimmer: true }), G::Idle | G::Pending | G::MinVisibleHold)
        | (V::Placeholder(P::Loading { shimmer: false }), G::Idle | G::Pending | G::Visible)
        | (
            V::Placeholder(P::Static) | V::Ready(_) | V::Failed(_),
            G::Idle | G::Pending | G::Visible | G::MinVisibleHold,
        ) => R::None,
    }
}

/// Derive the paint state for an asset that has no entry in the cache.
#[must_use]
pub(super) const fn missing_paint_state(hint_size: Option<[u32; 2]>, reduced_motion: bool) -> ImageEmbedPaintState {
    let dims = if hint_size.is_some() {
        PictureDimensions::Known
    } else {
        PictureDimensions::Unknown
    };
    let motion = if reduced_motion {
        MotionMode::Reduced
    } else {
        MotionMode::Normal
    };
    let visual = match visual_for(PictureVisualState::<TextureId, ImageLoadFailure>::Missing {
        gate: LoadingGateStage::Idle,
        dims,
        motion,
    }) {
        PictureVisual::Placeholder(visual) => visual,
        PictureVisual::Ready(_) | PictureVisual::Failed(_) => PlaceholderVisual::Static,
    };
    ImageEmbedPaintState::Placeholder {
        known_size: hint_size,
        byte_len: None,
        visual,
    }
}

#[derive(Clone, Copy, Debug, Default)]
enum LoadingGateState {
    #[default]
    Idle,
    Pending {
        started_at: f64,
    },
    Visible {
        shown_at: f64,
    },
    MinVisibleHold {
        shown_at: f64,
    },
}

/// Deterministic stepped-clock anti-flash gate for picture placeholders: shown
/// only after [`LOADING_SHOW_DELAY_SECS`] (120 ms), then held visible for at
/// least [`LOADING_MIN_VISIBLE_SECS`] (250 ms).
#[derive(Clone, Copy, Debug, Default)]
pub struct PlaceholderLoadingGate {
    state: LoadingGateState,
}

impl PlaceholderLoadingGate {
    pub const fn reset(&mut self) {
        self.state = LoadingGateState::Idle;
    }

    #[must_use]
    pub fn update(&mut self, loading: bool, now_secs: f64, reduced_motion: bool) -> LoadingGateOutput {
        let now = if now_secs.is_finite() { now_secs } else { 0.0 };
        match self.state {
            LoadingGateState::Idle => {
                if loading {
                    self.state = LoadingGateState::Pending { started_at: now };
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
            LoadingGateState::Pending { started_at } => {
                if !loading {
                    self.state = LoadingGateState::Idle;
                    return LoadingGateOutput {
                        visible: false,
                        next_wake: None,
                    };
                }
                if now < started_at {
                    self.state = LoadingGateState::Pending { started_at: now };
                    return LoadingGateOutput {
                        visible: false,
                        next_wake: Some(Duration::from_secs_f64(LOADING_SHOW_DELAY_SECS)),
                    };
                }
                let elapsed = now - started_at;
                if elapsed + GATE_TIME_EPSILON_SECS >= LOADING_SHOW_DELAY_SECS {
                    self.state = LoadingGateState::Visible { shown_at: now };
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
            LoadingGateState::Visible { shown_at } | LoadingGateState::MinVisibleHold { shown_at } => {
                if loading {
                    let clamped_shown = shown_at.min(now);
                    self.state = LoadingGateState::Visible {
                        shown_at: clamped_shown,
                    };
                    LoadingGateOutput {
                        visible: true,
                        next_wake: (!reduced_motion).then_some(SHIMMER_REPAINT_INTERVAL),
                    }
                } else if now < shown_at || (now - shown_at) + GATE_TIME_EPSILON_SECS >= LOADING_MIN_VISIBLE_SECS {
                    self.state = LoadingGateState::Idle;
                    LoadingGateOutput {
                        visible: false,
                        next_wake: None,
                    }
                } else {
                    self.state = LoadingGateState::MinVisibleHold { shown_at };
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
    pub fn stage_at(&self, loading: bool, now_secs: f64) -> LoadingGateStage {
        let now = if now_secs.is_finite() { now_secs } else { 0.0 };
        match self.state {
            LoadingGateState::Idle => LoadingGateStage::Idle,
            LoadingGateState::Pending { started_at } => {
                if !loading {
                    LoadingGateStage::Idle
                } else if now >= started_at && (now - started_at) + GATE_TIME_EPSILON_SECS >= LOADING_SHOW_DELAY_SECS {
                    LoadingGateStage::Visible
                } else {
                    LoadingGateStage::Pending
                }
            }
            LoadingGateState::Visible { shown_at } | LoadingGateState::MinVisibleHold { shown_at } => {
                if loading {
                    LoadingGateStage::Visible
                } else if now >= shown_at && (now - shown_at) + GATE_TIME_EPSILON_SECS < LOADING_MIN_VISIBLE_SECS {
                    LoadingGateStage::MinVisibleHold
                } else {
                    LoadingGateStage::Idle
                }
            }
        }
    }

    #[must_use]
    pub const fn stage(&self) -> LoadingGateStage {
        match self.state {
            LoadingGateState::Idle => LoadingGateStage::Idle,
            LoadingGateState::Pending { .. } => LoadingGateStage::Pending,
            LoadingGateState::Visible { .. } => LoadingGateStage::Visible,
            LoadingGateState::MinVisibleHold { .. } => LoadingGateStage::MinVisibleHold,
        }
    }

    /// Resolve a [`GateRepaintPolicy`] from [`repaint_policy_for`] into the
    /// concrete wake duration for this gate at `now_secs`.
    #[must_use]
    pub fn wake_for_policy(&self, policy: GateRepaintPolicy, now_secs: f64) -> Option<Duration> {
        let now = if now_secs.is_finite() { now_secs } else { 0.0 };
        match policy {
            GateRepaintPolicy::None => None,
            GateRepaintPolicy::UntilShowDelay => match self.state {
                LoadingGateState::Pending { started_at } => {
                    let remaining = (LOADING_SHOW_DELAY_SECS - (now - started_at).max(0.0)).max(0.001);
                    Some(Duration::from_secs_f64(remaining))
                }
                LoadingGateState::Idle | LoadingGateState::Visible { .. } | LoadingGateState::MinVisibleHold { .. } => {
                    None
                }
            },
            GateRepaintPolicy::ShimmerInterval => Some(SHIMMER_REPAINT_INTERVAL),
            GateRepaintPolicy::UntilMinVisibleEnd => match self.state {
                LoadingGateState::Visible { shown_at } | LoadingGateState::MinVisibleHold { shown_at } => {
                    let remaining = (LOADING_MIN_VISIBLE_SECS - (now - shown_at).max(0.0)).max(0.001);
                    Some(Duration::from_secs_f64(remaining))
                }
                LoadingGateState::Idle | LoadingGateState::Pending { .. } => None,
            },
        }
    }

    #[cfg(test)]
    #[must_use]
    pub const fn is_visible(&self) -> bool {
        matches!(
            self.state,
            LoadingGateState::Visible { .. } | LoadingGateState::MinVisibleHold { .. }
        )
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
    RequestRefused,
    UnsupportedByHome,
    StreamNotReady,
}

impl FinalFailure {
    pub(super) const fn as_load_failure(self) -> ImageLoadFailure {
        match self {
            Self::Refused => ImageLoadFailure::Refused,
            Self::TooLarge => ImageLoadFailure::TooLarge,
            Self::RequestRefused => ImageLoadFailure::RequestRefused,
            Self::UnsupportedByHome => ImageLoadFailure::UnsupportedByHome,
            Self::StreamNotReady => ImageLoadFailure::StreamNotReady,
        }
    }
}

/// Class of an [`ImageLoadFailure`]. See the module documentation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FailureClass {
    Transient,
    Missing,
    DecodeError,
    Final(FinalFailure),
}

pub(super) const fn classify_failure(failure: ImageLoadFailure) -> FailureClass {
    match failure {
        ImageLoadFailure::Transient => FailureClass::Transient,
        ImageLoadFailure::Missing => FailureClass::Missing,
        ImageLoadFailure::Refused => FailureClass::Final(FinalFailure::Refused),
        ImageLoadFailure::TooLarge => FailureClass::Final(FinalFailure::TooLarge),
        ImageLoadFailure::DecodeError => FailureClass::DecodeError,
        ImageLoadFailure::RequestRefused => FailureClass::Final(FinalFailure::RequestRefused),
        ImageLoadFailure::UnsupportedByHome => FailureClass::Final(FinalFailure::UnsupportedByHome),
        ImageLoadFailure::StreamNotReady => FailureClass::Final(FinalFailure::StreamNotReady),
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
    /// Shared backend capacity (device-wide in-flight cap or worker queue) is
    /// full now. Not a failure: paints the waiting loading visual with zero
    /// repaints at rest and retries once capacity frees.
    WaitingForCapacity,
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
    /// Backend refused to start a request with no other in-flight job to wake
    /// it. Paints the failed state with `failure` at rest and retries on a
    /// new document revision, reconnect wake, or scroll back into view.
    SubmitRefused {
        failure: ImageLoadFailure,
        failed_at_revision: u64,
    },
    /// The picture did not decode. A new document revision requests it again.
    DecodeFailed {
        failed_at_revision: u64,
    },
    /// The retry of a decode error is in flight. The failure tile stays.
    RetryingDecode {
        cancel: Arc<AtomicBool>,
        sent_at_revision: u64,
        requested_max_side: u32,
    },
    Failed(FinalFailure),
}

pub(super) struct ImageEntry {
    /// The size of the picture file. Set it only with [`ImageEntry::learn_size`].
    pub(super) known_size: Option<[u32; 2]>,
    pub(super) standard_box: super::standard_box::StandardBox,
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
            standard_box: super::standard_box::StandardBox::NotShown,
            byte_len: None,
            uploaded: None,
            job,
            last_used_frame: frame,
            transient_attempts: 0,
            recent_decodes: [None; MAX_REDECODES_PER_IMAGE_PER_WINDOW as usize],
            loading_gate: PlaceholderLoadingGate {
                state: LoadingGateState::Idle,
            },
        }
    }

    /// Map this entry and its gate/dimension/motion inputs into the single
    /// [`PictureVisualState`] enum consumed by [`visual_for`].
    pub(super) fn visual_state(
        &self,
        gate: LoadingGateStage,
        dims: PictureDimensions,
        motion: MotionMode,
    ) -> PictureVisualState<TextureId, ImageLoadFailure> {
        match (&self.job, &self.uploaded) {
            (EntryJobState::Failed(failure), Some(_) | None) => PictureVisualState::Failed {
                failure: failure.as_load_failure(),
                gate,
                dims,
                motion,
            },
            (EntryJobState::Missing { .. } | EntryJobState::ReprobingMissing { .. }, Some(_) | None) => {
                PictureVisualState::Failed {
                    failure: ImageLoadFailure::Missing,
                    gate,
                    dims,
                    motion,
                }
            }
            (EntryJobState::DecodeFailed { .. } | EntryJobState::RetryingDecode { .. }, Some(_) | None) => {
                PictureVisualState::Failed {
                    failure: ImageLoadFailure::DecodeError,
                    gate,
                    dims,
                    motion,
                }
            }
            (
                EntryJobState::Idle
                | EntryJobState::Probing { .. }
                | EntryJobState::Decoding { .. }
                | EntryJobState::ReadyToUpload { .. }
                | EntryJobState::WaitingForBudget
                | EntryJobState::WaitingForCapacity
                | EntryJobState::RetryWait { .. }
                | EntryJobState::SubmitRefused { .. },
                Some(uploaded),
            ) => PictureVisualState::Ready {
                texture: uploaded.texture.id(),
                gate,
                dims,
                motion,
            },
            (EntryJobState::Idle, None) => match self.known_size {
                None => PictureVisualState::QueuedForProbe { gate, dims, motion },
                Some(_) => PictureVisualState::QueuedForDecode { gate, dims, motion },
            },
            (EntryJobState::Probing { .. }, None) => PictureVisualState::Probing { gate, dims, motion },
            (EntryJobState::Decoding { .. }, None) => PictureVisualState::Decoding { gate, dims, motion },
            (EntryJobState::ReadyToUpload { .. }, None) => PictureVisualState::HandoffFrame { gate, dims, motion },
            (EntryJobState::WaitingForBudget, None) => PictureVisualState::WaitingForBudget { gate, dims, motion },
            (EntryJobState::WaitingForCapacity, None) => PictureVisualState::WaitingForCapacity { gate, dims, motion },
            (EntryJobState::RetryWait { .. }, None) => {
                if self.transient_attempts >= MAX_SELF_SCHEDULED_TRANSIENT_RETRIES {
                    PictureVisualState::Failed {
                        failure: ImageLoadFailure::Transient,
                        gate,
                        dims,
                        motion,
                    }
                } else {
                    PictureVisualState::RetryWait { gate, dims, motion }
                }
            }
            (EntryJobState::SubmitRefused { failure, .. }, None) => PictureVisualState::Failed {
                failure: *failure,
                gate,
                dims,
                motion,
            },
        }
    }

    /// Whether [`visual_for`] classifies this entry as actively loading or
    /// queued for loading (so the anti-flash loading gate runs for it).
    pub(super) fn wants_loading_gate(&self) -> bool {
        matches!(
            visual_for(self.visual_state(
                LoadingGateStage::Pending,
                PictureDimensions::Unknown,
                MotionMode::Normal,
            )),
            PictureVisual::Placeholder(PlaceholderVisual::AntiFlashDelay)
        )
    }

    /// Whether [`visual_for`] classifies this entry as a failure tile.
    pub(super) fn is_failed_visual(&self) -> bool {
        matches!(
            visual_for(self.visual_state(LoadingGateStage::Idle, PictureDimensions::Unknown, MotionMode::Normal,)),
            PictureVisual::Failed(_)
        )
    }

    /// Derive the full [`ImageEmbedPaintState`] through [`visual_for`] at `frame_time_secs`.
    pub(super) fn paint_state(
        &self,
        hint_size: Option<[u32; 2]>,
        frame_time_secs: f64,
        reduced_motion: bool,
    ) -> ImageEmbedPaintState {
        let file_size = self.known_size.or(hint_size);
        let box_size = self.box_size(hint_size);
        let dims = if file_size.is_some() {
            PictureDimensions::Known
        } else {
            PictureDimensions::Unknown
        };
        let motion = if reduced_motion {
            MotionMode::Reduced
        } else {
            MotionMode::Normal
        };
        let gate = self.loading_gate.stage_at(self.wants_loading_gate(), frame_time_secs);
        match visual_for(self.visual_state(gate, dims, motion)) {
            PictureVisual::Placeholder(visual) => ImageEmbedPaintState::Placeholder {
                known_size: box_size,
                byte_len: self.byte_len,
                visual,
            },
            PictureVisual::Ready(texture_id) => ImageEmbedPaintState::Ready {
                texture_id,
                file_size: file_size.unwrap_or([1, 1]),
                byte_len: self.byte_len,
                standard_box: box_size.is_none() && file_size.is_some(),
            },
            PictureVisual::Failed(failure) => ImageEmbedPaintState::Failed { failure, box_size },
        }
    }

    /// The cancel flag of the request in flight, if the phase has one.
    pub(super) const fn in_flight_cancel(&self) -> Option<&Arc<AtomicBool>> {
        match &self.job {
            EntryJobState::Probing { cancel, .. }
            | EntryJobState::ReprobingMissing { cancel, .. }
            | EntryJobState::RetryingDecode { cancel, .. }
            | EntryJobState::Decoding { cancel, .. } => Some(cancel),
            EntryJobState::Idle
            | EntryJobState::ReadyToUpload { .. }
            | EntryJobState::WaitingForBudget
            | EntryJobState::WaitingForCapacity
            | EntryJobState::RetryWait { .. }
            | EntryJobState::Missing { .. }
            | EntryJobState::SubmitRefused { .. }
            | EntryJobState::DecodeFailed { .. }
            | EntryJobState::Failed(_) => None,
        }
    }

    pub(super) const fn is_in_flight(&self) -> bool {
        self.in_flight_cancel().is_some()
    }

    /// `true` for `RetryWait`, `Missing`, `SubmitRefused`, `DecodeFailed` and `Failed`: phases
    /// that scheduling does not leave except through `RetryDue`, `Wake` or `Refetch`.
    pub(super) const fn is_failure_phase(&self) -> bool {
        match self.job {
            EntryJobState::RetryWait { .. }
            | EntryJobState::Missing { .. }
            | EntryJobState::SubmitRefused { .. }
            | EntryJobState::DecodeFailed { .. }
            | EntryJobState::Failed(_) => true,
            EntryJobState::Idle
            | EntryJobState::Probing { .. }
            | EntryJobState::ReprobingMissing { .. }
            | EntryJobState::RetryingDecode { .. }
            | EntryJobState::Decoding { .. }
            | EntryJobState::ReadyToUpload { .. }
            | EntryJobState::WaitingForBudget
            | EntryJobState::WaitingForCapacity => false,
        }
    }

    pub(super) const fn is_shrinking(&self) -> bool {
        matches!(self.job, EntryJobState::Decoding { is_shrink: true, .. })
    }

    /// Apply one failed outcome to this entry and return any dropped texture.
    pub(super) fn apply_failure(
        &mut self,
        class: FailureClass,
        now: Instant,
        doc_revision: u64,
    ) -> Option<UploadedTexture> {
        match class {
            FailureClass::Transient => {
                match self.job {
                    EntryJobState::Probing { .. }
                    | EntryJobState::RetryingDecode { .. }
                    | EntryJobState::Decoding { .. } => {
                        self.transient_attempts = self.transient_attempts.saturating_add(1);
                        if self.transient_attempts >= MAX_SELF_SCHEDULED_TRANSIENT_RETRIES {
                            self.loading_gate.reset();
                        }
                        self.job = EntryJobState::RetryWait {
                            retry_at: super::retry_time(now, self.transient_attempts),
                            failed_at_revision: doc_revision,
                        };
                    }
                    EntryJobState::ReprobingMissing { missing_retries, .. } => {
                        self.job = EntryJobState::Missing {
                            retry_at: super::retry_time(now, missing_retries),
                            failed_at_revision: doc_revision,
                            missing_retries,
                        };
                    }
                    EntryJobState::Idle
                    | EntryJobState::ReadyToUpload { .. }
                    | EntryJobState::WaitingForBudget
                    | EntryJobState::WaitingForCapacity
                    | EntryJobState::RetryWait { .. }
                    | EntryJobState::Missing { .. }
                    | EntryJobState::SubmitRefused { .. }
                    | EntryJobState::DecodeFailed { .. }
                    | EntryJobState::Failed(_) => {}
                }
                None
            }
            FailureClass::Missing => {
                let missing_retries = match self.job {
                    EntryJobState::ReprobingMissing { missing_retries, .. }
                    | EntryJobState::Missing { missing_retries, .. } => missing_retries,
                    EntryJobState::Idle
                    | EntryJobState::Probing { .. }
                    | EntryJobState::Decoding { .. }
                    | EntryJobState::ReadyToUpload { .. }
                    | EntryJobState::WaitingForBudget
                    | EntryJobState::WaitingForCapacity
                    | EntryJobState::RetryWait { .. }
                    | EntryJobState::SubmitRefused { .. }
                    | EntryJobState::DecodeFailed { .. }
                    | EntryJobState::RetryingDecode { .. }
                    | EntryJobState::Failed(_) => 0,
                };
                self.job = EntryJobState::Missing {
                    retry_at: super::retry_time(now, missing_retries),
                    failed_at_revision: doc_revision,
                    missing_retries,
                };
                self.loading_gate.reset();
                self.uploaded.take()
            }
            FailureClass::DecodeError | FailureClass::Final(_) => {
                self.job = match (class, &self.job) {
                    (FailureClass::Final(failure), _) => EntryJobState::Failed(failure),
                    // A revision that came while the retry was in flight stays due.
                    (_, &EntryJobState::RetryingDecode { sent_at_revision, .. }) => EntryJobState::DecodeFailed {
                        failed_at_revision: sent_at_revision,
                    },
                    _ => EntryJobState::DecodeFailed {
                        failed_at_revision: doc_revision,
                    },
                };
                self.loading_gate.reset();
                self.uploaded.take()
            }
        }
    }
}
