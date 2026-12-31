use super::*;
use crate::model::{Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node};
use crate::reader::claude::history::{CONVERSATION_CLEARED_LABEL, CONVERSATION_COMPACTED_LABEL};

fn text(text: &str) -> Vec<Node> {
    vec![Node::Paragraph(vec![Inline {
        text: text.to_owned(),
        style: InlineStyle::NONE,
        link: None,
    }])]
}

fn block(line: u64, body: BlockBody) -> Block {
    let id = BlockId::new(line);
    Block { id, body }
}

fn person(line: u64, words: &str) -> Block {
    block(line, BlockBody::Person(text(words)))
}

fn agent(line: u64, words: &str) -> Block {
    block(line, BlockBody::Agent(text(words)))
}

fn doc(blocks: Vec<Block>) -> ConversationDocument {
    ConversationDocument {
        blocks,
        ..ConversationDocument::default()
    }
}

/// Reads the tails of one stream in order. The live screen starts 50 lines
/// below the start of each tail.
#[derive(Default)]
struct Reader {
    memory: WhyMemory,
    previous: Option<ConversationDocument>,
}

impl Reader {
    fn read(&mut self, start: u64, session_start: Option<u64>, blocks: Vec<Block>) -> WhySummary {
        let next = doc(blocks);
        let tail = WhyTail {
            start,
            settled_end: start + 50,
            session_start,
        };
        let summary = self.memory.summarize(self.previous.as_ref(), &next, tail, false);
        self.previous = Some(next);
        summary
    }
}

fn asks(summary: &WhySummary) -> Vec<&str> {
    summary.asks.iter().map(|ask| ask.text.as_str()).collect()
}

/// `(slug, done steps, all steps)`.
fn plan(summary: &WhySummary) -> Option<(&str, usize, usize)> {
    let lane = summary.lane.as_ref()?;
    Some((lane.slug.as_str(), lane.done_count(), lane.steps.len()))
}

const PLAN: &str = "[lane tide] working | title: Tide report | plan: read; compare; report";

#[test]
fn done_marks_join_the_plan_that_left_the_input() {
    let mut reader = Reader::default();
    let _ = reader.read(0, None, vec![person(1, "Write the report"), agent(5, PLAN)]);
    let _ = reader.read(50, None, vec![agent(60, "[lane tide] working | 1 done")]);
    let summary = reader.read(100, None, vec![agent(110, "[lane tide] working | 2 done")]);
    assert_eq!(
        (asks(&summary), plan(&summary)),
        (vec!["Write the report"], Some(("tide", 2, 3)))
    );
    let summary = reader.read(150, None, vec![agent(160, "Still at work.")]);
    assert_eq!(plan(&summary), Some(("tide", 2, 3)), "no lane line in the input");
}

#[test]
fn a_plan_stays_when_the_input_has_no_message_of_the_person() {
    let mut reader = Reader::default();
    let _ = reader.read(0, None, vec![person(1, "Write the report"), agent(5, PLAN)]);
    let summary = reader.read(500, None, vec![agent(510, PLAN), agent(520, "I read the logs.")]);
    assert_eq!((asks(&summary), plan(&summary)), (vec![], Some(("tide", 0, 3))));
    assert_eq!(
        reader.read(1_000, None, vec![agent(1_010, "Done.")]),
        WhySummary::default()
    );
}

#[test]
fn new_plan_replaces_the_plan_that_left_the_input() {
    let mut reader = Reader::default();
    let _ = reader.read(0, None, vec![person(1, "Write the report"), agent(5, PLAN)]);
    let _ = reader.read(
        50,
        None,
        vec![agent(60, "[lane tide] working | plan: check; send | 1 done")],
    );
    let summary = reader.read(100, None, vec![agent(110, "Still at work.")]);
    assert_eq!(plan(&summary), Some(("tide", 1, 2)));
    assert_eq!(
        summary.lane.as_ref().and_then(|lane| lane.title.as_deref()),
        Some("Tide report")
    );
}

#[test]
fn newer_message_makes_a_kept_lane_stale() {
    let mut reader = Reader::default();
    let _ = reader.read(0, None, vec![person(1, "Write the report"), agent(5, PLAN)]);
    let fresh = |summary: &WhySummary| summary.lane.as_ref().map(|lane| lane.fresh);
    let summary = reader.read(50, None, vec![agent(60, "Still at work.")]);
    assert_eq!(fresh(&summary), Some(true));
    let summary = reader.read(100, None, vec![person(110, "Stop")]);
    assert_eq!(fresh(&summary), Some(false));
    let summary = reader.read(150, None, vec![agent(160, "I stopped.")]);
    assert_eq!(fresh(&summary), Some(false), "the newer message is above the input too");
}

#[test]
fn session_start_drops_what_is_above_it() {
    let mut reader = Reader::default();
    let _ = reader.read(0, None, vec![person(1, "Write the report"), agent(5, PLAN)]);
    let summary = reader.read(50, Some(80), vec![person(90, "Another task")]);
    assert_eq!((asks(&summary), plan(&summary)), (vec!["Another task"], None));
    // The start leaves the input, and what is above it stays away.
    let summary = reader.read(100, None, vec![agent(110, "At work.")]);
    assert_eq!((asks(&summary), plan(&summary)), (vec!["Another task"], None));
}

#[test]
fn withdrawn_session_start_drops_nothing() {
    let mut reader = Reader::default();
    let _ = reader.read(0, None, vec![person(1, "Write the report"), agent(5, PLAN)]);
    let summary = reader.read(50, Some(80), Vec::new());
    assert_eq!((asks(&summary), plan(&summary)), (Vec::new(), None));
    let compacted = block(82, BlockBody::Divider(CONVERSATION_COMPACTED_LABEL.to_owned()));
    let summary = reader.read(60, None, vec![compacted]);
    assert_eq!(
        (asks(&summary), plan(&summary)),
        (vec!["Write the report"], Some(("tide", 0, 3)))
    );
}

#[test]
fn session_start_ends_messages_and_lanes_that_are_still_in_the_input() {
    let older = || vec![person(1, "Write the report"), agent(5, PLAN)];
    let mut reader = Reader::default();
    let mut blocks = older();
    let summary = reader.read(0, Some(8), blocks.clone());
    assert_eq!((asks(&summary), plan(&summary)), (Vec::new(), None));
    blocks.extend([person(9, "Another task"), agent(12, "[lane tide] working | 1 done")]);
    let summary = reader.read(0, Some(8), blocks);
    assert_eq!(
        (asks(&summary), plan(&summary)),
        (vec!["Another task"], Some(("tide", 0, 0)))
    );
    // The notice of a compaction withdraws the start.
    let summary = reader.read(0, None, older());
    assert_eq!(
        (asks(&summary), plan(&summary)),
        (vec!["Write the report"], Some(("tide", 0, 3)))
    );
}

#[test]
fn clear_divider_drops_what_is_above_it() {
    let mut reader = Reader::default();
    let _ = reader.read(0, None, vec![person(1, "Write the report"), agent(5, PLAN)]);
    let cleared = block(80, BlockBody::Divider(CONVERSATION_CLEARED_LABEL.to_owned()));
    let summary = reader.read(50, None, vec![cleared, person(90, "Another task")]);
    assert_eq!((asks(&summary), plan(&summary)), (vec!["Another task"], None));
}

#[test]
fn lines_that_no_tail_showed_drop_what_is_above_them() {
    for (start, kept) in [(50, vec!["Write the report"]), (51, Vec::new())] {
        let mut reader = Reader::default();
        let _ = reader.read(0, None, vec![person(1, "Write the report"), agent(5, PLAN)]);
        let summary = reader.read(start, None, vec![agent(start + 10, "At work.")]);
        assert_eq!(asks(&summary), kept, "the tail starts at line {start}");
    }
}

#[test]
fn rest_of_a_cut_message_is_not_another_message() {
    let mut reader = Reader::default();
    let _ = reader.read(0, None, vec![person(1, "First line of a long message")]);
    let summary = reader.read(40, None, vec![person(40, "last line of it"), agent(60, "At work.")]);
    assert_eq!(asks(&summary), ["First line of a long message"]);
}

#[test]
fn kept_state_has_a_limit() {
    let mut reader = Reader::default();
    let mut summary = WhySummary::default();
    for turn in 0..40 {
        let line = turn * 50;
        let reply = format!("[lane task-{turn}] working | plan: read; write");
        summary = reader.read(
            line,
            None,
            vec![person(line + 1, &format!("Task {turn}")), agent(line + 5, &reply)],
        );
    }
    assert_eq!(summary.asks.len(), WHY_MAX_ASKS);
    assert_eq!(reader.memory.asks.len(), WHY_MAX_ASKS);
    assert_eq!(reader.memory.lanes.len(), 4);
}

#[test]
fn older_session_title_does_not_return_after_new_plan_leaves_input() {
    let mut reader = Reader::default();
    let _ = reader.read(0, None, vec![person(1, "Write the report"), agent(5, PLAN)]);
    let summary = reader.read(
        50,
        Some(80),
        vec![
            person(90, "New task"),
            agent(95, "[lane tide] working | plan: check; send"),
        ],
    );
    assert_eq!(plan(&summary), Some(("tide", 0, 2)));
    assert_eq!(summary.lane.as_ref().and_then(|lane| lane.title.as_deref()), None);

    let summary = reader.read(100, None, vec![agent(110, "Still at work.")]);
    assert_eq!(plan(&summary), Some(("tide", 0, 2)));
    assert_eq!(
        summary.lane.as_ref().and_then(|lane| lane.title.as_deref()),
        None,
        "title of an older session must not return once the new plan leaves the input"
    );
}

#[test]
fn older_session_plan_and_marks_do_not_leak_through_marks_only_line() {
    let mut reader = Reader::default();
    let _ = reader.read(
        0,
        None,
        vec![
            person(1, "Write the report"),
            agent(
                5,
                "[lane tide] working | title: Tide report | plan: read; compare; report | 1 done",
            ),
        ],
    );
    let summary = reader.read(
        50,
        Some(80),
        vec![person(90, "New task"), agent(95, "[lane tide] working | 2 done")],
    );
    assert_eq!(plan(&summary), Some(("tide", 0, 0)));
    assert_eq!(summary.lane.as_ref().and_then(|lane| lane.title.as_deref()), None);

    let summary = reader.read(100, None, vec![agent(110, "Still at work.")]);
    assert_eq!(plan(&summary), Some(("tide", 0, 0)));
    assert_eq!(
        summary.lane.as_ref().and_then(|lane| lane.title.as_deref()),
        None,
        "marks-only line in a new session must not inherit old plan, marks, or title"
    );
}

#[test]
fn start_and_new_plan_leaving_input_together_do_not_join_earlier_session() {
    // Session start and new plan both leave the input between two reads while an
    // older line stays before the start in the previous document and in KeptLanes.
    let mut reader = Reader::default();
    let _ = reader.read(0, None, vec![person(1, "Old task"), agent(5, PLAN)]);
    let summary = reader.read(
        25,
        Some(35),
        vec![
            agent(30, "[lane tide] working | title: Old second | plan: a; b | 1 done"),
            person(40, "New task"),
            agent(45, "[lane tide] working | plan: check; send"),
        ],
    );
    assert_eq!(plan(&summary), Some(("tide", 0, 2)));
    assert_eq!(summary.lane.as_ref().and_then(|lane| lane.title.as_deref()), None);

    let summary = reader.read(50, None, vec![agent(60, "Still at work.")]);
    assert_eq!(plan(&summary), Some(("tide", 0, 2)));
    assert_eq!(
        summary.lane.as_ref().and_then(|lane| lane.title.as_deref()),
        None,
        "neither kept line nor line before start in previous doc may leak title"
    );

    // A session start inside the absorbed range (session_start < tail.start)
    // must not join an earlier line in the same call.
    let mut reader = Reader::default();
    let _ = reader.read(
        0,
        None,
        vec![
            person(1, "Old task"),
            agent(5, PLAN),
            person(35, "New task"),
            agent(40, "[lane tide] working | plan: check; send"),
        ],
    );
    let summary = reader.read(50, Some(30), vec![agent(60, "Still at work.")]);
    assert_eq!(plan(&summary), Some(("tide", 0, 2)));
    assert_eq!(
        summary.lane.as_ref().and_then(|lane| lane.title.as_deref()),
        None,
        "session start inside the absorbed range must isolate the new plan"
    );

    // A clear divider inside the absorbed range must not join an earlier line
    // even when a newer live start is later withdrawn by compaction.
    let mut reader = Reader::default();
    let cleared = block(20, BlockBody::Divider(CONVERSATION_CLEARED_LABEL.to_owned()));
    let _ = reader.read(
        0,
        Some(60),
        vec![
            person(1, "Old task"),
            agent(5, PLAN),
            cleared,
            person(25, "Session two"),
            agent(30, "[lane tide] working | plan: check; send"),
        ],
    );
    let _ = reader.read(50, Some(60), Vec::new());
    let compacted = block(62, BlockBody::Divider(CONVERSATION_COMPACTED_LABEL.to_owned()));
    let summary = reader.read(55, None, vec![compacted]);
    assert_eq!(plan(&summary), Some(("tide", 0, 2)));
    assert_eq!(
        summary.lane.as_ref().and_then(|lane| lane.title.as_deref()),
        None,
        "clear divider inside the absorbed range must not leak the older title"
    );
}
