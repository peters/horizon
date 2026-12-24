//! The lane lines that are above the reader input, so that a plan outlives the
//! terminal rows that carried it.

use std::ops::Range;

use super::{LANE_MAX_STEPS, LaneLine, lane_line_in_block};
use crate::model::{BlockId, ConversationDocument};

/// Maximum number of lanes that [`KeptLanes`] holds.
const MAX_KEPT_LANES: usize = 4;

/// One line for each lane, oldest first. The line of a lane is the sum of its
/// lines from its newest `plan:` on.
#[derive(Debug, Default)]
pub(crate) struct KeptLanes(Vec<(BlockId, LaneLine)>);

impl KeptLanes {
    /// Add the lane lines of the blocks of `doc` that start in `lines`.
    pub(crate) fn absorb(&mut self, doc: &ConversationDocument, lines: &Range<u64>) {
        for block in doc.blocks.iter().filter(|block| lines.contains(&block.id.0)) {
            let Some(mut line) = lane_line_in_block(block) else {
                continue;
            };
            if let Some(index) = self.0.iter().position(|(_, kept)| kept.slug == line.slug) {
                line = joined(self.0.remove(index).1, line);
            }
            self.0.push((block.id, line));
        }
        self.0.drain(..self.0.len().saturating_sub(MAX_KEPT_LANES));
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn forget_before(&mut self, line: u64) {
        self.0.retain(|(block, _)| block.0 >= line);
    }

    /// The newest lane from line `start` on, or the newest one with `slug`.
    pub(super) fn newest(&self, slug: Option<&str>, start: u64) -> Option<&(BlockId, LaneLine)> {
        let mut lanes = self.0.iter().rev().filter(|(block, _)| block.0 >= start);
        lanes.find(|(_, line)| slug.is_none_or(|slug| line.slug == slug))
    }
}

/// The one line that folds to the same lane as `older` and then `newer`.
fn joined(older: LaneLine, mut newer: LaneLine) -> LaneLine {
    if newer.plan.is_some() {
        return newer;
    }
    newer.plan = older.plan;
    newer.title = newer.title.or(older.title);
    let mut marks = older.marks;
    marks.retain(|mark| {
        usize::from(mark.step) <= LANE_MAX_STEPS && newer.marks.iter().all(|newest| newest.step != mark.step)
    });
    marks.append(&mut newer.marks);
    newer.marks = marks;
    newer
}
