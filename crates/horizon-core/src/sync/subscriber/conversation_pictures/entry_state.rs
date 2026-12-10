//! Content identity of one picture entry on an away device (`conversation-pictures-v1`).
//!
//! One picture entry on the away side has two facts, and each fact has one owner:
//!
//! - **Content**: which picture the entry shows and which size its box has. This module owns it.
//!   [`AwayPictureContent`] is plain data and [`transition`] is one pure function with no
//!   wildcard arm. It performs no I/O and starts no thread.
//! - **Phase**: where the transfer of the entry is and what the entry paints. The image cache of
//!   the panel owns it (`EntryJobState` in `horizon-ui`, `conversation_view/image_cache/entry.rs`).
//!
//! This module stores no transfer phase, and the image cache stores no stamp. Thus no fact has
//! two copies that can disagree.
//!
//! # Model
//!
//! - **State.** [`AwayPictureContent`] is one of:
//!   - `Unstamped { delivered }`: no document revision gave a valid stamp for the asset.
//!     `delivered` is the validated wire `original_size` of the last accepted bytes, if any.
//!   - `Stamped { stamp, delivered, mismatch_retried }`: `stamp` is the last valid stamp that a
//!     document revision gave. `mismatch_retried` tells that the entry already fetched the
//!     picture again one time because the delivered size was not the stamp.
//! - **Events.** [`AwayPictureContentEvent`] is one of:
//!   - `Stamp(D)`: a document revision carries the valid stamp `D` for the asset.
//!   - `Delivered(S)`: bytes arrived and decoded with the validated wire `original_size` `S`.
//! - **No event.** A document revision that carries no valid stamp for the asset is not an event.
//!   A stamp that the entry knows stays until a different valid stamp replaces it. The entry
//!   goes away when its asset leaves the document, or when the panel binding or the stream epoch
//!   changes.
//!
//! # Transitions
//!
//! `Keep` means: keep the transfer in flight and the texture, and accept delivered bytes.
//! `Refetch` means: cancel the transfer in flight, drop the texture or the delivered bytes, and
//! fetch the picture again.
//!
//! | State | Event | Condition | Next state | Action |
//! |---|---|---|---|---|
//! | `Unstamped { None }` | `Stamp(D)` | | `Stamped { D, None, false }` | `Keep` |
//! | `Unstamped { Some(S) }` | `Stamp(D)` | `S == D` | `Stamped { D, Some(S), false }` | `Keep` |
//! | `Unstamped { Some(S) }` | `Stamp(D)` | `S != D` | `Stamped { D, None, true }` | `Refetch` |
//! | `Stamped { a, d, m }` | `Stamp(D)` | `D == a` | no change | `Keep` |
//! | `Stamped { a, d, m }` | `Stamp(D)` | `D != a` | `Stamped { D, None, false }` | `Refetch` |
//! | `Unstamped { d }` | `Delivered(S)` | | `Unstamped { Some(S) }` | `Keep` |
//! | `Stamped { D, d, m }` | `Delivered(S)` | `S == D` | `Stamped { D, Some(S), m }` | `Keep` |
//! | `Stamped { D, d, false }` | `Delivered(S)` | `S != D` | `Stamped { D, None, true }` | `Refetch` |
//! | `Stamped { D, d, true }` | `Delivered(S)` | `S != D` | `Stamped { D, Some(S), true }` | `Keep` |
//!
//! # Guarantees
//!
//! 1. **Better knowledge sends nothing.** A first stamp for a picture (`Unstamped` to `Stamp(D)`)
//!    gives `Keep` unless accepted bytes with a different size exist. A stamp that repeats gives
//!    `Keep`.
//! 2. **A content change fetches one time.** A different stamp gives `Refetch` one time. A
//!    delivered size that is not the stamp gives `Refetch` at most one time for each stamp value.
//! 3. **Box size.** [`AwayPictureContent::box_source`] is the only source of the box size. A stamp
//!    wins. Without a stamp, the size of the last accepted bytes is used. The box size thus
//!    changes only when the stamp changes or when bytes with a different size are accepted
//!    without a stamp.
//!
//! # Limits
//!
//! - A stamp is a pair of dimensions. A picture that changes on the home and keeps its dimensions
//!   gives no new stamp, so the away device keeps the old picture until it fetches the picture
//!   for a different cause.

/// Source of the box size of one picture entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AwayPictureBoxSource {
    /// No size is known. The box has the default height.
    Default,
    /// The valid stamp of the document.
    Stamp([u32; 2]),
    /// The validated wire `original_size` of the last accepted bytes.
    Delivered([u32; 2]),
}

impl AwayPictureBoxSource {
    /// Return the dimensions that reserve the box, if a size is known.
    #[must_use]
    pub const fn dims(self) -> Option<[u32; 2]> {
        match self {
            Self::Default => None,
            Self::Stamp(dims) | Self::Delivered(dims) => Some(dims),
        }
    }
}

/// Content identity of one picture entry for one `(panel binding, stream epoch, asset)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AwayPictureContent {
    /// No document revision gave a valid stamp.
    Unstamped { delivered: Option<[u32; 2]> },
    /// A document revision gave the valid stamp `stamp`.
    Stamped {
        stamp: [u32; 2],
        delivered: Option<[u32; 2]>,
        mismatch_retried: bool,
    },
}

impl AwayPictureContent {
    /// Make the content state of a new entry from the validated stamp of its embed, if any.
    #[must_use]
    pub const fn new(stamp: Option<[u32; 2]>) -> Self {
        match stamp {
            Some(stamp) => Self::Stamped {
                stamp,
                delivered: None,
                mismatch_retried: false,
            },
            None => Self::Unstamped { delivered: None },
        }
    }

    /// Return the one source of the box size of this entry.
    #[must_use]
    pub const fn box_source(self) -> AwayPictureBoxSource {
        match self {
            Self::Stamped {
                stamp,
                delivered: Some(_) | None,
                mismatch_retried: true | false,
            } => AwayPictureBoxSource::Stamp(stamp),
            Self::Unstamped { delivered: Some(size) } => AwayPictureBoxSource::Delivered(size),
            Self::Unstamped { delivered: None } => AwayPictureBoxSource::Default,
        }
    }
}

/// Event applied to the content state of one away picture entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AwayPictureContentEvent {
    /// A document revision carries this valid stamp for the asset.
    Stamp([u32; 2]),
    /// Bytes arrived and decoded with this validated wire `original_size`.
    Delivered([u32; 2]),
}

/// Action that [`transition`] gives for one event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AwayPictureContentAction {
    /// Keep the transfer in flight and the texture, and accept delivered bytes.
    Keep,
    /// Cancel the transfer in flight, drop the texture or the delivered bytes, and fetch again.
    Refetch,
}

/// Result of applying one [`AwayPictureContentEvent`] to one [`AwayPictureContent`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AwayPictureContentTransition {
    pub next: AwayPictureContent,
    pub action: AwayPictureContentAction,
}

const fn same_dims(a: [u32; 2], b: [u32; 2]) -> bool {
    a[0] == b[0] && a[1] == b[1]
}

const fn step(next: AwayPictureContent, action: AwayPictureContentAction) -> AwayPictureContentTransition {
    AwayPictureContentTransition { next, action }
}

const fn stamped(stamp: [u32; 2], delivered: Option<[u32; 2]>, mismatch_retried: bool) -> AwayPictureContent {
    AwayPictureContent::Stamped {
        stamp,
        delivered,
        mismatch_retried,
    }
}

use AwayPictureContent as C;
use AwayPictureContentAction as A;
use AwayPictureContentEvent as E;

/// The single pure transition function for the content of one away picture entry.
///
/// Implements the table in the module documentation with no wildcard arm.
#[must_use]
pub const fn transition(state: AwayPictureContent, event: AwayPictureContentEvent) -> AwayPictureContentTransition {
    match (state, event) {
        (C::Unstamped { delivered: None }, E::Stamp(new)) => step(stamped(new, None, false), A::Keep),
        (C::Unstamped { delivered: Some(size) }, E::Stamp(new)) => {
            if same_dims(size, new) {
                step(stamped(new, Some(size), false), A::Keep)
            } else {
                step(stamped(new, None, true), A::Refetch)
            }
        }
        (
            C::Stamped {
                stamp,
                delivered: Some(_) | None,
                mismatch_retried: true | false,
            },
            E::Stamp(new),
        ) => {
            if same_dims(stamp, new) {
                step(state, A::Keep)
            } else {
                step(stamped(new, None, false), A::Refetch)
            }
        }
        (
            C::Unstamped {
                delivered: Some(_) | None,
            },
            E::Delivered(size),
        ) => step(C::Unstamped { delivered: Some(size) }, A::Keep),
        (
            C::Stamped {
                stamp,
                delivered: Some(_) | None,
                mismatch_retried,
            },
            E::Delivered(size),
        ) => {
            if same_dims(size, stamp) || mismatch_retried {
                step(stamped(stamp, Some(size), mismatch_retried), A::Keep)
            } else {
                step(stamped(stamp, None, true), A::Refetch)
            }
        }
    }
}
