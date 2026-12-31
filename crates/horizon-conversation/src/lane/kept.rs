//! The lane lines that are above the reader input, so that a plan outlives the
//! terminal rows that carried it.

use std::ops::Range;

use super::{LANE_MAX_STEPS, LaneLine, lane_line_in_block};
use crate::model::{Block, BlockId, ConversationDocument};

/// Maximum number of lanes that [`KeptLanes`] holds.
const MAX_KEPT_LANES: usize = 4;

/// One line for each lane, oldest first. The line of a lane is the sum of its
/// lines from its newest `plan:` on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct KeptLanes(Vec<(BlockId, LaneLine)>);

impl KeptLanes {
    /// Add the lane lines of the blocks of `doc` that start in `lines`.
    pub(crate) fn absorb(&mut self, doc: &ConversationDocument, lines: &Range<u64>) {
        for block in doc.blocks.iter().filter(|block| lines.contains(&block.id.0)) {
            if Block::is_clear_divider(block) {
                self.0.clear();
                continue;
            }
            if let Some(line) = lane_line_in_block(block) {
                self.add(block.id, line);
            }
        }
    }

    /// Add `line`, which is newer than each line that is here.
    pub(super) fn add(&mut self, block: BlockId, mut line: LaneLine) {
        if let Some(index) = self.0.iter().position(|(_, kept)| kept.slug == line.slug) {
            line = joined(self.0.remove(index).1, line);
        }
        self.0.push((block, line));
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
        newer.title = newer.title.or(older.title);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lane::{LaneMark, LaneState, LaneStepMark, parse_lane_line};
    use crate::model::{Block, BlockBody, Inline, InlineStyle, Node};

    fn agent_block(line: u64, text: &str) -> Block {
        Block {
            id: BlockId::new(line),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
                text: text.to_owned(),
                style: InlineStyle::NONE,
                link: None,
            }])]),
        }
    }

    fn doc(blocks: Vec<Block>) -> ConversationDocument {
        ConversationDocument {
            blocks,
            ..ConversationDocument::default()
        }
    }

    fn parsed(raw: &str) -> LaneLine {
        parse_lane_line(raw).expect("valid lane line")
    }

    #[test]
    fn joined_replan_without_title_keeps_older_title_and_drops_other_fields() {
        let older = parsed(
            "[lane tide] waits | title: Tide parser | plan: read; write | 1 done: loaded | 2 waits: review | next: old next | waits: old waits",
        );
        let newer = parsed("[lane tide] working | plan: check; ship | 1 working");
        let combined = joined(older, newer);
        assert_eq!(combined.title.as_deref(), Some("Tide parser"));
        assert_eq!(combined.state, LaneState::Working);
        assert_eq!(combined.plan, Some(vec!["check".to_owned(), "ship".to_owned()]));
        assert_eq!(combined.next, None);
        assert_eq!(combined.waits, None);
        assert_eq!(
            combined.marks,
            vec![LaneStepMark {
                step: 1,
                mark: LaneMark::Working,
                note: None,
            }]
        );
    }

    #[test]
    fn joined_replan_with_new_title_uses_new_title_and_drops_old_marks() {
        let older = parsed("[lane tide] working | title: Old title | plan: a; b | 1 done | 2 done | next: old");
        let newer = parsed("[lane tide] working | title: New title | plan: c; d");
        let combined = joined(older, newer);
        assert_eq!(combined.title.as_deref(), Some("New title"));
        assert_eq!(combined.plan, Some(vec!["c".to_owned(), "d".to_owned()]));
        assert_eq!(combined.next, None);
        assert_eq!(combined.waits, None);
        assert!(combined.marks.is_empty());
    }

    #[test]
    fn absorb_keeps_title_across_replan_with_another_slug_between_and_respects_start() {
        let document = doc(vec![
            agent_block(
                10,
                "[lane tide] working | title: Tide parser | plan: read; write | 1 done | 2 done",
            ),
            agent_block(
                20,
                "[lane harbour] waits | title: Harbour docs | plan: draft | waits: ok",
            ),
            agent_block(30, "[lane tide] working | plan: verify; publish | 1 working"),
        ]);
        let mut kept = KeptLanes::default();
        kept.absorb(&document, &(0..40));

        let (id, line) = kept.newest(Some("tide"), 0).expect("kept tide lane");
        assert_eq!(*id, BlockId::new(30));
        assert_eq!(line.title.as_deref(), Some("Tide parser"));
        assert_eq!(line.plan, Some(vec!["verify".to_owned(), "publish".to_owned()]));
        assert_eq!(
            line.marks,
            vec![LaneStepMark {
                step: 1,
                mark: LaneMark::Working,
                note: None,
            }]
        );
        assert_eq!(kept.newest(Some("tide"), 31), None);
    }
}
