//! Minimal PTY transport wrapper for a panel: either a local PTY owned by this
//! process or a framed Unix-socket link to an external panel holder.
//!
//! [`PanelPty`] forwards the `alacritty_terminal` event-loop traits
//! (`EventedReadWrite`, `EventedPty`, `OnResize`) to whichever source the panel
//! uses. Over a holder link, [`frames`] encodes input, resize, close, hello,
//! replay, output, exit, and refusal messages with bounded payload sizes.
//!
//! With an [`OutputStop`], the owner of the grid acts at a marker in the output,
//! before the event loop parses the next byte.
#![deny(unsafe_code)]

pub mod frames;
mod panel;
mod socket;
mod stop;

pub use panel::PanelPty;
pub use socket::HolderClose;
pub use stop::{OpenMarkers, OutputMarker, OutputStop};
