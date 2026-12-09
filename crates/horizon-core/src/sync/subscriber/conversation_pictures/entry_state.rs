//! Pure state machine for one picture entry on an away device (`conversation-pictures-v1`).
//!
//! This module holds the state and transition rule of one `(panel binding, stream epoch, asset)`
//! picture entry on the away side. It performs no I/O and starts no thread:
//! [`AwayPictureEntryState`] is plain data and [`transition`] is one pure function with no
//! wildcard arm.
//!
//! # Model
//!
//! - **State.** One entry has:
//!   - `stamp`: [`AwayPictureKnownStamp::None`] (embed has `(0, 0)` or out-of-bounds dimensions)
//!     or [`AwayPictureKnownStamp::Dims`] (validated pixel dimensions `D` from the latest document
//!     revision of this panel).
//!   - `transfer`: one of `Idle`, `InFlight`, `Delivered { size: S }`, `FailedTransient`, or
//!     `FailedFinal`.
//!   - `visible`: whether the entry is currently in the viewport.
//!   - `mismatch_retried`: whether this entry has already performed its one refetch after a
//!     stamp/delivered-size disagreement for the current stamp.
//! - **Events.** Every event is one of:
//!   - `DocumentRevision(None)` or `DocumentRevision(Dims(D))`: a newer document revision for the
//!     same panel binding, stream epoch, and asset.
//!   - `BytesDelivered { size: S }`: wire bytes arrived and decoded with validated wire
//!     `original_size == S`.
//!   - `TransferFailed(Transient)`: wire or local transient failure (`Busy`, `NotFound`,
//!     `Disconnected`, `PanelReset`, `Unsubscribed`).
//!   - `TransferFailed(Final)`: wire or local final failure (`TooLarge`, `NotAllowed`,
//!     `NotAPicture`, `DecodeError`).
//!   - `ScrolledOut`: the entry left the viewport.
//!   - `ScrolledIn`: the entry is visible in the viewport.
//!   - `Evicted`: the uploaded texture or pending preview was dropped by GPU budget pressure or
//!     panel off-screen release.
//!   - `EpochOrBindingChanged`: the subscriber, `(node_id, panel_id)`, or `stream_epoch` changed.
//!   - `Timeout`: while `InFlight`, the 20 s away request timeout fired; while `FailedTransient`,
//!     the retry backoff or reconnect wakeup fired.
//!
//! # Guarantees
//!
//! 1. **Content-change-only wire requests.** For one `(panel binding, stream epoch, asset)`, the
//!    away side sends a new wire request (`Send` or `CancelAndSend`) ONLY when:
//!    - the entry becomes visible in `Idle` (initial load, after `Evicted`, or after a prior
//!      in-flight transfer was cancelled on `ScrolledOut`),
//!    - a previous stamp `Dims(a)` becomes `Dims(b)` with `a != b` (content can have changed),
//!    - a delivered size `S` disagrees with a stamp `D` (`S != D`), at most once per stamp, or
//!    - the previous transfer failed with `FailedTransient` and its retry rule fires (`Timeout`
//!      or a newer `DocumentRevision`).
//!
//!    It NEVER sends a new wire request merely because knowledge about the same picture improved
//!    (`None -> Dims(D)` when `Idle`, `InFlight`, `FailedFinal`, or `Delivered { size: D }`).
//! 2. **No texture drop on agreeing stamp.** A texture in `Delivered { size: S }` is never
//!    dropped when `DocumentRevision(Dims(D))` arrives with `D == S`, when
//!    `DocumentRevision(Dims(a))` repeats the same stamp, or when `DocumentRevision(None)`
//!    clears a stamp.
//! 3. **Stamp and delivered size disagreement.** When the document stamp `D` disagrees with the
//!    delivered wire `original_size` `S` (`S != D`):
//!    - **Box size:** the document stamp `D` always wins for the picture box so layout never
//!      jumps when bytes arrive.
//!    - **Refetch:** the picture is fetched again **yes, once** (`mismatch_retried` flips from
//!      `false` to `true`). If the refetch still delivers a size different from `D`, the entry
//!      accepts the delivered texture while keeping box size `D` and sends no further requests
//!      until the stamp changes again.
//!
//! # Full state table
//!
//! Let `vis` be `state.visible`, `mr` be `state.mismatch_retried`, and `req(vis)` mean
//! `(InFlight, Send)` when `vis == true` and `(Idle, None)` when `vis == false`.
//!
//! ## Document revision: `DocumentRevision(None)`
//!
//! | State `(stamp, transfer)` | Next `(stamp, transfer)` | Wire | Texture |
//! |---|---|---|---|
//! | `(None, Idle)` | `(None, Idle)` | `None` | `Keep` |
//! | `(None, InFlight)` | `(None, InFlight)` | `KeepInFlight` | `Keep` |
//! | `(None, Delivered(S))` | `(None, Delivered(S))` | `None` | `Keep` |
//! | `(None, FailedTransient)` | `req(vis)` | `Send` if `vis` else `None` | `Keep` |
//! | `(None, FailedFinal)` | `(None, FailedFinal)` | `None` | `Keep` |
//! | `(Dims(a), Idle)` | `(None, Idle)` (`mr=false`) | `None` | `Keep` |
//! | `(Dims(a), InFlight)` | `(None, InFlight)` (`mr=false`) | `KeepInFlight` | `Keep` |
//! | `(Dims(a), Delivered(S))` | `(None, Delivered(S))` (`mr=false`) | `None` | `Keep` |
//! | `(Dims(a), FailedTransient)` | `(None, req(vis))` (`mr=false`) | `Send` if `vis` else `None` | `Keep` |
//! | `(Dims(a), FailedFinal)` | `(None, FailedFinal)` (`mr=false`) | `None` | `Keep` |
//!
//! ## Document revision: `DocumentRevision(Dims(D))`
//!
//! | State `(stamp, transfer)` | Condition | Next `(stamp, transfer)` | Wire | Texture |
//! |---|---|---|---|---|
//! | `(None, Idle)` | any `D` | `(Dims(D), Idle)` (`mr=false`) | `None` | `Keep` |
//! | `(None, InFlight)` | any `D` | `(Dims(D), InFlight)` (`mr=false`) | `KeepInFlight` | `Keep` |
//! | `(None, Delivered(S))` | `D == S` | `(Dims(D), Delivered(S))` (`mr=false`) | `None` | `Keep` |
//! | `(None, Delivered(S))` | `D != S` | `(Dims(D), req(vis))` (`mr=true`) | `Send` if `vis` else `None` | `Drop` |
//! | `(None, FailedTransient)` | any `D` | `(Dims(D), req(vis))` (`mr=false`) | `Send` if `vis` else `None` | `Keep` |
//! | `(None, FailedFinal)` | any `D` | `(Dims(D), FailedFinal)` (`mr=false`) | `None` | `Keep` |
//! | `(Dims(a), Idle)` | `D == a` | `(Dims(a), Idle)` | `None` | `Keep` |
//! | `(Dims(a), Idle)` | `D != a` | `(Dims(D), req(vis))` (`mr=false`) | `Send` if `vis` else `None` | `Drop` |
//! | `(Dims(a), InFlight)` | `D == a` | `(Dims(a), InFlight)` | `KeepInFlight` | `Keep` |
//! | `(Dims(a), InFlight)` | `D != a` | `(Dims(D), req(vis))` (`mr=false`) | `CancelAndSend` if `vis` else `CancelInFlight` | `Drop` |
//! | `(Dims(a), Delivered(S))` | `D == a` | `(Dims(a), Delivered(S))` | `None` | `Keep` |
//! | `(Dims(a), Delivered(S))` | `D != a` | `(Dims(D), req(vis))` (`mr=false`) | `Send` if `vis` else `None` | `Drop` |
//! | `(Dims(a), FailedTransient)` | `D == a` | `(Dims(a), req(vis))` | `Send` if `vis` else `None` | `Keep` |
//! | `(Dims(a), FailedTransient)` | `D != a` | `(Dims(D), req(vis))` (`mr=false`) | `Send` if `vis` else `None` | `Drop` |
//! | `(Dims(a), FailedFinal)` | `D == a` | `(Dims(a), FailedFinal)` | `None` | `Keep` |
//! | `(Dims(a), FailedFinal)` | `D != a` | `(Dims(D), req(vis))` (`mr=false`) | `Send` if `vis` else `None` | `Drop` |
//!
//! ## Bytes delivered: `BytesDelivered { size: S }`
//!
//! | State `(stamp, transfer)` | Condition | Next `(stamp, transfer)` | Wire | Texture |
//! |---|---|---|---|---|
//! | `(None, InFlight)` | any `S` | `(None, Delivered(S))` | `None` | `AcceptDelivered` |
//! | `(Dims(D), InFlight)` | `S == D` | `(Dims(D), Delivered(S))` | `None` | `AcceptDelivered` |
//! | `(Dims(D), InFlight)` | `S != D && !mr` | `(Dims(D), req(vis))` (`mr=true`) | `Send` if `vis` else `None` | `Drop` |
//! | `(Dims(D), InFlight)` | `S != D && mr` | `(Dims(D), Delivered(S))` | `None` | `AcceptDelivered` |
//! | `(None \| Dims(D), Idle \| Delivered \| FailedTransient \| FailedFinal)` | stale | unchanged | `None` | `Keep` |
//!
//! ## Transfer failed: `TransferFailed(Transient)` and `TransferFailed(Final)`
//!
//! | State `(stamp, transfer)` | Event | Next `(stamp, transfer)` | Wire | Texture |
//! |---|---|---|---|---|
//! | `(stamp, InFlight)` | `TransferFailed(Transient)` | `(stamp, FailedTransient)` | `None` | `Keep` |
//! | `(stamp, InFlight)` | `TransferFailed(Final)` | `(stamp, FailedFinal)` | `None` | `Drop` |
//! | `(stamp, Idle \| Delivered \| FailedTransient \| FailedFinal)` | either | unchanged | `None` | `Keep` |
//!
//! ## Visibility, eviction, reset, and timeout
//!
//! | State `(stamp, transfer)` | `ScrolledOut` (`vis=false`) | `ScrolledIn` (`vis=true`) | `Evicted` | `EpochOrBindingChanged` (`vis=false, mr=false`) | `Timeout` |
//! |---|---|---|---|---|---|
//! | `(stamp, Idle)` | `(stamp, Idle)` / `None` / `Keep` | `(stamp, InFlight)` / `Send` / `Keep` | `(stamp, Idle)` / `None` / `Keep` | `(None, Idle)` / `None` / `Drop` | `(stamp, Idle)` / `None` / `Keep` |
//! | `(stamp, InFlight)` | `(stamp, Idle)` / `CancelInFlight` / `Keep` | `(stamp, InFlight)` / `KeepInFlight` / `Keep` | `(stamp, Idle)` / `CancelInFlight` / `Drop` | `(None, Idle)` / `CancelInFlight` / `Drop` | `(stamp, FailedTransient)` / `CancelInFlight` / `Keep` |
//! | `(stamp, Delivered(S))` | `(stamp, Delivered(S))` / `None` / `Keep` | `(stamp, Delivered(S))` / `None` / `Keep` | `(stamp, Idle)` / `None` / `Drop` | `(None, Idle)` / `None` / `Drop` | `(stamp, Delivered(S))` / `None` / `Keep` |
//! | `(stamp, FailedTransient)` | `(stamp, FailedTransient)` / `None` / `Keep` | `(stamp, FailedTransient)` / `None` / `Keep` | `(stamp, FailedTransient)` / `None` / `Keep` | `(None, Idle)` / `None` / `Drop` | `(stamp, req(vis))` / `Send` if `vis` else `None` / `Keep` |
//! | `(stamp, FailedFinal)` | `(stamp, FailedFinal)` / `None` / `Keep` | `(stamp, FailedFinal)` / `None` / `Keep` | `(stamp, FailedFinal)` / `None` / `Keep` | `(None, Idle)` / `None` / `Drop` | `(stamp, FailedFinal)` / `None` / `Keep` |

/// Dimension stamp known to the away device from the latest document revision of one panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AwayPictureKnownStamp {
    /// Embed is unstamped (`(0, 0)` or out-of-bounds dimensions).
    None,
    /// Embed carries validated pixel dimensions `[width, height]`.
    Dims([u32; 2]),
}

impl AwayPictureKnownStamp {
    /// Construct a known stamp from an already-validated optional dimension pair.
    #[must_use]
    pub const fn from_option(dims: Option<[u32; 2]>) -> Self {
        match dims {
            Some(d) => Self::Dims(d),
            None => Self::None,
        }
    }

    /// Return the validated dimensions, if stamped.
    #[must_use]
    pub const fn as_option(self) -> Option<[u32; 2]> {
        match self {
            Self::None => None,
            Self::Dims(d) => Some(d),
        }
    }
}

/// Transfer lifecycle state of one picture entry on an away device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AwayPictureTransferState {
    Idle,
    InFlight,
    Delivered { size: [u32; 2] },
    FailedTransient,
    FailedFinal,
}

/// Classification of a failed picture transfer on an away device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AwayPictureFailureKind {
    /// Retryable failure (`Busy`, `NotFound`, `Disconnected`, `PanelReset`, `Unsubscribed`).
    Transient,
    /// Non-retryable failure (`TooLarge`, `NotAllowed`, `NotAPicture`, `DecodeError`).
    Final,
}

/// Event applied to one away picture entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AwayPictureEvent {
    /// Newer document revision for the same panel binding, stream epoch, and asset.
    DocumentRevision(AwayPictureKnownStamp),
    /// Wire bytes arrived and decoded with validated wire `original_size`.
    BytesDelivered { size: [u32; 2] },
    /// Active wire transfer failed.
    TransferFailed(AwayPictureFailureKind),
    /// Entry left the viewport.
    ScrolledOut,
    /// Entry entered or is visible in the viewport.
    ScrolledIn,
    /// Uploaded texture or pending preview was evicted (GPU budget or off-screen release).
    Evicted,
    /// Panel binding, subscriber, or `stream_epoch` changed.
    EpochOrBindingChanged,
    /// In-flight request timed out, or transient retry backoff/reconnect timer fired.
    Timeout,
}

/// Wire request action produced by [`transition`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AwayPictureWireAction {
    /// Send no wire request and cancel nothing.
    None,
    /// Keep the currently in-flight wire request running.
    KeepInFlight,
    /// Cancel the currently in-flight wire request.
    CancelInFlight,
    /// Send one new wire request.
    Send,
    /// Cancel the currently in-flight wire request and send one new wire request.
    CancelAndSend,
}

/// Texture cache action produced by [`transition`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AwayPictureTextureAction {
    /// Leave any uploaded texture as is.
    Keep,
    /// Accept and upload the delivered texture.
    AcceptDelivered,
    /// Drop any uploaded texture or discard the delivered bytes.
    Drop,
}

/// Complete state of one picture entry for one `(panel binding, stream epoch, asset)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AwayPictureEntryState {
    pub stamp: AwayPictureKnownStamp,
    pub transfer: AwayPictureTransferState,
    pub visible: bool,
    pub mismatch_retried: bool,
}

impl AwayPictureEntryState {
    /// Create a fresh idle, off-screen entry with the given initial document stamp.
    #[must_use]
    pub const fn new(stamp: AwayPictureKnownStamp) -> Self {
        Self {
            stamp,
            transfer: AwayPictureTransferState::Idle,
            visible: false,
            mismatch_retried: false,
        }
    }

    /// Dimensions that reserve the picture box on screen.
    ///
    /// A validated document stamp always wins for the box. When unstamped, the delivered wire
    /// `original_size` is used once available.
    #[must_use]
    pub const fn box_size(self) -> Option<[u32; 2]> {
        match (self.stamp, self.transfer) {
            (
                AwayPictureKnownStamp::Dims(dims),
                AwayPictureTransferState::Idle
                | AwayPictureTransferState::InFlight
                | AwayPictureTransferState::Delivered { .. }
                | AwayPictureTransferState::FailedTransient
                | AwayPictureTransferState::FailedFinal,
            ) => Some(dims),
            (AwayPictureKnownStamp::None, AwayPictureTransferState::Delivered { size }) => Some(size),
            (
                AwayPictureKnownStamp::None,
                AwayPictureTransferState::Idle
                | AwayPictureTransferState::InFlight
                | AwayPictureTransferState::FailedTransient
                | AwayPictureTransferState::FailedFinal,
            ) => None,
        }
    }
}

/// Result of applying one [`AwayPictureEvent`] to one [`AwayPictureEntryState`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AwayPictureTransition {
    pub next: AwayPictureEntryState,
    pub wire: AwayPictureWireAction,
    pub texture: AwayPictureTextureAction,
}

const fn out(
    stamp: AwayPictureKnownStamp,
    transfer: AwayPictureTransferState,
    visible: bool,
    mismatch_retried: bool,
    wire: AwayPictureWireAction,
    texture: AwayPictureTextureAction,
) -> AwayPictureTransition {
    AwayPictureTransition {
        next: AwayPictureEntryState {
            stamp,
            transfer,
            visible,
            mismatch_retried,
        },
        wire,
        texture,
    }
}

const fn req(
    stamp: AwayPictureKnownStamp,
    visible: bool,
    mismatch_retried: bool,
    cancel_existing: bool,
    texture: AwayPictureTextureAction,
) -> AwayPictureTransition {
    let transfer = if visible {
        AwayPictureTransferState::InFlight
    } else {
        AwayPictureTransferState::Idle
    };
    let wire = match (cancel_existing, visible) {
        (true, true) => AwayPictureWireAction::CancelAndSend,
        (true, false) => AwayPictureWireAction::CancelInFlight,
        (false, true) => AwayPictureWireAction::Send,
        (false, false) => AwayPictureWireAction::None,
    };
    out(stamp, transfer, visible, mismatch_retried, wire, texture)
}

const fn keep(state: AwayPictureEntryState, wire: AwayPictureWireAction) -> AwayPictureTransition {
    out(
        state.stamp,
        state.transfer,
        state.visible,
        state.mismatch_retried,
        wire,
        AwayPictureTextureAction::Keep,
    )
}

const fn same_dims(a: [u32; 2], b: [u32; 2]) -> bool {
    a[0] == b[0] && a[1] == b[1]
}

const fn pick(cond: bool, a: AwayPictureTransition, b: AwayPictureTransition) -> AwayPictureTransition {
    if cond { a } else { b }
}

use AwayPictureEvent as E;
use AwayPictureFailureKind as F;
use AwayPictureKnownStamp as S;
use AwayPictureTextureAction as X;
use AwayPictureTransferState as T;
use AwayPictureWireAction as W;

/// The single pure transition function for one away picture entry.
///
/// Implements the full state table in the module documentation with no wildcard arm.
#[must_use]
pub const fn transition(state: AwayPictureEntryState, event: AwayPictureEvent) -> AwayPictureTransition {
    let (st, tr, vis, mr) = (state.stamp, state.transfer, state.visible, state.mismatch_retried);
    let keep_mr = matches!(st, S::None) && mr;
    match (st, tr, event) {
        (S::None | S::Dims(_), T::InFlight, E::DocumentRevision(S::None)) => {
            out(S::None, T::InFlight, vis, keep_mr, W::KeepInFlight, X::Keep)
        }
        (S::None | S::Dims(_), T::FailedTransient, E::DocumentRevision(S::None)) => {
            req(S::None, vis, keep_mr, false, X::Keep)
        }
        (S::Dims(_), T::Idle | T::Delivered { .. } | T::FailedFinal, E::DocumentRevision(S::None)) => {
            out(S::None, tr, vis, false, W::None, X::Keep)
        }
        (S::None, T::Idle | T::FailedFinal, E::DocumentRevision(S::Dims(d))) => {
            out(S::Dims(d), tr, vis, false, W::None, X::Keep)
        }
        (S::None, T::InFlight, E::DocumentRevision(S::Dims(d))) => {
            out(S::Dims(d), T::InFlight, vis, false, W::KeepInFlight, X::Keep)
        }
        (S::None, T::Delivered { size }, E::DocumentRevision(S::Dims(d))) => pick(
            same_dims(size, d),
            out(S::Dims(d), tr, vis, false, W::None, X::Keep),
            req(S::Dims(d), vis, true, false, X::Drop),
        ),
        (S::None, T::FailedTransient, E::DocumentRevision(S::Dims(d))) => req(S::Dims(d), vis, false, false, X::Keep),
        (S::Dims(a), T::Idle | T::Delivered { .. } | T::FailedFinal, E::DocumentRevision(S::Dims(d))) => pick(
            same_dims(a, d),
            keep(state, W::None),
            req(S::Dims(d), vis, false, false, X::Drop),
        ),
        (S::Dims(a), T::InFlight, E::DocumentRevision(S::Dims(d))) => pick(
            same_dims(a, d),
            keep(state, W::KeepInFlight),
            req(S::Dims(d), vis, false, true, X::Drop),
        ),
        (S::Dims(a), T::FailedTransient, E::DocumentRevision(S::Dims(d))) => pick(
            same_dims(a, d),
            req(S::Dims(a), vis, mr, false, X::Keep),
            req(S::Dims(d), vis, false, false, X::Drop),
        ),
        (S::None, T::InFlight, E::BytesDelivered { size }) => {
            out(S::None, T::Delivered { size }, vis, mr, W::None, X::AcceptDelivered)
        }
        (S::Dims(d), T::InFlight, E::BytesDelivered { size }) => pick(
            same_dims(size, d) || mr,
            out(S::Dims(d), T::Delivered { size }, vis, mr, W::None, X::AcceptDelivered),
            req(S::Dims(d), vis, true, false, X::Drop),
        ),
        (S::None | S::Dims(_), T::InFlight, E::TransferFailed(F::Transient)) => {
            out(st, T::FailedTransient, vis, mr, W::None, X::Keep)
        }
        (S::None | S::Dims(_), T::InFlight, E::TransferFailed(F::Final)) => {
            out(st, T::FailedFinal, vis, mr, W::None, X::Drop)
        }
        (S::None | S::Dims(_), T::InFlight, E::ScrolledOut) => out(st, T::Idle, false, mr, W::CancelInFlight, X::Keep),
        (S::None | S::Dims(_), T::Idle | T::Delivered { .. } | T::FailedTransient | T::FailedFinal, E::ScrolledOut) => {
            out(st, tr, false, mr, W::None, X::Keep)
        }
        (S::None | S::Dims(_), T::Idle, E::ScrolledIn) => out(st, T::InFlight, true, mr, W::Send, X::Keep),
        (S::None | S::Dims(_), T::InFlight, E::ScrolledIn) => out(st, T::InFlight, true, mr, W::KeepInFlight, X::Keep),
        (S::None | S::Dims(_), T::Delivered { .. } | T::FailedTransient | T::FailedFinal, E::ScrolledIn) => {
            out(st, tr, true, mr, W::None, X::Keep)
        }
        (S::None | S::Dims(_), T::InFlight, E::Evicted) => out(st, T::Idle, vis, mr, W::CancelInFlight, X::Drop),
        (S::None | S::Dims(_), T::Delivered { .. }, E::Evicted) => out(st, T::Idle, vis, mr, W::None, X::Drop),
        (S::None | S::Dims(_), T::InFlight, E::EpochOrBindingChanged) => {
            out(S::None, T::Idle, false, false, W::CancelInFlight, X::Drop)
        }
        (
            S::None | S::Dims(_),
            T::Idle | T::Delivered { .. } | T::FailedTransient | T::FailedFinal,
            E::EpochOrBindingChanged,
        ) => out(S::None, T::Idle, false, false, W::None, X::Drop),
        (S::None | S::Dims(_), T::InFlight, E::Timeout) => {
            out(st, T::FailedTransient, vis, mr, W::CancelInFlight, X::Keep)
        }
        (S::None | S::Dims(_), T::FailedTransient, E::Timeout) => req(st, vis, mr, false, X::Keep),
        (S::None, T::Idle | T::Delivered { .. } | T::FailedFinal, E::DocumentRevision(S::None))
        | (
            S::None | S::Dims(_),
            T::Idle | T::Delivered { .. } | T::FailedTransient | T::FailedFinal,
            E::BytesDelivered { .. } | E::TransferFailed(F::Transient | F::Final),
        )
        | (S::None | S::Dims(_), T::Idle | T::FailedTransient | T::FailedFinal, E::Evicted)
        | (S::None | S::Dims(_), T::Idle | T::Delivered { .. } | T::FailedFinal, E::Timeout) => keep(state, W::None),
    }
}
