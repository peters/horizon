//! The saved marks of the person: what the worker read goes to the board, and
//! what the board changed goes back to the worker, which owns the files.

use horizon_core::AttentionBoard;
use horizon_core::agent_work::PanelMark;

use super::HorizonApp;

pub(super) fn restore_marks(states: &mut AttentionBoard, marks: Vec<(String, PanelMark)>) {
    for (local_id, mark) in marks {
        states.restore_mark(&local_id, mark);
    }
}

impl HorizonApp {
    /// Hands the marks that changed in this pass to the worker, which writes them.
    pub(super) fn save_attention_marks(&mut self) {
        let Some(worker) = &self.attention.worker else {
            return;
        };
        let marks = self.attention.states.take_changed_marks();
        if !marks.is_empty() {
            worker.save_marks(marks);
        }
    }
}
