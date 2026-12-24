//! Bounded per-panel prompt history with Up/Down navigation.

use std::collections::VecDeque;

use super::ComposerLimits;

/// The text that a step puts in the field, with the caret when the step goes
/// back to the draft. A history entry has no caret of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryStep {
    /// Full text of the field after the step.
    pub text: String,
    /// Character index of the caret in the draft that comes back.
    pub caret: Option<usize>,
}

/// Bounded per-panel history of prompts.
///
/// [`Self::step_prev`] keeps the draft aside, and [`Self::step_next`] past the
/// newest entry gives it back. Navigation lasts while the field shows the
/// recalled entry. When the person edits or sends that entry, the draft that was
/// kept aside becomes the newest entry, so no path drops it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PromptHistory {
    entries: VecDeque<String>,
    cursor: Option<usize>,
    stashed_draft: Option<HistoryStep>,
}

impl PromptHistory {
    /// Create an empty history.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: VecDeque::new(),
            cursor: None,
            stashed_draft: None,
        }
    }

    /// Number of stored history entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the history contains no entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Record a submitted prompt, enforcing [`ComposerLimits::MAX_HISTORY_ENTRIES`]
    /// and [`ComposerLimits::MAX_DRAFT_BYTES`].
    ///
    /// Empty, whitespace-only, or oversized entries are ignored, and consecutive
    /// identical entries are collapsed into one.
    pub fn push(&mut self, entry: impl Into<String>) {
        self.end_navigation();
        self.record(entry.into());
    }

    /// Step to an older entry than the one that the field shows.
    ///
    /// The first step keeps `shown` and `caret` aside as the draft. Returns
    /// `None` if there is no older entry, or if the draft exceeds
    /// [`ComposerLimits::MAX_DRAFT_BYTES`].
    pub fn step_prev(&mut self, shown: &str, caret: Option<usize>) -> Option<&str> {
        let index = if let Some(current) = self.shown_index(shown) {
            current.checked_sub(1)?
        } else {
            if shown.len() > ComposerLimits::MAX_DRAFT_BYTES {
                return None;
            }
            let newest = self.entries.len().checked_sub(1)?;
            self.stashed_draft = Some(HistoryStep {
                text: shown.to_owned(),
                caret,
            });
            newest
        };
        self.cursor = Some(index);
        self.entries.get(index).map(String::as_str)
    }

    /// Step to a newer entry than the one that the field shows, or back to the
    /// draft after the newest entry.
    ///
    /// Returns `None` if the field does not show a recalled entry.
    pub fn step_next(&mut self, shown: &str) -> Option<HistoryStep> {
        let index = self.shown_index(shown)? + 1;
        if let Some(entry) = self.entries.get(index) {
            self.cursor = Some(index);
            return Some(HistoryStep {
                text: entry.clone(),
                caret: None,
            });
        }
        self.cursor = None;
        self.stashed_draft.take()
    }

    /// Whether the field last showed a recalled entry.
    #[must_use]
    pub const fn is_navigating(&self) -> bool {
        self.cursor.is_some()
    }

    /// Index of the recalled entry. A field with other text ended the navigation.
    fn shown_index(&mut self, shown: &str) -> Option<usize> {
        let current = self.cursor?;
        if self.entries.get(current).is_some_and(|entry| entry == shown) {
            return Some(current);
        }
        self.end_navigation();
        None
    }

    fn end_navigation(&mut self) {
        self.cursor = None;
        if let Some(draft) = self.stashed_draft.take() {
            self.record(draft.text);
        }
    }

    fn record(&mut self, entry: String) {
        if entry.trim().is_empty()
            || entry.len() > ComposerLimits::MAX_DRAFT_BYTES
            || self.entries.back() == Some(&entry)
        {
            return;
        }
        if self.entries.len() >= ComposerLimits::MAX_HISTORY_ENTRIES {
            let _ = self.entries.pop_front();
        }
        self.entries.push_back(entry);
    }
}
