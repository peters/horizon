//! Free space below the last block.
//!
//! The text above the end can only move up when the conversation gets shorter
//! or the viewport gets taller. A scroll offset that follows the end exactly
//! then moves that text down, although the person did not scroll. The list
//! keeps the first visible block in place and leaves the space below the last
//! block free. New text fills this space before the view scrolls again.

use horizon_conversation::ConversationDocument;

use super::super::style::ConversationMetrics;
use super::{ScrollAnchor, VirtualListState};

/// Part of the viewport that can stay free below the end of a conversation
/// that is at rest.
const MAX_REST_SLACK_FRACTION: f32 = 0.5;
/// Part of the viewport that a document fills, unless the agent is in the
/// middle of a redraw. Smaller than the content at rest, because it is compared
/// with estimated heights.
const REDRAW_CONTENT_FRACTION: f32 = 0.4;
/// Frame time in seconds that an agent can use to draw removed text again.
pub(in crate::conversation_view) const REDRAW_SECONDS: f64 = 0.2;

/// Growth of the space that is only rounding. The scroll area puts the offset on
/// its grid, and each frame would add that difference to the space.
const ROUNDING_PX: f32 = 0.1;

/// Space below the last block and the text that it holds in place.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct TailSlack {
    height: f32,
    /// Space that the held text needs, without the limit for a view at rest.
    needed: f32,
    /// First visible block of the last painted frame. `None` at the start of
    /// the conversation, where a shorter end moves no text.
    place: Option<ScrollAnchor>,
    panel_height: Option<f32>,
    grown_at: f64,
}

impl VirtualListState {
    /// Free space below the last block, part of [`Self::total_height`].
    #[must_use]
    pub const fn tail_slack(&self) -> f32 {
        self.tail_slack.height
    }

    /// Forget the held text, for example when the person asks for the end.
    pub(super) fn clear_tail_slack(&mut self) {
        self.tail_slack.height = 0.0;
        self.tail_slack.needed = 0.0;
        self.tail_slack.place = None;
    }

    /// A person who makes the panel higher asks for more text, not for space.
    pub fn note_panel_height(&mut self, panel_height: f32) {
        if self
            .tail_slack
            .panel_height
            .replace(panel_height)
            .is_some_and(|last| (last - panel_height).abs() > 0.5)
        {
            self.clear_tail_slack();
        }
    }

    /// Whether `doc` is too short to keep the text of a view at the end.
    #[must_use]
    pub fn loses_tail_text(&self, doc: &ConversationDocument, metrics: &ConversationMetrics) -> bool {
        let needed = self.last_viewport_height.unwrap_or(0.0) * REDRAW_CONTENT_FRACTION;
        self.follow_tail
            && self
                .tail_slack
                .place
                .is_some_and(|place| !self.holds_text_below(place, needed, doc, metrics))
    }

    /// The held text in `doc`, before the slots of the last document go away.
    pub(super) fn surviving_tail_place(&self, doc: &ConversationDocument, scroll_pad_top: f32) -> Option<ScrollAnchor> {
        self.surviving_anchor(self.tail_slack.place?, doc, scroll_pad_top)
    }

    pub(super) const fn set_tail_place(&mut self, place: Option<ScrollAnchor>) {
        self.tail_slack.place = place;
    }

    /// Keep the held text at its screen pixel below a list top that moved.
    pub(super) fn shift_tail_place(&mut self, delta: f32) {
        if let Some(place) = &mut self.tail_slack.place {
            place.within_px += delta;
        }
    }

    /// Record the text that the painted frame shows at the top.
    pub fn note_painted_place(&mut self, viewport_height: f32, scroll_pad_top: f32) {
        self.tail_slack.place = if self.scroll_offset_y > 0.0 {
            self.premeasure_anchor(self.scroll_offset_y, viewport_height, scroll_pad_top)
        } else {
            None
        };
    }

    /// Calculate the free space for the current heights.
    ///
    /// Returns the frame time in seconds until a large space has to shrink.
    pub fn update_tail_slack(
        &mut self,
        viewport_height: f32,
        content_pad_y: f32,
        scroll_pad_top: f32,
        now: f64,
    ) -> Option<f64> {
        self.tail_slack.height = 0.0;
        let before = std::mem::take(&mut self.tail_slack.needed);
        let place = self.tail_slack.place?;
        self.find_slot(place.block_id)?;
        let wanted = self.restore_anchor(place, scroll_pad_top, super::AnchorRestoreMode::ExactPx);
        if wanted <= 0.0 || viewport_height <= 0.0 {
            return None;
        }
        let slack = (wanted - (self.total_height() + content_pad_y - viewport_height)).max(0.0);
        let slack = if slack > before && slack <= before + ROUNDING_PX {
            before
        } else {
            slack
        };
        if slack > before + 0.5 {
            self.tail_slack.grown_at = now;
        }
        let at_rest = viewport_height * MAX_REST_SLACK_FRACTION;
        let left = REDRAW_SECONDS - (now - self.tail_slack.grown_at);
        let is_too_large = self.follow_tail && slack > at_rest;
        self.tail_slack.height = slack;
        self.tail_slack.needed = slack;
        if is_too_large && left <= 0.0 {
            self.tail_slack.height = at_rest;
            self.pending_scroll_to_bottom = true;
        }
        (is_too_large && left > 0.0).then_some(left)
    }
}
