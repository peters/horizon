//! Free space below the last block.
//!
//! The text above the end can only move up when the conversation gets shorter
//! or the viewport gets taller. A scroll offset that follows the end exactly
//! then moves that text down, although the person did not scroll. The list
//! keeps the first visible block in place and leaves the space below the last
//! block free for the time of one redraw. New text fills this space before the
//! view scrolls again. When the removed rows do not come back, one eased move
//! removes the space. The composer and the cards are different: the end follows
//! their upper edge in the same frame, unless a pointer button is down.
//!
//! New text moves the text of a view at the end up. While a person presses the
//! message area, the text stays below the pointer. The space is negative then:
//! the end of the list is above the new text. After the release, the view goes
//! to the end.

use egui::Ui;
use horizon_conversation::ConversationDocument;

use super::super::scroll_anim::{SCROLL_ANIM_DURATION_SECS, ease_out_cubic};
use super::super::style::ConversationMetrics;
use super::{ScrollAnchor, VirtualListState};

/// Part of the viewport that a document fills, unless the agent is in the
/// middle of a redraw. Smaller than the content at rest, because it is compared
/// with estimated heights.
const REDRAW_CONTENT_FRACTION: f32 = 0.4;
/// Frame time in seconds that an agent can use to draw removed text again.
pub(in crate::conversation_view) const REDRAW_SECONDS: f64 = 0.2;

/// Time in seconds without a movement of the pointer over the text before the
/// space goes away.
const POINTER_QUIET_SECONDS: f64 = 1.0;
/// Space that is too small for a move, because the scroll area puts the offset
/// on whole pixels.
const MIN_SPACE_PX: f32 = 1.0;

/// Growth of the space that is only rounding. The scroll area puts the offset on
/// its grid, and each frame would add that difference to the space.
const ROUNDING_PX: f32 = 0.1;

/// Space below the last block and the text that it holds in place.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct TailSlack {
    /// Negative while a press holds the text above new text.
    height: f32,
    /// Space that the held text needs, before a move takes a part of it.
    needed: f32,
    /// First visible block of the last painted frame. `None` at the start of
    /// the conversation, where a shorter end moves no text and no older page
    /// can come in, unless a press holds the text.
    place: Option<ScrollAnchor>,
    panel_height: Option<f32>,
    /// Distance from the top of the panel to the composer or the card below the
    /// list, in this frame and in the last painted frame.
    list_end: Option<f32>,
    painted_list_end: Option<f32>,
    grown_at: f64,
    closing: Option<Closing>,
    /// A person presses the message area, or releases it in this frame.
    pressed: bool,
}

/// The eased move that removes the space.
#[derive(Clone, Copy, Debug)]
struct Closing {
    since: f64,
    /// Part of the move that the last painted frame shows.
    painted: f32,
    /// Part of the move that the present frame shows. A frame calculates the
    /// space more than one time, so only a painted frame moves [`Self::painted`].
    shown: f32,
}

/// When and how the space can go away.
#[derive(Clone, Copy, Debug)]
pub(in crate::conversation_view) struct SpaceMotion {
    now: f64,
    /// Remaining frame time in seconds until the person is quiet. `None` while a
    /// pointer button is down: the next input wakes the view.
    quiet_in: Option<f64>,
    /// A pointer button is down since a press on the message area.
    pressed: bool,
    /// A pointer button goes up in this frame.
    released: bool,
    /// The person asked for no animation.
    instant: bool,
}

impl SpaceMotion {
    /// Read the input state. `ui` covers the message area.
    pub(in crate::conversation_view) fn read(ui: &Ui) -> Self {
        let area = ui.max_rect();
        // A panel is in a layer that the canvas moves and zooms.
        let from_window = ui.ctx().layer_transform_from_global(ui.layer_id()).unwrap_or_default();
        let (now, is_down, still_for, pressed, released) = ui.input(|input| {
            let pointer = &input.pointer;
            let is_down = pointer.any_down();
            let origin = pointer.press_origin().map(|origin| from_window * origin);
            let pressed = is_down && origin.is_some_and(|origin| area.contains(origin));
            let still_for = pointer.time_since_last_movement();
            (input.time, is_down, still_for, pressed, pointer.any_released())
        });
        let quiet_in = if is_down {
            None
        } else if ui.rect_contains_pointer(area) {
            Some(POINTER_QUIET_SECONDS - f64::from(still_for))
        } else {
            Some(0.0)
        };
        Self {
            now,
            quiet_in,
            pressed,
            released,
            instant: ui.style().animation_time <= 0.0,
        }
    }
}

impl VirtualListState {
    /// Free space below the last block, part of [`Self::total_height`]. Negative
    /// while a press holds the end of the list above new text.
    #[must_use]
    pub const fn tail_slack(&self) -> f32 {
        self.tail_slack.height
    }

    /// Forget the held text, for example when the person asks for the end.
    pub(super) fn clear_tail_slack(&mut self) {
        self.tail_slack.height = 0.0;
        self.tail_slack.needed = 0.0;
        self.tail_slack.place = None;
        self.tail_slack.closing = None;
    }

    /// Whether the view removes the free space now.
    #[cfg(test)]
    pub(in crate::conversation_view) const fn is_closing_space(&self) -> bool {
        self.tail_slack.closing.is_some()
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

    /// The composer or a card below the list has its upper edge at `list_end`.
    ///
    /// A view at the end goes down with this edge at once, unless a pointer
    /// button is down. Rows between the list and the edge can come back, so they
    /// do not move it.
    pub fn note_list_end(&mut self, list_end: Option<f32>) {
        self.tail_slack.list_end = list_end;
    }

    #[cfg(test)]
    pub(in crate::conversation_view) const fn list_end(&self) -> Option<f32> {
        self.tail_slack.list_end
    }

    /// Distance that the composer or the card went down since the painted frame.
    fn list_end_moved_down(&self) -> f32 {
        self.tail_slack
            .list_end
            .zip(self.tail_slack.painted_list_end)
            .map_or(0.0, |(now, painted)| (now - painted).max(0.0))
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

    /// Height of the painted content, without new text below a held end.
    pub fn height_to_end(&self, painted: f32, content_pad_y: f32) -> f32 {
        if self.tail_slack.height < 0.0 {
            painted.min(self.total_height() + content_pad_y)
        } else {
            painted
        }
    }

    /// Scroll a held end down by at most `distance`, to the new text below it.
    pub fn scroll_held_end(&mut self, distance: f32) -> bool {
        let distance = distance.min(-self.tail_slack.height);
        let moves = self.follow_tail && distance > ROUNDING_PX && self.tail_slack.place.is_some();
        if moves {
            self.shift_tail_place(distance);
            self.pending_scroll_to_bottom = true;
        }
        moves
    }

    /// Record the text that the painted frame shows at the top.
    pub fn note_painted_place(&mut self, viewport_height: f32, scroll_pad_top: f32) {
        if let Some(closing) = &mut self.tail_slack.closing {
            closing.painted = closing.shown;
            self.tail_slack.needed = self.tail_slack.height;
        }
        self.tail_slack.painted_list_end = self.tail_slack.list_end;
        // An older page can come in above text that starts at offset zero.
        let can_move = self.scroll_offset_y > 0.0 || self.synced_history.has_more_above || self.tail_slack.pressed;
        self.tail_slack.place = if can_move {
            self.premeasure_anchor(self.scroll_offset_y, viewport_height, scroll_pad_top)
        } else {
            None
        };
    }

    /// Whether the text from `first_line` to the end, or all loaded text, is
    /// shorter than the viewport.
    ///
    /// The space for text that is not loaded and the free space below the end
    /// are room too.
    pub fn has_room_above(&self, first_line: Option<u64>, metrics: &ConversationMetrics) -> bool {
        let viewport_height = self.last_viewport_height.unwrap_or(0.0);
        let start = first_line.map_or(0.0, |line| {
            let first = self.slots.partition_point(|slot| slot.id.line() < line);
            self.slots.get(first).map_or(self.loaded_height, |slot| slot.y_start)
        });
        let text = self.loaded_height - start + metrics.scroll_pad_top + metrics.scroll_pad_bottom;
        viewport_height > 0.0 && text <= viewport_height
    }

    /// Calculate the free space for the current heights.
    ///
    /// Returns the frame time in seconds until the space has to change again.
    pub(in crate::conversation_view) fn update_tail_slack(
        &mut self,
        viewport_height: f32,
        content_pad_y: f32,
        scroll_pad_top: f32,
        motion: SpaceMotion,
    ) -> Option<f64> {
        let had_hidden_text = self.tail_slack.height < 0.0;
        let wait = self.find_tail_slack(viewport_height, content_pad_y, scroll_pad_top, motion);
        if had_hidden_text && self.tail_slack.height >= 0.0 && self.follow_tail {
            self.pending_scroll_to_bottom = true;
        }
        wait
    }

    fn find_tail_slack(
        &mut self,
        viewport_height: f32,
        content_pad_y: f32,
        scroll_pad_top: f32,
        motion: SpaceMotion,
    ) -> Option<f64> {
        self.tail_slack.height = 0.0;
        let before = std::mem::take(&mut self.tail_slack.needed);
        let closing = self.tail_slack.closing.take();
        // The last pointer position of a press belongs to the text of the last frame.
        let was_pressed = self.tail_slack.pressed && motion.released;
        self.tail_slack.pressed = motion.pressed || was_pressed;
        let place = self.tail_slack.place?;
        self.find_slot(place.block_id)?;
        let mut wanted = self.restore_anchor(place, scroll_pad_top, super::AnchorRestoreMode::ExactPx);
        // Text that a person selects stays below the pointer.
        if self.follow_tail && motion.quiet_in.is_some() && !was_pressed {
            wanted -= self.list_end_moved_down();
        }
        if viewport_height <= 0.0 {
            return None;
        }
        let end = self.total_height() + content_pad_y - viewport_height;
        if self.follow_tail && self.tail_slack.pressed && end > wanted {
            self.tail_slack.height = wanted - end;
            return was_pressed.then_some(0.0);
        }
        if wanted <= 0.0 {
            return None;
        }
        let slack = (wanted - end).max(0.0);
        let slack = if slack > before && slack <= before + ROUNDING_PX {
            before
        } else {
            slack
        };
        if slack > before + 0.5 {
            self.tail_slack.grown_at = motion.now;
        }
        self.tail_slack.height = slack;
        self.tail_slack.needed = slack;
        // A document that fits in the view has space below it in all cases.
        let at_rest = (-end).max(0.0);
        if !self.follow_tail || slack <= at_rest + MIN_SPACE_PX {
            return None;
        }
        let redraw = REDRAW_SECONDS - (motion.now - self.tail_slack.grown_at);
        let wait = motion.quiet_in?.max(redraw);
        if wait > 0.0 {
            return Some(wait);
        }
        self.close_space(slack - at_rest, closing, motion);
        Some(0.0)
    }

    /// Take the next part of `space` away. The text goes down by the same distance.
    fn close_space(&mut self, space: f32, closing: Option<Closing>, motion: SpaceMotion) {
        let mut closing = closing.unwrap_or(Closing {
            since: motion.now,
            painted: 0.0,
            shown: 0.0,
        });
        #[allow(clippy::cast_possible_truncation)]
        let time = ((motion.now - closing.since) / SCROLL_ANIM_DURATION_SECS) as f32;
        closing.shown = if motion.instant { 1.0 } else { ease_out_cubic(time) };
        let part = if closing.shown >= 1.0 {
            1.0
        } else {
            (closing.shown - closing.painted) / (1.0 - closing.painted)
        };
        self.tail_slack.height -= space * part;
        self.tail_slack.closing = Some(closing);
        self.pending_scroll_to_bottom = true;
    }
}
