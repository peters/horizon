//! What the person saw of each agent panel, carried over a restart.
//!
//! The ledger on disk keeps the facts about the agent. This file keeps the
//! facts about the person: the last look and **Mark as unread**.

use super::{AttentionBoard, LedgerOutcome, Panel};
use crate::agent_work::{PanelMark, TurnLedger, TurnState};

impl AttentionBoard {
    /// Gives `panel` the mark that an earlier run saved. It counts at the first
    /// ledger read of the panel, and only for the session that it names.
    pub fn restore_mark(&mut self, panel: &str, mark: PanelMark) {
        if !self.has_read_ledger(panel) {
            self.restored_marks.insert(panel.to_owned(), mark);
        }
    }

    /// Whether this board has read a ledger of `panel`.
    #[must_use]
    pub fn has_read_ledger(&self, panel: &str) -> bool {
        self.panels.get(panel).is_some_and(Panel::has_read_ledger)
    }

    /// The marks to save since the last call. A look that changes nothing after
    /// a restart gives no mark, so a focused panel does not write on each pass.
    pub fn take_changed_marks(&mut self) -> Vec<(String, PanelMark)> {
        self.panels
            .iter_mut()
            .filter_map(|(panel, held)| held.take_changed_mark().map(|mark| (panel.clone(), mark)))
            .collect()
    }
}

impl Panel {
    pub(super) fn has_read_ledger(&self) -> bool {
        self.observed_at_millis != i64::MIN
    }

    /// The mark that stays valid for a new launch of the agent program.
    pub(super) fn mark_for_relaunch(&self) -> PanelMark {
        PanelMark {
            session_id: self.session_id.clone(),
            seen_at_millis: self.seen_at_millis,
            marked_unread: self.marked_unread,
            reconciled_idle_at_millis: None,
        }
    }

    /// Starts the acknowledgement state of a launch that this board reads for
    /// the first time. Without a mark of the same session, every turn that
    /// ended before now counts as seen.
    pub(super) fn start_marks(&mut self, mark: Option<PanelMark>, ledger: &TurnLedger, outcome: &LedgerOutcome) {
        let mark = mark.filter(|mark| !mark.session_id.is_empty() && mark.session_id == ledger.session_id);
        if let Some(mark) = mark {
            self.seen_at_millis = mark.seen_at_millis;
            self.marked_unread = mark.marked_unread;
            self.reconciled_idle_at_millis = mark.reconciled_idle_at_millis.filter(|settled| {
                matches!(outcome.state, TurnState::Working | TurnState::Blocked) && ledger.updated_at_millis <= *settled
            });
        } else {
            self.seen_at_millis = ledger.updated_at_millis.max(outcome.ended_at_millis.unwrap_or(0));
            self.marked_unread = false;
        }
    }

    fn take_changed_mark(&mut self) -> Option<PanelMark> {
        if !self.has_read_ledger() || self.session_id.is_empty() {
            return None;
        }
        let unseen_end = |seen_at_millis: i64| self.ended_at_millis.is_some_and(|ended| seen_at_millis < ended);
        if self.saved_mark.as_ref().is_some_and(|saved| {
            saved.session_id == self.session_id
                && saved.marked_unread == self.marked_unread
                && saved.reconciled_idle_at_millis == self.reconciled_idle_at_millis
                && unseen_end(saved.seen_at_millis) == unseen_end(self.seen_at_millis)
        }) {
            return None;
        }
        let mark = PanelMark {
            reconciled_idle_at_millis: self.reconciled_idle_at_millis,
            ..self.mark_for_relaunch()
        };
        self.saved_mark = Some(mark.clone());
        Some(mark)
    }
}
