//! Bounded per-panel prompt history with Up/Down navigation.

use std::collections::VecDeque;

use super::ComposerLimits;

/// Bounded per-panel history of submitted prompts.
///
/// Stepping backward with [`Self::step_prev`] stashes the in-progress draft so
/// stepping all the way forward with [`Self::step_next`] restores it verbatim.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PromptHistory {
    entries: VecDeque<String>,
    cursor: Option<usize>,
    stashed_draft: Option<String>,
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
        let entry = entry.into();
        if entry.trim().is_empty() || entry.len() > ComposerLimits::MAX_DRAFT_BYTES {
            return;
        }
        self.reset_navigation();
        if self.entries.back().is_some_and(|last| last == &entry) {
            return;
        }
        if self.entries.len() >= ComposerLimits::MAX_HISTORY_ENTRIES {
            let _ = self.entries.pop_front();
        }
        self.entries.push_back(entry);
    }

    /// Step to an older history entry, stashing `current_draft` on the first step.
    ///
    /// Returns `None` if history is empty, already at the oldest entry, or if
    /// `current_draft` exceeds [`ComposerLimits::MAX_DRAFT_BYTES`].
    pub fn step_prev(&mut self, current_draft: &str) -> Option<&str> {
        if self.entries.is_empty() {
            return None;
        }
        let next_index = match self.cursor {
            None => {
                if current_draft.len() > ComposerLimits::MAX_DRAFT_BYTES {
                    return None;
                }
                let idx = self.entries.len().checked_sub(1)?;
                self.stashed_draft = Some(current_draft.to_owned());
                idx
            }
            Some(0) => return None,
            Some(idx) => idx.checked_sub(1)?,
        };
        self.cursor = Some(next_index);
        self.entries.get(next_index).map(String::as_str)
    }

    /// Step to a newer history entry, restoring the stashed draft when leaving
    /// the newest entry.
    ///
    /// Returns `None` if not currently browsing history.
    pub fn step_next(&mut self) -> Option<&str> {
        let current = self.cursor?;
        let next_index = current + 1;
        if next_index < self.entries.len() {
            self.cursor = Some(next_index);
            return self.entries.get(next_index).map(String::as_str);
        }
        self.cursor = None;
        self.stashed_draft.as_deref()
    }

    /// Cancel active history navigation without altering stored entries.
    pub fn reset_navigation(&mut self) {
        self.cursor = None;
        self.stashed_draft = None;
    }

    /// Whether the user is currently stepping through history entries.
    #[must_use]
    pub const fn is_navigating(&self) -> bool {
        self.cursor.is_some()
    }
}
