use super::*;
use crate::model::{Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node};

fn styled_inline(text: &str, style: InlineStyle) -> Inline {
    Inline {
        text: text.to_owned(),
        style,
        link: None,
    }
}

fn para(text: &str) -> Node {
    Node::Paragraph(vec![styled_inline(text, InlineStyle::NONE)])
}

fn person_block(line: u64, text: &str) -> Block {
    Block {
        id: BlockId::new(line),
        body: BlockBody::Person(vec![para(text)]),
    }
}

fn agent_block(line: u64, text: &str) -> Block {
    Block {
        id: BlockId::new(line),
        body: BlockBody::Agent(vec![para(text)]),
    }
}

fn agent_nodes_block(line: u64, nodes: Vec<Node>) -> Block {
    Block {
        id: BlockId::new(line),
        body: BlockBody::Agent(nodes),
    }
}

fn doc_with_blocks(blocks: Vec<Block>) -> ConversationDocument {
    ConversationDocument {
        has_conversation_form: !blocks.is_empty(),
        blocks,
        status: None,
        revision: 1,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    }
}

#[test]
fn done_state_completes_unmarked_plan_steps_and_clears_active_step() {
    let doc = doc_with_blocks(vec![
        person_block(1, "Fix the autumn buoy offset"),
        agent_block(
            2,
            "[lane buoy-parser] working | title: Tide offset fix | plan: read fixtures; edit decoder; run checks | 1 working: reading",
        ),
        agent_block(3, "[lane buoy-parser] working | 1 done | 2 working: editing"),
        agent_block(4, "[lane buoy-parser] done"),
    ]);

    let summary = derive_lane_summary(&doc).expect("finished lane summary");
    assert_eq!(summary.state, LaneState::Done);
    assert_eq!(summary.done_count(), 3);
    assert_eq!(summary.step_count(), 3);
    assert_eq!(summary.now_step(), None);
    assert_eq!(summary.now_text(), None);
    for (idx, step) in summary.steps.iter().enumerate() {
        assert_eq!(step.mark, Some(LaneMark::Done), "step {idx} must be marked done");
        assert_eq!(step.note, None, "step {idx} non-done note must be cleared");
    }
}

#[test]
fn done_line_with_new_plan_completes_all_new_steps() {
    let doc = doc_with_blocks(vec![
        person_block(1, "Finish the harbour export"),
        agent_block(
            2,
            "[lane buoy-parser] working | plan: old step one; old step two | 1 working: old work",
        ),
        agent_block(
            3,
            "[lane buoy-parser] done | plan: read schema; patch writer; check export | 1 done: schema ok",
        ),
    ]);

    let summary = derive_lane_summary(&doc).expect("done summary with new plan");
    assert_eq!(summary.state, LaneState::Done);
    assert_eq!(summary.done_count(), 3);
    assert_eq!(summary.step_count(), 3);
    assert_eq!(summary.now_step(), None);
    assert_eq!(summary.now_text(), None);
    assert_eq!(summary.steps[0].mark, Some(LaneMark::Done));
    assert_eq!(summary.steps[0].note.as_deref(), Some("schema ok"));
    assert_eq!(summary.steps[1].mark, Some(LaneMark::Done));
    assert_eq!(summary.steps[1].note, None);
    assert_eq!(summary.steps[2].mark, Some(LaneMark::Done));
    assert_eq!(summary.steps[2].note, None);
}

#[test]
fn done_clears_waits_note_and_preserves_done_step_note() {
    let doc = doc_with_blocks(vec![
        person_block(1, "Check harbour gauges"),
        agent_block(
            2,
            "[lane buoy-parser] working | plan: read fixtures; edit decoder; run checks | 1 done: verified four stations | 2 waits: your yes | 3 working: queued",
        ),
        agent_block(3, "[lane buoy-parser] done"),
    ]);

    let summary = derive_lane_summary(&doc).expect("done summary");
    assert_eq!(summary.done_count(), 3);
    assert_eq!(summary.now_step(), None);
    assert_eq!(summary.steps[0].mark, Some(LaneMark::Done));
    assert_eq!(summary.steps[0].note.as_deref(), Some("verified four stations"));
    assert_eq!(summary.steps[1].mark, Some(LaneMark::Done));
    assert_eq!(summary.steps[1].note, None);
    assert_eq!(summary.steps[2].mark, Some(LaneMark::Done));
    assert_eq!(summary.steps[2].note, None);
}

#[test]
fn later_working_line_after_done_restores_steps_own_marks() {
    let doc = doc_with_blocks(vec![
        person_block(1, "Update tide parser"),
        agent_block(
            2,
            "[lane buoy-parser] working | plan: read fixtures; edit decoder; run checks | 1 done: fixtures loaded | 2 waits: your yes",
        ),
        agent_block(3, "[lane buoy-parser] done"),
        person_block(4, "One more offset to check"),
        agent_block(5, "[lane buoy-parser] working | next: recheck south pier"),
    ]);

    let summary = derive_lane_summary(&doc).expect("reopened working summary");
    assert_eq!(summary.state, LaneState::Working);
    assert_eq!(summary.done_count(), 1);
    assert_eq!(summary.step_count(), 3);
    assert_eq!(summary.now_step(), Some(1));
    assert_eq!(summary.now_text(), Some("recheck south pier"));
    assert_eq!(summary.steps[0].mark, Some(LaneMark::Done));
    assert_eq!(summary.steps[0].note.as_deref(), Some("fixtures loaded"));
    assert_eq!(summary.steps[1].mark, Some(LaneMark::Waits));
    assert_eq!(summary.steps[1].note.as_deref(), Some("your yes"));
    assert_eq!(summary.steps[2].mark, None);
    assert_eq!(summary.steps[2].note, None);
}

#[test]
fn done_on_lane_without_plan_is_unchanged() {
    let doc = doc_with_blocks(vec![
        person_block(1, "Quick status check"),
        agent_block(2, "[lane buoy-parser] working | next: check logs"),
        agent_block(3, "[lane buoy-parser] done"),
    ]);

    let summary = derive_lane_summary(&doc).expect("stepless done summary");
    assert_eq!(summary.state, LaneState::Done);
    assert_eq!(summary.steps, []);
    assert_eq!(summary.done_count(), 0);
    assert_eq!(summary.step_count(), 0);
    assert_eq!(summary.now_step(), None);
    assert_eq!(summary.now_text(), None);
}

#[test]
fn lane_line_in_block_matches_lane_row_at_of_last_node_across_all_shapes() {
    let valid = "[lane buoy-parser] working | next: run tests";
    let over_limit = format!("[lane buoy-parser] working | next: {}", "a".repeat(LANE_LINE_MAX_BYTES));
    let wrapped = "[lane buoy-parser] working | title: Fix tide parser\n| next: run harbour checks";
    let wrapped_multi = Node::Paragraph(vec![
        styled_inline("[lane buoy-parser] working | title: Fix ", InlineStyle::NONE),
        styled_inline("buoy_parser", InlineStyle::CODE),
        styled_inline("\n| next: run tests", InlineStyle::NONE),
    ]);

    let state_only = "[lane buoy-parser] done";
    let agent_cases: [(&str, Vec<Node>, bool); 10] = [
        (
            "last paragraph is a lane line",
            vec![para("Updated offsets."), para(valid)],
            true,
        ),
        (
            "sentence then lane line after a space",
            vec![para(&format!("Updated offsets. {valid}"))],
            false,
        ),
        (
            "sentence then lane line after a line break",
            vec![para(&format!("Updated offsets.\n{valid}"))],
            false,
        ),
        (
            "lane line then sentence after a space",
            vec![para(&format!("{state_only} More details follow."))],
            false,
        ),
        (
            "lane line then sentence after a line break",
            vec![para(&format!("{state_only}\nMore details follow."))],
            false,
        ),
        (
            "lane line in a middle paragraph",
            vec![para("Format example:"), para(valid), para("Place it last.")],
            false,
        ),
        ("text above the byte limit", vec![para(&over_limit)], false),
        ("wrapped lane line with line breaks", vec![para(wrapped)], true),
        (
            "wrapped multi-inline lane line with line breaks",
            vec![wrapped_multi],
            true,
        ),
        ("empty agent block", Vec::new(), false),
    ];

    for (label, nodes, expect_some) in agent_cases {
        let expected_from_row = nodes.len().checked_sub(1).and_then(|last| lane_row_at(&nodes, last));
        let block = agent_nodes_block(10, nodes);
        let from_block = lane_line_in_block(&block);
        assert_eq!(from_block, expected_from_row, "{label}: strip and row must agree");
        assert_eq!(
            from_block.is_some(),
            expect_some,
            "{label}: expected Some={expect_some}"
        );
    }

    let person = person_block(20, valid);
    assert_eq!(lane_line_in_block(&person), None);
}

#[test]
fn lane_line_in_block_gate_costs_zero_parses_for_ordinary_paragraphs() {
    let valid = "[lane buoy-parser] working | next: run tests";
    let long_prose = format!(
        "{} [lane buoy-parser] working | next: run tests",
        "Checked harbour tide records across stations. ".repeat(220)
    );
    let non_candidates = [
        agent_block(1, "Checked the harbour tide tables and updated the offset fixtures."),
        agent_block(2, &format!("Checked the offsets. {valid}")),
        agent_block(3, &format!("Checked the offsets.\n{valid}")),
        agent_block(4, &long_prose),
        agent_nodes_block(5, vec![para(valid), para("That format belongs last.")]),
        agent_nodes_block(6, vec![Node::Paragraph(vec![styled_inline(valid, InlineStyle::CODE)])]),
        person_block(7, valid),
    ];

    LANE_ROW_PARAGRAPH_PARSES.with(|parses| parses.set(0));
    for block in &non_candidates {
        assert_eq!(lane_line_in_block(block), None);
    }
    let ordinary_parses = LANE_ROW_PARAGRAPH_PARSES.with(std::cell::Cell::get);
    assert_eq!(ordinary_parses, 0, "prefix gate must reject without parsing");

    let standalone = agent_nodes_block(8, vec![para("Finished."), para(valid)]);
    assert!(lane_line_in_block(&standalone).is_some());
    let after_standalone = LANE_ROW_PARAGRAPH_PARSES.with(std::cell::Cell::get);
    assert_eq!(after_standalone, 1, "standalone last paragraph parses exactly once");
}
