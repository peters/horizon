//! The published revisions that the home can still compare with (SYNC-121, SYNC-203).
//!
//! One entry is one change, also when the change goes out in parts. A document between two parts
//! is not stored: it is made again when a cursor or a picture request names its revision.

use std::collections::VecDeque;
use std::sync::Arc;

use horizon_conversation::ConversationDocument;

use super::super::document_size::document_bytes;
use super::MAX_CONVERSATION_REVISION_HISTORY;
use super::parts::DividedChange;

/// Limit for the revisions of one live panel in memory. The oldest go first, and the newest stays,
/// also when it alone is larger than this limit.
pub(super) const MAX_REVISION_HISTORY_BYTES: usize = 16 * 1024 * 1024;

#[derive(Default)]
pub(super) struct RevisionHistory(VecDeque<PublishedChange>);

struct PublishedChange {
    document: Arc<ConversationDocument>,
    bytes: usize,
    /// How the change to `document` went out, and the size of its base document.
    divided: Option<(DividedChange, usize)>,
    sent: bool,
}

impl RevisionHistory {
    pub(super) fn push(&mut self, document: Arc<ConversationDocument>) {
        self.push_change(document, None);
    }

    /// Add the last part of a divided change. The number that the document had before the division
    /// leaves the history if no client got it, so the change uses one entry.
    pub(super) fn push_divided(&mut self, document: Arc<ConversationDocument>, change: DividedChange) {
        if self.0.back().is_some_and(|newest| !newest.sent) {
            self.0.pop_back();
        }
        let base_bytes = document_bytes(change.base());
        self.push_change(document, Some((change, base_bytes)));
    }

    fn push_change(&mut self, document: Arc<ConversationDocument>, divided: Option<(DividedChange, usize)>) {
        self.0.push_back(PublishedChange {
            bytes: document_bytes(&document),
            document,
            divided,
            sent: false,
        });
        self.trim(MAX_REVISION_HISTORY_BYTES);
    }

    /// Drop the oldest changes until the rest has at most `limit` bytes and
    /// [`MAX_CONVERSATION_REVISION_HISTORY`] documents, and return its bytes.
    pub(super) fn trim(&mut self, limit: usize) -> usize {
        loop {
            let (documents, bytes) = self.size();
            let fits = documents <= MAX_CONVERSATION_REVISION_HISTORY && bytes <= limit;
            if fits || self.0.len() <= 1 {
                return bytes;
            }
            self.0.pop_front();
        }
    }

    /// The number of documents and their bytes. The base of a change is most often the document of
    /// the change before it: count it once.
    fn size(&self) -> (usize, usize) {
        let mut counted = Vec::with_capacity(2 * self.0.len());
        let mut total = 0;
        let bases = self.0.iter().filter_map(|change| change.divided.as_ref());
        for (document, bytes) in self
            .0
            .iter()
            .map(|change| (&change.document, change.bytes))
            .chain(bases.map(|(change, bytes)| (change.base(), *bytes)))
        {
            let address = Arc::as_ptr(document);
            if !counted.contains(&address) {
                counted.push(address);
                total += bytes;
            }
        }
        (counted.len(), total)
    }

    pub(super) fn mark_newest_sent(&mut self) {
        if let Some(newest) = self.0.back_mut() {
            newest.sent = true;
        }
    }

    /// The document that `revision` names: a whole change, its base, or a state between two parts.
    pub(super) fn find(&self, revision: u64) -> Option<Arc<ConversationDocument>> {
        self.0.iter().find_map(|published| {
            if published.document.revision == revision {
                return Some(Arc::clone(&published.document));
            }
            let (change, _) = published.divided.as_ref()?;
            change.document_at(revision, &published.document)
        })
    }

    /// The last part of the change that `revision` belongs to. Other revisions name themselves.
    pub(super) fn end_of_change(&self, revision: u64) -> u64 {
        self.0
            .iter()
            .filter_map(|published| published.divided.as_ref())
            .find(|(change, _)| change.parts_until(revision).is_some_and(|parts| parts > 0))
            .map_or(revision, |(change, _)| change.last_revision())
    }

    /// The newest change if it went out in parts from `revision` on, with the number of parts that
    /// a client at `revision` already has.
    pub(super) fn newest_in_parts(&self, revision: u64) -> Option<(&DividedChange, usize)> {
        let (change, _) = self.0.back()?.divided.as_ref()?;
        Some((change, change.parts_until(revision)?))
    }

    pub(super) fn newest(&self) -> Option<&Arc<ConversationDocument>> {
        self.0.back().map(|change| &change.document)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    #[cfg(test)]
    pub(super) fn iter(&self) -> impl Iterator<Item = &Arc<ConversationDocument>> {
        self.0.iter().map(|change| &change.document)
    }
}

#[cfg(test)]
mod tests;
