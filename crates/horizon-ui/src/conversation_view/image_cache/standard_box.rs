//! The box that a picture row keeps when its size arrives late.
//!
//! A row with no size has the standard box. A size that arrives does not change a box that
//! the reader sees: when the standard box of a row was on the screen for
//! [`LOADING_SHOW_DELAY_SECS`] or longer and the entry then gets its first size, the row keeps
//! the standard box ([`StandardBox::Kept`]) and the picture is fitted into it. A size that
//! arrives before that time gives the row the box of its size. A kept row takes the box of its
//! size when no part of it is on the screen, where the scroll anchor of the list holds the
//! visible lines in position.
//!
//! The time comes from the monotonic clock of the cache and not from the frame time, because a
//! size can arrive between two frames.

use std::time::Instant;

use super::ConversationImageCache;
use super::entry::{GATE_TIME_EPSILON_SECS, ImageEntry, LOADING_SHOW_DELAY_SECS};

/// Whether the standard box of a row with no size is on the screen, and whether the row keeps
/// that box after its size is known.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum StandardBox {
    /// No part of the row is on the screen, or the row has the box of its size.
    #[default]
    NotShown,
    /// The row has no size and a part of it is on the screen since this time.
    ShownSince(Instant),
    /// The size arrived after the reader saw the standard box. The row keeps the standard box
    /// while a part of it is on the screen.
    Kept,
}

impl ImageEntry {
    /// The size that reserves the box of the row, or `None` for the standard box.
    pub(super) fn box_size(&self, hint_size: Option<[u32; 2]>) -> Option<[u32; 2]> {
        match self.standard_box {
            StandardBox::Kept => None,
            StandardBox::NotShown | StandardBox::ShownSince(_) => self.known_size.or(hint_size),
        }
    }

    /// Set the size of the picture file. A first size that arrives after the standard box was
    /// on the screen for the anti-flash delay does not change the box of the row.
    pub(super) fn learn_size(&mut self, size: [u32; 2], now: Instant) {
        if self.known_size.is_none() {
            self.standard_box = match self.standard_box {
                StandardBox::ShownSince(since)
                    if now.saturating_duration_since(since).as_secs_f64() + GATE_TIME_EPSILON_SECS
                        >= LOADING_SHOW_DELAY_SECS =>
                {
                    StandardBox::Kept
                }
                StandardBox::Kept => StandardBox::Kept,
                StandardBox::NotShown | StandardBox::ShownSince(_) => StandardBox::NotShown,
            };
        }
        self.known_size = Some(size);
    }

    /// Record at the end of a frame whether a part of the row is on the screen. A row that is
    /// not on the screen takes the box of its size.
    pub(super) fn note_row_visible(&mut self, row_visible: bool, hint_size: Option<[u32; 2]>, now: Instant) {
        if !row_visible {
            self.standard_box = StandardBox::NotShown;
        } else if self.standard_box == StandardBox::NotShown && self.known_size.or(hint_size).is_none() {
            self.standard_box = StandardBox::ShownSince(now);
        }
    }
}

impl ConversationImageCache {
    /// Whether the row of `asset` keeps the standard box after its size arrived.
    #[cfg(test)]
    #[must_use]
    pub fn keeps_standard_box(&self, asset: &horizon_conversation::AssetRef) -> bool {
        self.entries
            .get(asset)
            .is_some_and(|entry| entry.standard_box == StandardBox::Kept)
    }

    /// Record for each picture row of this frame and of the frame before whether a part of it
    /// is on the screen. The work is in proportion to the rows that the list painted.
    pub(super) fn sync_standard_boxes(&mut self) {
        let now = (self.clock)();
        for asset in &self.visible_order {
            let Some(req) = self.visible_this_frame.get(asset) else {
                continue;
            };
            if let Some(entry) = self.entries.get_mut(asset) {
                entry.note_row_visible(req.row_visible, req.hint_size, now);
            }
        }
        for asset in &self.visible_prev_frame {
            if !self.visible_this_frame.contains_key(asset)
                && let Some(entry) = self.entries.get_mut(asset)
            {
                entry.note_row_visible(false, None, now);
            }
        }
    }
}
