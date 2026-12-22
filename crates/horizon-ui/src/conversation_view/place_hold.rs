//! The document that stays on the screen while the agent prints its transcript
//! again.
//!
//! A clear of the scrollback removes the text that a person reads before the
//! agent prints it again. The view shows the last document until the new one
//! holds the reading position, so the text does not leave the screen.

use std::sync::Arc;

use horizon_conversation::ConversationDocument;

use super::scrollbar_estimate::HistoryExtentInput;
use super::style::ConversationMetrics;
use super::virtual_list::{PlaceFit, REDRAW_SECONDS};

/// Document and history extent of one painted frame.
#[derive(Clone)]
pub(crate) struct ShownDocument {
    pub(crate) document: Arc<ConversationDocument>,
    pub(crate) extent: HistoryExtentInput,
}

/// An active hold of the last painted document.
pub(crate) struct ActivePlaceHold {
    /// `true` when the terminal wrapped its rows again. Without the text the
    /// view then goes to the newest messages.
    pub(crate) after_reflow: bool,
    /// How well the newest document holds the reading position.
    pub(crate) fit: PlaceFit,
    /// Older pages that the hold requested.
    pub(crate) steps: usize,
    /// No older page can add to the newest document.
    pub(crate) exhausted: bool,
    /// Frame time, in seconds, when the newest document was complete first.
    pub(crate) complete_since: Option<f64>,
    /// The newest document did not change for the quiet time.
    pub(crate) is_quiet: bool,
    checked: Option<Arc<ConversationDocument>>,
}

/// A short hold at the end of the conversation, while the agent is between the
/// removal of its live rows and the new copy of them.
#[derive(Clone, Copy, Default)]
struct TailHold {
    /// Frame time, in seconds, of the first frame with the hold.
    since: Option<f64>,
    is_over: bool,
}

/// Last painted document of a view and its hold.
#[derive(Default)]
pub(crate) struct PlaceHold {
    shown: Option<ShownDocument>,
    metrics: Option<ConversationMetrics>,
    active: Option<ActivePlaceHold>,
    tail: Option<TailHold>,
}

impl PlaceHold {
    /// Record the metrics and the time of a frame. Returns the seconds until
    /// the hold at the end of the conversation is over.
    pub(crate) fn note_frame(&mut self, metrics: ConversationMetrics, now: f64) -> Option<f64> {
        self.metrics = Some(metrics);
        let tail = self.tail.as_mut()?;
        let left = REDRAW_SECONDS - (now - *tail.since.get_or_insert(now));
        tail.is_over = left <= 0.0;
        Some(left.max(0.0))
    }

    /// Hold the last painted document at the end of the conversation while
    /// `loses_text`, but not longer than one redraw takes.
    pub(crate) fn hold_tail(&mut self, loses_text: bool) -> bool {
        let is_over = self.tail.is_some_and(|tail| tail.is_over);
        if loses_text && !is_over && self.shown.is_some() {
            self.tail.get_or_insert_default();
            true
        } else {
            self.tail = None;
            false
        }
    }

    /// The next document belongs to another conversation.
    pub(crate) fn forget(&mut self) {
        self.shown = None;
        self.active = None;
        self.tail = None;
    }

    pub(crate) const fn metrics(&self) -> Option<ConversationMetrics> {
        self.metrics
    }

    pub(crate) fn note_shown(&mut self, document: &Arc<ConversationDocument>, extent: HistoryExtentInput) {
        self.shown = Some(ShownDocument {
            document: Arc::clone(document),
            extent,
        });
    }

    pub(crate) fn is_shown(&self, document: &Arc<ConversationDocument>) -> bool {
        self.shown
            .as_ref()
            .is_some_and(|shown| Arc::ptr_eq(&shown.document, document))
    }

    /// Hold the last painted document. Returns `false` when there is none.
    pub(crate) fn start(&mut self, after_reflow: bool) -> bool {
        let Some(shown) = &mut self.shown else {
            return false;
        };
        shown.extent.loading_older = false;
        self.active = Some(ActivePlaceHold {
            after_reflow,
            fit: PlaceFit::Gone,
            steps: 0,
            exhausted: false,
            complete_since: None,
            is_quiet: false,
            checked: None,
        });
        true
    }

    pub(crate) fn release(&mut self) {
        self.active = None;
    }

    pub(crate) const fn active(&self) -> Option<&ActivePlaceHold> {
        self.active.as_ref()
    }

    pub(crate) const fn active_mut(&mut self) -> Option<&mut ActivePlaceHold> {
        self.active.as_mut()
    }

    /// The held document, or `None` without an active hold.
    pub(crate) fn held(&self) -> Option<&ShownDocument> {
        if self.active.is_some() || self.tail.is_some() {
            self.shown.as_ref()
        } else {
            None
        }
    }
}

impl ActivePlaceHold {
    /// Whether `document` still has to be compared with the reading position.
    pub(crate) fn is_unchecked(&self, document: &Arc<ConversationDocument>) -> bool {
        self.checked
            .as_ref()
            .is_none_or(|checked| !Arc::ptr_eq(checked, document))
    }

    pub(crate) fn note_checked(&mut self, document: &Arc<ConversationDocument>, fit: PlaceFit) {
        self.checked = Some(Arc::clone(document));
        self.fit = fit;
        self.exhausted = false;
        self.complete_since = None;
        self.is_quiet = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ResolvedTheme;

    fn document() -> Arc<ConversationDocument> {
        Arc::new(ConversationDocument::from_parts(true, Vec::new(), None, 1, Vec::new()))
    }

    fn hold_with_a_painted_document() -> PlaceHold {
        let mut hold = PlaceHold::default();
        hold.note_shown(&document(), HistoryExtentInput::default());
        hold
    }

    fn metrics() -> ConversationMetrics {
        ConversationMetrics::for_view(760.0, 1.0, ResolvedTheme::Dark)
    }

    #[test]
    fn a_view_without_a_painted_document_has_nothing_to_hold() {
        let mut hold = PlaceHold::default();
        assert!(!hold.start(false));
        assert!(!hold.hold_tail(true));
        assert!(hold.held().is_none());
    }

    #[test]
    fn a_hold_at_the_end_is_over_after_the_time_of_one_redraw() {
        let mut hold = hold_with_a_painted_document();
        assert!(hold.hold_tail(true));
        assert_eq!(hold.note_frame(metrics(), 10.0), Some(REDRAW_SECONDS));
        assert!(hold.hold_tail(true));
        assert!(hold.held().is_some());
        assert_eq!(hold.note_frame(metrics(), 10.0 + REDRAW_SECONDS + 0.01), Some(0.0));
        assert!(!hold.hold_tail(true));
        assert!(hold.held().is_none());
    }

    #[test]
    fn a_hold_at_the_end_is_over_when_the_text_is_back() {
        let mut hold = hold_with_a_painted_document();
        assert!(hold.hold_tail(true));
        assert!(!hold.hold_tail(false));
        assert!(hold.held().is_none());
    }

    #[test]
    fn a_changed_document_starts_the_quiet_time_again() {
        let mut hold = hold_with_a_painted_document();
        assert!(hold.start(false));
        let active = hold.active_mut().expect("an active hold");
        active.exhausted = true;
        active.is_quiet = true;
        active.complete_since = Some(3.0);
        let next = document();
        assert!(active.is_unchecked(&next));
        active.note_checked(&next, PlaceFit::Partial);
        assert!(!active.is_unchecked(&next));
        assert!(!active.exhausted && !active.is_quiet && active.complete_since.is_none());
    }

    #[test]
    fn another_conversation_does_not_show_the_last_document() {
        let mut hold = hold_with_a_painted_document();
        assert!(hold.start(false));
        hold.forget();
        assert!(hold.held().is_none());
        assert!(!hold.start(false));
    }
}
