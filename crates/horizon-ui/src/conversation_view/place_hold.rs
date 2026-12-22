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
use super::virtual_list::PlaceFit;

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

/// Last painted document of a view and its hold.
#[derive(Default)]
pub(crate) struct PlaceHold {
    shown: Option<ShownDocument>,
    metrics: Option<ConversationMetrics>,
    active: Option<ActivePlaceHold>,
}

impl PlaceHold {
    pub(crate) fn note_metrics(&mut self, metrics: ConversationMetrics) {
        self.metrics = Some(metrics);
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
        self.active.as_ref().and(self.shown.as_ref())
    }
}

impl ActivePlaceHold {
    /// Whether `document` still has to be compared with the reading position.
    pub(crate) fn is_unchecked(&self, document: &Arc<ConversationDocument>) -> bool {
        self.checked.as_ref().is_none_or(|checked| !Arc::ptr_eq(checked, document))
    }

    pub(crate) fn note_checked(&mut self, document: &Arc<ConversationDocument>, fit: PlaceFit) {
        self.checked = Some(Arc::clone(document));
        self.fit = fit;
        self.exhausted = false;
        self.complete_since = None;
        self.is_quiet = false;
    }
}
