//! Adds the pictures of sent messages to the documents of a panel (CONV-32).

use std::collections::HashMap;
use std::sync::Arc;

use horizon_conversation::{AddedCards, ConversationDocument, SentPictures};

use super::{ConversationScrollTracker, ConversationSource};
use crate::panel::PanelId;

/// The cards that each panel has now.
#[derive(Default)]
pub(super) struct SentCards(HashMap<PanelId, PanelCards>);

#[derive(Default)]
struct PanelCards {
    cards: Vec<AddedCards>,
    /// Added to the revision of the reader. The log can name a picture when the terminal did not
    /// change, and one revision must not name two documents.
    changes: u64,
}

impl SentCards {
    pub(super) fn add(
        &mut self,
        panel_id: PanelId,
        pictures: Option<&SentPictures>,
        mut document: ConversationDocument,
    ) -> ConversationDocument {
        let cards = pictures.map(|sent| sent.add_to(&mut document)).unwrap_or_default();
        if cards.is_empty() && !self.0.contains_key(&panel_id) {
            return document;
        }
        let panel = self.0.entry(panel_id).or_default();
        if panel.cards != cards {
            panel.cards = cards;
            panel.changes = panel.changes.saturating_add(1);
        }
        document.revision = document.revision.saturating_add(panel.changes);
        document
    }

    pub(super) fn remove(&mut self, panel_id: PanelId) {
        self.0.remove(&panel_id);
    }
}

/// The pictures that go with the next snapshot of a terminal.
#[derive(Clone, Debug, Default)]
pub(super) struct TrackedPictures {
    sent: Option<Arc<SentPictures>>,
    is_new: bool,
}

impl TrackedPictures {
    /// The pictures for a snapshot, which has them all.
    pub(super) fn take_for_snapshot(&mut self) -> Option<Arc<SentPictures>> {
        self.is_new = false;
        self.sent.clone()
    }
}

impl ConversationScrollTracker {
    /// Set the messages of the session log. Returns `true` if they changed.
    pub(crate) fn set_sent_pictures(&mut self, sent: Option<&Arc<SentPictures>>) -> bool {
        if self.pictures.sent.as_ref() == sent {
            return false;
        }
        self.pictures.sent = sent.cloned();
        self.pictures.is_new = true;
        true
    }

    /// Whether no snapshot has the newest pictures, so an unchanged terminal needs one more.
    pub(crate) const fn has_new_sent_pictures(&self) -> bool {
        self.pictures.is_new
    }
}

impl ConversationSource {
    /// Set the messages that the session log of the agent holds. Returns `true` if they changed.
    pub fn set_sent_pictures(&mut self, sent: Option<&Arc<SentPictures>>) -> bool {
        self.scroll_tracker.set_sent_pictures(sent)
    }

    #[must_use]
    pub const fn sent_pictures(&self) -> Option<&Arc<SentPictures>> {
        self.scroll_tracker.pictures.sent.as_ref()
    }
}
