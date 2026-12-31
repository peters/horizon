//! The lane of an agent from the messages in its session log, which keeps a
//! plan after the terminal lost the rows that carried it.

use super::{KeptLanes, LaneSummary, fold_lane_lines, parse_lane_line};
use crate::model::BlockId;

/// Block of a lane that has no line in a document, so that nothing can jump to it.
const NO_BLOCK: BlockId = BlockId(u64::MAX);

/// The lanes of the messages of one session, oldest message first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaneLog {
    lanes: KeptLanes,
    person_wrote_after: bool,
}

impl LaneLog {
    /// Reads one message of the agent. Only its last line can be a lane line.
    /// The same message two times in sequence changes nothing.
    pub fn agent_message(&mut self, text: &str) {
        let last = text.trim_end().rsplit('\n').next().unwrap_or_default().trim();
        if !last.starts_with("[lane ") {
            return;
        }
        // The terminal shows the marks of inline code and strong text as style.
        if let Some(line) = parse_lane_line(&last.replace(['`'], "").replace("**", "")) {
            self.lanes.add(NO_BLOCK, line);
            self.person_wrote_after = false;
        }
    }

    pub fn person_message(&mut self) {
        self.person_wrote_after = true;
    }

    /// The newest lane. It has no question, because an answer is checked
    /// against the rows of the terminal.
    #[must_use]
    pub fn summary(&self) -> Option<LaneSummary> {
        let (block, line) = self.lanes.newest(None, 0)?;
        fold_lane_lines(vec![line.clone()], None, None, *block, !self.person_wrote_after)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lane::{LaneMark, LaneState};

    fn marks(lane: &LaneSummary) -> Vec<Option<LaneMark>> {
        lane.steps.iter().map(|step| step.mark).collect()
    }

    #[test]
    fn the_lines_of_a_session_fold_to_its_newest_lane() {
        let mut log = LaneLog::default();
        assert_eq!(log.summary(), None);
        log.agent_message("I start.\n\n[lane tide] working | title: Tide `parser` | plan: read; write; test\n");
        log.person_message();
        assert!(!log.summary().expect("lane").fresh);
        let newest = "Read it.\n[lane tide] waits | waits: CI | 1 done | 2 waits: CI";
        log.agent_message(newest);
        log.agent_message(newest);
        log.agent_message("A message without a lane line.");

        let lane = log.summary().expect("lane");
        assert_eq!(lane.title.as_deref(), Some("Tide parser"));
        assert_eq!((lane.state, lane.waits.as_deref()), (LaneState::Waits, Some("CI")));
        assert_eq!(marks(&lane), [Some(LaneMark::Done), Some(LaneMark::Waits), None]);
        assert!(lane.fresh);
        assert_eq!(lane.question, None);
    }

    #[test]
    fn a_lane_line_that_is_not_the_last_line_or_is_code_is_not_a_lane() {
        let mut log = LaneLog::default();
        log.agent_message("[lane tide] working | title: Example\n\nThat is the format.");
        log.agent_message("```\n[lane tide] working | title: Example\n```");
        log.agent_message("`[lane tide] working | title: Example`");
        log.agent_message("[lane tide] unknown | title: Example");
        assert_eq!(log.summary(), None);
    }
}
