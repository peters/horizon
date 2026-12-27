//! What Horizon does when Claude Code clears its conversation in a panel.
//!
//! Claude Code prints a marker title just before it erases the screen. Horizon stops its output at that marker, copies
//! the rows in view into the history and writes one [`ClearMark`] below them. Then the output goes on over a screen that
//! did not change. The decision record is `docs/architecture/claude-panel-rendering.md`.

mod keep;
mod mark;
mod marker;
mod size;

pub(crate) use self::mark::ClearMark;
pub(super) use self::marker::ClearMarker;
pub use self::marker::clear_marker;
pub(super) use self::size::resize_below_mark;

#[cfg(test)]
mod tests;
