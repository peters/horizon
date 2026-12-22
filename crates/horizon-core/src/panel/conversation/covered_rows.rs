//! Puts the transcript rows that an Agy form covers back above the screen rows
//! (CONV-190), so the Conversation keeps them while the form is open.

use std::collections::HashMap;

use horizon_conversation::{AgentKind, AgyCoveredRows};

use super::extract::{ExtractedTerminalLines, GridSnapshot};
use super::scroll_tracker::TrackerTransition;
use crate::panel::PanelId;

/// The covered rows of the panels that run Agy.
#[derive(Default)]
pub(super) struct CoveredRowsByPanel(HashMap<PanelId, CoveredRows>);

impl CoveredRowsByPanel {
    /// The lines of `snapshot`, with the rows that a form covers.
    pub(super) fn extract(
        &mut self,
        panel_id: PanelId,
        agent_kind: AgentKind,
        stream_epoch: (u64, u64),
        snapshot: GridSnapshot,
    ) -> ExtractedTerminalLines {
        let transition = snapshot.transition();
        let mut extracted = snapshot.into_terminal_lines_with_hrows();
        if agent_kind == AgentKind::Agy {
            let covered = self.0.entry(panel_id).or_default();
            covered.restore(stream_epoch, transition, &mut extracted);
        } else {
            self.remove(panel_id);
        }
        extracted
    }

    pub(super) fn remove(&mut self, panel_id: PanelId) {
        self.0.remove(&panel_id);
    }
}

#[derive(Default)]
struct CoveredRows {
    rows: AgyCoveredRows,
    stream_epoch: (u64, u64),
    hist_rows_pushed: u64,
}

impl CoveredRows {
    fn restore(
        &mut self,
        stream_epoch: (u64, u64),
        transition: TrackerTransition,
        extracted: &mut ExtractedTerminalLines,
    ) {
        if transition == TrackerTransition::AlternateScreen {
            return;
        }
        let known_pushed = self.hist_rows_pushed;
        let is_one_stream = transition == TrackerTransition::Continuous
            && stream_epoch == self.stream_epoch
            && (extracted.tail_hist_start_hrow..=extracted.total_hist_rows_pushed).contains(&known_pushed);
        self.stream_epoch = stream_epoch;
        self.hist_rows_pushed = extracted.total_hist_rows_pushed;

        let lines = &mut extracted.lines.lines;
        let hrows = &mut extracted.line_start_hrows;
        let screen_start = hrows.partition_point(Option::is_some);
        let mut scrolled_start = screen_start;
        if is_one_stream {
            scrolled_start = hrows[..screen_start].partition_point(|hrow| hrow.is_some_and(|row| row < known_pushed));
        } else {
            self.rows.forget();
        }
        let covered = self
            .rows
            .read(&lines[scrolled_start..screen_start], &lines[screen_start..]);
        hrows.splice(screen_start..screen_start, covered.iter().map(|_| None));
        lines.splice(screen_start..screen_start, covered);
    }
}
