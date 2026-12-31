//! Attached-file tracking and shared home message-queue merging on [`ConversationSource`].

use std::path::PathBuf;
use std::sync::Arc;

use horizon_conversation::ConversationDocument;

use super::message_queue::{PanelMessageQueueHandle, document_with_home_queue};
use super::source::{ConversationSource, MAX_PANEL_ATTACHED_FILES};
use super::{active_permission, active_question};

impl ConversationSource {
    /// Whether the latest conversation document has an active permission
    /// prompt, question card, or agent overlay open.
    #[must_use]
    pub fn has_active_card_or_overlay(&self) -> bool {
        let doc = self.current();
        active_permission(doc.as_deref()).is_some() || active_question(doc.as_deref()).is_some()
    }

    /// Record a file path dropped or pasted by the person in this panel.
    pub fn record_attached_file(&mut self, path: PathBuf) {
        if path.as_os_str().is_empty() {
            return;
        }
        if let Some(pos) = self.attached_files.iter().position(|existing| existing == &path) {
            if pos + 1 == self.attached_files.len() {
                return;
            }
            self.attached_files.remove(pos);
        } else if self.attached_files.len() >= MAX_PANEL_ATTACHED_FILES {
            self.attached_files.remove(0);
        }
        self.attached_files.push(path);
        self.attached_files_version = self.attached_files_version.saturating_add(1);
    }

    /// Local file paths attached by the person in this panel.
    #[must_use]
    pub fn attached_files(&self) -> &[PathBuf] {
        &self.attached_files
    }

    /// Monotonic counter incremented when [`Self::attached_files`] changes.
    #[must_use]
    pub const fn attached_files_version(&self) -> u64 {
        self.attached_files_version
    }

    /// Synchronize `queued_previews` on [`Self::current`] with `queue` when its
    /// revision changed, advancing [`Self::revision`] monotonically when the
    /// merged preview list changes.
    pub fn sync_home_queue(&mut self, queue: &PanelMessageQueueHandle) -> bool {
        let rev = queue.revision();
        if rev == self.last_home_queue_revision {
            return false;
        }
        self.last_home_queue_revision = rev;
        let (next_ids, next_previews): (Vec<u64>, Vec<String>) = queue.id_preview_pairs().into_iter().unzip();
        let previews_changed = next_previews != self.home_queued_previews;
        self.home_queued_ids = next_ids;
        if !previews_changed {
            return false;
        }
        self.home_queued_previews = next_previews;
        let Some(raw) = self.raw_tail_doc.clone() else {
            return false;
        };
        let next_rev = self.next_effective_tail_revision(raw.revision);
        let merged = document_with_home_queue(&raw, &self.home_queued_previews, Some(next_rev));
        let changed = self
            .current_doc
            .as_ref()
            .is_none_or(|prev| prev.queued_previews != merged.queued_previews || prev.revision != merged.revision);
        self.current_doc = Some(merged);
        self.paging.sync_tail_overlay(next_rev, &self.home_queued_previews);
        changed
    }

    /// Unique [`PanelMessageQueueHandle`] item ID backing `row_index` in
    /// [`ConversationDocument::queued_previews`], or `None` when `row_index` is
    /// a terminal-parsed preview row rather than a home-held queue entry.
    #[must_use]
    pub fn removable_home_queue_id_for_row(&self, row_index: usize) -> Option<u64> {
        let terminal_rows = self.raw_tail_doc.as_ref().map_or(0, |doc| doc.queued_previews.len());
        let home_offset = row_index.checked_sub(terminal_rows)?;
        self.home_queued_ids.get(home_offset).copied()
    }

    pub(super) fn reset_home_queue_state(&mut self) {
        self.raw_tail_doc = None;
        self.home_queued_ids.clear();
        self.home_queued_previews.clear();
        self.last_home_queue_revision = 0;
        self.published_tail_revision = 0;
    }

    fn next_effective_tail_revision(&mut self, raw_revision: u64) -> u64 {
        next_tail_revision(&mut self.published_tail_revision, raw_revision)
    }
}

pub(super) fn apply_raw_tail(
    raw: Arc<ConversationDocument>,
    home_queued_previews: &[String],
    published_tail_revision: &mut u64,
    raw_tail_doc: &mut Option<Arc<ConversationDocument>>,
    current_doc: &mut Option<Arc<ConversationDocument>>,
) {
    if home_queued_previews.is_empty() && *published_tail_revision <= raw.revision {
        *published_tail_revision = raw.revision;
        *raw_tail_doc = Some(Arc::clone(&raw));
        *current_doc = Some(raw);
        return;
    }
    let raw_changed = raw_tail_doc.as_ref().is_none_or(|prev| prev.revision != raw.revision);
    let next_rev = if raw_changed {
        next_tail_revision(published_tail_revision, raw.revision)
    } else {
        let keep = (*published_tail_revision).max(raw.revision);
        *published_tail_revision = keep;
        keep
    };
    let merged = document_with_home_queue(&raw, home_queued_previews, Some(next_rev));
    *raw_tail_doc = Some(raw);
    *current_doc = Some(merged);
}

fn next_tail_revision(published_tail_revision: &mut u64, raw_revision: u64) -> u64 {
    let next = published_tail_revision.saturating_add(1).max(raw_revision);
    *published_tail_revision = next;
    next
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panel::conversation::MAX_QUEUED_PANEL_MESSAGES;
    use crate::panel::{PanelId, PanelKind};
    use horizon_conversation::DocumentLimits;

    #[test]
    fn clamped_terminal_and_home_previews_map_remove_ids_by_terminal_row_count() {
        let cap = DocumentLimits::MAX_QUEUED_PREVIEWS;
        for (term_count, home_count) in [
            (20usize, MAX_QUEUED_PANEL_MESSAGES),
            (1, MAX_QUEUED_PANEL_MESSAGES),
            (cap, 4),
            (0, 3),
        ] {
            let mut source = ConversationSource::new(PanelId(1), PanelKind::Pi);
            let raw = Arc::new(ConversationDocument {
                has_conversation_form: true,
                revision: 1,
                queued_previews: (1..=term_count).map(|n| format!("T{n}")).collect(),
                ..ConversationDocument::default()
            });
            apply_raw_tail(
                raw,
                &source.home_queued_previews,
                &mut source.published_tail_revision,
                &mut source.raw_tail_doc,
                &mut source.current_doc,
            );
            let queue = PanelMessageQueueHandle::new();
            let mut ids = Vec::new();
            for n in 1..=home_count {
                ids.push(queue.enqueue(format!("H{n}"), Vec::new(), None).expect("enqueue"));
            }
            assert!(source.sync_home_queue(&queue));
            let visible = source.current().expect("current doc");
            assert_eq!(visible.queued_previews.len(), (term_count + home_count).min(cap));
            for row in 0..visible.queued_previews.len() {
                let expected = row.checked_sub(term_count).map(|idx| ids[idx]);
                assert_eq!(
                    source.removable_home_queue_id_for_row(row),
                    expected,
                    "term={term_count} home={home_count} row={row}"
                );
            }
        }
    }
}
