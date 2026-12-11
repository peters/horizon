use std::time::{Duration, Instant};

use super::*;
use crate::model::{
    AssetRef, Block, BlockBody, BlockId, ConversationDocument, Embed, EmbedKind, Inline, InlineStyle, ListItem, Node,
    Question, ToolCall, is_deceptive_display_char,
};
use crate::reader::claude::history::{CONVERSATION_CLEARED_LABEL, CONVERSATION_COMPACTED_LABEL};
use crate::why::{WHY_SUMMARY_MAX_TEXT_BYTES, derive_why_summary, sanitize_and_bound};

fn styled_inline(text: &str, style: InlineStyle) -> Inline {
    Inline {
        text: text.to_owned(),
        style,
        link: None,
    }
}
fn plain_inlines(text: &str) -> Vec<Inline> {
    vec![styled_inline(text, InlineStyle::NONE)]
}
fn para(text: &str) -> Node {
    Node::Paragraph(plain_inlines(text))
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
fn divider_block(line: u64, label: &str) -> Block {
    Block {
        id: BlockId::new(line),
        body: BlockBody::Divider(label.to_owned()),
    }
}
fn step_mark(step: u16, mark: LaneMark, note: Option<&str>) -> LaneStepMark {
    LaneStepMark {
        step,
        mark,
        note: note.map(str::to_owned),
    }
}
fn assert_bounded(value: &str, max_chars: usize) {
    assert_eq!(value.chars().count(), max_chars);
    assert!(value.ends_with('…'));
    assert!(value.len() <= max_chars * 4);
}
fn assert_step(summary: &LaneSummary, idx: usize, mark: Option<LaneMark>, note: Option<&str>) {
    assert_eq!(
        (summary.steps[idx].mark, summary.steps[idx].note.as_deref()),
        (mark, note)
    );
}
fn assert_stats(summary: &LaneSummary, done: usize, steps: usize, now_step: Option<usize>, now_text: Option<&str>) {
    assert_eq!(
        (
            summary.done_count(),
            summary.step_count(),
            summary.now_step(),
            summary.now_text()
        ),
        (done, steps, now_step, now_text)
    );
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
fn parser_slug_and_state_only_and_all_five_states() {
    let cases = [
        ("[lane buoy-parser] working", LaneState::Working),
        ("[lane buoy_2.0-rc1] needs_you", LaneState::NeedsYou),
        ("  [lane Tide.Table] waits  ", LaneState::Waits),
        ("[lane harbour-sync] parked", LaneState::Parked),
        ("[lane a] done", LaneState::Done),
    ];
    for (input, state) in cases {
        let p = parse_lane_line(input).unwrap_or_else(|| panic!("expected valid lane line: {input:?}"));
        assert_eq!(
            (p.state, p.title, p.plan, p.next, p.waits),
            (state, None, None, None, None)
        );
        assert_eq!(p.marks, []);
    }
}

#[test]
fn parser_every_field_reordered_and_unknown_ignored() {
    let full = "[lane buoy-parser] needs_you | title: Update tide offset table | plan: read fixtures; edit buoy.rs; run tests | next: verify harbour | waits: approve PR #12 | 1 done | 2 working: editing src/buoy.rs | 3 waits: review";
    let parsed = parse_lane_line(full).expect("full lane line parses");
    assert_eq!(parsed.slug, "buoy-parser");
    assert_eq!(parsed.state, LaneState::NeedsYou);
    assert_eq!(parsed.title.as_deref(), Some("Update tide offset table"));
    assert_eq!(
        parsed.plan,
        Some(vec![
            "read fixtures".to_owned(),
            "edit buoy.rs".to_owned(),
            "run tests".to_owned(),
        ])
    );
    assert_eq!(parsed.next.as_deref(), Some("verify harbour"));
    assert_eq!(parsed.waits.as_deref(), Some("approve PR #12"));
    assert_eq!(
        parsed.marks,
        vec![
            step_mark(1, LaneMark::Done, None),
            step_mark(2, LaneMark::Working, Some("editing src/buoy.rs")),
            step_mark(3, LaneMark::Waits, Some("review")),
        ]
    );

    let reordered = "[lane buoy-parser] working  |  2 working: note: with colon | why: extra ignored |  | waits: none | next: run tests | plan: ; read ; ; write ; | title: Tide parser | custom field";
    let parsed2 = parse_lane_line(reordered).expect("reordered line parses");
    assert_eq!(parsed2.title.as_deref(), Some("Tide parser"));
    assert_eq!(parsed2.plan, Some(vec!["read".to_owned(), "write".to_owned()]));
    assert_eq!(parsed2.next.as_deref(), Some("run tests"));
    assert_eq!(parsed2.waits.as_deref(), Some("none"));
    assert_eq!(
        parsed2.marks,
        vec![step_mark(2, LaneMark::Working, Some("note: with colon"))]
    );
}

#[test]
fn parser_rejects_invalid_forms_and_requires_spaced_pipe() {
    let max_slug = "a".repeat(LANE_SLUG_MAX_CHARS);
    let over_slug = "a".repeat(LANE_SLUG_MAX_CHARS + 1);
    assert!(parse_lane_line(&format!("[lane {max_slug}] working")).is_some());

    let over_slug_line = format!("[lane {over_slug}] working");
    let invalid = [
        "[lane buoy-parser] blocked",
        "[lane buoy-parser] WORKING",
        "[lane buoy-parser] Needs_You",
        "[lane buoy-parser]working",
        "[lane buoy-parser]  working",
        "Note: [lane buoy-parser] working",
        "\x1b[31m[lane buoy-parser] working",
        "[lane buoy-parser] working right now",
        "[lane buoy-parser] working |title: tide",
        "[lane buoy-parser] working| title: tide",
        "[lane buoy-parser] working |",
        "[lane buoy-parser] working |   ",
        "[lane ] working",
        "[lane] working",
        over_slug_line.as_str(),
        "[lane buoy parser] working",
        "[lane  buoy] working",
        "[lane buoy/parser] working",
        "[lane <slug>] working",
        "[lane øy] working",
        "[lane buoy-parser] working\nmore",
    ];
    for case in invalid {
        assert_eq!(parse_lane_line(case), None, "must reject invalid line: {case:?}");
    }

    // A `|` without at least one space on each side is not a separator.
    let parsed = parse_lane_line("[lane buoy-parser] working | title: a|b | next: c |d | waits: e| f")
        .expect("unspaced pipes stay inside field values");
    assert_eq!(parsed.title.as_deref(), Some("a|b"));
    assert_eq!(parsed.next.as_deref(), Some("c |d"));
    assert_eq!(parsed.waits.as_deref(), Some("e| f"));

    // A leading double separator after state skips the empty field cleanly.
    let parsed_double = parse_lane_line("[lane buoy-parser] working |  | title: Tide").expect("double separator");
    assert_eq!(parsed_double.title.as_deref(), Some("Tide"));
}

#[test]
fn parser_step_marks_invalid_numbers_and_count_limits() {
    let line = "[lane buoy-parser] working | 0 done | 0 working: bad | 99999999999999999999 done | 65536 done | abc done | -1 done | +1 done | 1a done | 2 DONE | 2 done extra | 2 done:   | 3 waits: hold | 65535 working";
    let parsed = parse_lane_line(line).expect("invalid marks are ignored while line stays valid");
    assert_eq!(
        parsed.marks,
        vec![
            step_mark(2, LaneMark::Done, None),
            step_mark(3, LaneMark::Waits, Some("hold")),
            step_mark(65_535, LaneMark::Working, None),
        ]
    );

    let twelve_steps = (1..=12).map(|n| format!("step {n}")).collect::<Vec<_>>().join("; ");
    let twelve_marks = (1..=12).map(|n| format!("{n} done")).collect::<Vec<_>>().join(" | ");
    let capped = parse_lane_line(&format!(
        "[lane buoy-parser] working | plan: ; {twelve_steps} | {twelve_marks}"
    ))
    .expect("over-cap plan and marks still parse");
    let plan = capped.plan.expect("plan present");
    assert_eq!(plan.len(), LANE_MAX_STEPS);
    assert_eq!((plan[0].as_str(), plan[9].as_str()), ("step 1", "step 10"));
    assert_eq!(capped.marks.len(), LANE_MAX_MARKS);
    assert_eq!((capped.marks[0].step, capped.marks[9].step), (1, 10));
}

#[test]
fn parser_bounds_multibyte_hostile_text_and_max_byte_length() {
    let long_mb = "øæå🌊".repeat(80); // 320 chars, 800 bytes
    let bounded_line = format!(
        "[lane buoy-parser] working | title: {long_mb} | plan: {long_mb} | next: {long_mb} | waits: {long_mb} | 1 working: {long_mb}"
    );
    assert!(bounded_line.len() <= LANE_LINE_MAX_BYTES);
    let parsed = parse_lane_line(&bounded_line).expect("multibyte bounded line parses");

    assert_bounded(parsed.title.as_deref().expect("title"), LANE_TITLE_MAX_CHARS);
    assert_bounded(&parsed.plan.as_ref().expect("plan")[0], LANE_STEP_TEXT_MAX_CHARS);
    assert_bounded(parsed.marks[0].note.as_deref().expect("note"), LANE_NOTE_MAX_CHARS);
    assert_bounded(parsed.next.as_deref().expect("next"), LANE_NEXT_MAX_CHARS);
    assert_bounded(parsed.waits.as_deref().expect("waits"), LANE_WAITS_MAX_CHARS);

    let empty =
        parse_lane_line("[lane buoy-parser] working | title:   | plan: ; ; | next: \t | waits:   ").expect("empty");
    assert_eq!(
        (empty.title, empty.plan, empty.next, empty.waits),
        (None, None, None, None)
    );

    let hostile = "fix \x1b[31m\u{202E}tide\x07\u{200B}\r\t  now";
    let expected = sanitize_and_bound(hostile, LANE_TITLE_MAX_CHARS);
    let sanitized = parse_lane_line(&format!(
        "[lane buoy-parser] working | title: {hostile} | next: {hostile} | 1 working: {hostile}"
    ))
    .expect("hostile values are sanitised");
    assert_eq!(sanitized.title.as_deref(), Some(expected.as_str()));
    assert_eq!(sanitized.next.as_deref(), Some(expected.as_str()));
    assert_eq!(sanitized.marks[0].note.as_deref(), Some(expected.as_str()));
    assert!(!expected.chars().any(is_deceptive_display_char));

    let prefix = "[lane buoy-parser] working | title: ";
    let exact_max = format!("{prefix}{}", "a".repeat(LANE_LINE_MAX_BYTES - prefix.len()));
    assert_eq!(exact_max.len(), LANE_LINE_MAX_BYTES);
    assert!(parse_lane_line(&exact_max).is_some());
    assert_eq!(parse_lane_line(&format!("{exact_max}a")), None);
}

#[test]
fn document_position_start_and_trailing_run() {
    let lane_text = "[lane buoy-parser] working | next: run tests";
    let code = Node::Code {
        language: Some("rust".to_owned()),
        text: "fn tide() {}".to_owned(),
        tokens: Vec::new(),
    };
    let last_para = agent_nodes_block(1, vec![code, para(lane_text)]);
    assert_eq!(
        lane_line_in_block(&last_para).expect("last paragraph").slug,
        "buoy-parser"
    );

    let with_nl = agent_block(2, &format!("Checked harbour offsets.\n{lane_text}"));
    assert_eq!(lane_line_in_block(&with_nl).expect("after newline").slug, "buoy-parser");
    let with_sp = agent_block(3, &format!("Checked harbour offsets (3 files) {lane_text}"));
    assert_eq!(lane_line_in_block(&with_sp).expect("after space").slug, "buoy-parser");

    let two_paras = agent_nodes_block(4, vec![para("[lane old-slug] working"), para("[lane new-slug] done")]);
    let p2 = lane_line_in_block(&two_paras).expect("second paragraph wins");
    assert_eq!((p2.slug.as_str(), p2.state), ("new-slug", LaneState::Done));

    let same = agent_block(5, "[lane old-slug] working\n[lane new-slug] parked");
    let ps = lane_line_in_block(&same).expect("newest in same paragraph wins");
    assert_eq!((ps.slug.as_str(), ps.state), ("new-slug", LaneState::Parked));
}

#[test]
fn document_position_non_paragraph_and_non_agent_exclusions() {
    let lane_text = "[lane buoy-parser] working | next: run tests";
    let list_node = Node::List {
        ordered: false,
        start: 1,
        items: vec![ListItem {
            task: None,
            nodes: vec![para(lane_text)],
        }],
    };
    let code_node = Node::Code {
        language: None,
        text: lane_text.to_owned(),
        tokens: Vec::new(),
    };
    for (id, nodes) in [
        (6, vec![para(lane_text), para("After.")]),
        (7, vec![para(lane_text), list_node.clone()]),
        (8, vec![para(lane_text), code_node.clone()]),
    ] {
        assert_eq!(lane_line_in_block(&agent_nodes_block(id, nodes)), None);
    }

    let excluded_nodes = [
        list_node,
        Node::Quote(vec![para(lane_text)]),
        code_node,
        Node::Table {
            head: vec![plain_inlines(lane_text)],
            rows: Vec::new(),
        },
        Node::Heading {
            level: 2,
            text: plain_inlines(lane_text),
        },
        Node::Embed(Embed {
            kind: EmbedKind::Other("txt".to_owned()),
            asset: AssetRef::new("tide.txt"),
            width: 0,
            height: 0,
            fallback: lane_text.to_owned(),
        }),
    ];
    for (id, node) in (100u64..).zip(excluded_nodes) {
        assert_eq!(lane_line_in_block(&agent_nodes_block(id, vec![node])), None);
    }

    let tool = Block {
        id: BlockId::new(201),
        body: BlockBody::ToolRun(vec![ToolCall {
            name: lane_text.to_owned(),
            argument: "src/buoy.rs".to_owned(),
            preview: Vec::new(),
        }]),
    };
    let question = Block {
        id: BlockId::new(202),
        body: BlockBody::Question(Question {
            title: lane_text.to_owned(),
            prompt: None,
            options: Vec::new(),
            multi_select: false,
            tabs: Vec::new(),
            active_tab: None,
            review: Vec::new(),
            allow_free_text: false,
        }),
    };
    for block in [
        person_block(200, lane_text),
        tool,
        question,
        divider_block(203, lane_text),
    ] {
        assert_eq!(lane_line_in_block(&block), None);
    }
}

#[test]
fn document_position_sentence_mention_four_occurrences_and_split_inlines() {
    let mention = agent_block(
        1,
        "Use [lane buoy-parser] working at the end of a message to report progress.",
    );
    assert_eq!(lane_line_in_block(&mention), None);

    // Three occurrences: 3rd-from-last (the 1st) is tried and parses.
    let three_occ = agent_block(
        2,
        "[lane buoy-parser] working | next: [lane b] invalid | [lane c] invalid",
    );
    let parsed_three = lane_line_in_block(&three_occ).expect("3rd-from-last candidate is tried");
    assert_eq!(parsed_three.slug, "buoy-parser");
    assert_eq!(parsed_three.next.as_deref(), Some("[lane b] invalid"));

    // Four occurrences: tries only the last 3, so the valid 1st occurrence is not reached.
    let four_occ = agent_block(
        3,
        "[lane buoy-parser] working | next: [lane b] invalid | [lane c] invalid | [lane d] invalid",
    );
    assert_eq!(lane_line_in_block(&four_occ), None);

    // `[lane` split across two inlines by a style change does not panic and gives None.
    let split_prefix = agent_nodes_block(
        4,
        vec![Node::Paragraph(vec![
            styled_inline("[la", InlineStyle::BOLD),
            styled_inline("ne buoy-parser] working", InlineStyle::NONE),
        ])],
    );
    assert_eq!(lane_line_in_block(&split_prefix), None);

    // Oversized multi-inline paragraph (> 4,096 bytes) still extracts a trailing lane line.
    let oversized_multi = agent_nodes_block(
        5,
        vec![Node::Paragraph(vec![
            styled_inline(&"tide-pool log ".repeat(400), InlineStyle::NONE),
            styled_inline("[lane buoy-parser] working | next: finish", InlineStyle::CODE),
        ])],
    );
    let parsed_tail = lane_line_in_block(&oversized_multi).expect("trailing lane line after long prefix");
    assert_eq!(
        (parsed_tail.slug.as_str(), parsed_tail.next.as_deref()),
        ("buoy-parser", Some("finish"))
    );
}

#[test]
fn fold_plan_marks_replan_invalid_steps_other_slugs_and_newest_fields() {
    let doc = doc_with_blocks(vec![
        person_block(1, "Update buoy parser"),
        agent_block(
            2,
            "[lane buoy-parser] working | title: Tide parser | plan: read fixtures; edit buoy.rs; add tests | 1 working: reading | next: old next | waits: old waits",
        ),
        agent_block(
            3,
            "[lane harbour-docs] needs_you | title: Other task | plan: write docs | waits: other wait",
        ),
        agent_block(
            4,
            "[lane buoy-parser] working | 0 done | 1 done: loaded 4 tables | 2 working: editing | 99 done",
        ),
        agent_block(
            5,
            "[lane buoy-parser] needs_you | title: Tide parser v2 | 2 done | 3 waits: review PR #12 | waits: please review",
        ),
    ]);

    let summary = derive_lane_summary(&doc).expect("lane summary");
    assert_eq!(summary.slug, "buoy-parser");
    assert_eq!(summary.state, LaneState::NeedsYou);
    assert_eq!(summary.title.as_deref(), Some("Tide parser v2"));
    assert_eq!(summary.next, None, "older next: must not leak into newer state");
    assert_eq!(summary.waits.as_deref(), Some("please review"));
    assert_eq!(summary.block, BlockId::new(5));
    assert!(summary.fresh);
    assert_eq!(summary.steps.len(), 3);
    assert_step(&summary, 0, Some(LaneMark::Done), Some("loaded 4 tables"));
    assert_step(&summary, 1, Some(LaneMark::Done), None);
    assert_step(&summary, 2, Some(LaneMark::Waits), Some("review PR #12"));
    assert_stats(&summary, 2, 3, Some(2), Some("please review"));

    // A new plan replaces the old plan, clears prior marks, and stops the walk at the plan line.
    let replan_doc = doc_with_blocks(vec![
        person_block(1, "Start"),
        agent_block(
            2,
            "[lane buoy-parser] working | title: Old | plan: old a; old b | 1 done | 2 done",
        ),
        agent_block(
            3,
            "[lane buoy-parser] working | plan: new a; new b; new c | 1 working: started",
        ),
        agent_block(4, "[lane buoy-parser] working | next: keep going"),
    ]);
    let replan = derive_lane_summary(&replan_doc).expect("replan summary");
    assert_eq!(replan.title, None, "walk stops at the newest plan line");
    assert_eq!(replan.steps[0].text, "new a");
    assert_step(&replan, 0, Some(LaneMark::Working), Some("started"));
    assert_step(&replan, 1, None, None);
    assert_stats(&replan, 0, 3, Some(0), Some("keep going"));
}

#[test]
fn fold_dividers_fresh_slash_commands_and_no_plan() {
    let doc = doc_with_blocks(vec![
        person_block(1, "Old session"),
        agent_block(2, "[lane old-lane] working | plan: before clear"),
        divider_block(3, CONVERSATION_CLEARED_LABEL),
        person_block(4, "New session"),
        agent_block(5, "[lane buoy-parser] working | plan: step one; step two"),
        divider_block(6, CONVERSATION_COMPACTED_LABEL),
        agent_block(7, "[lane buoy-parser] working | 1 done | next: step two"),
        person_block(8, "/model sonnet"),
        person_block(9, "/effort high"),
        person_block(10, "   "),
    ]);
    let fresh = derive_lane_summary(&doc).expect("compacted does not stop walk");
    assert_eq!(fresh.slug, "buoy-parser");
    assert_stats(&fresh, 1, 2, None, Some("step two"));
    assert!(fresh.fresh, "local slash commands keep fresh true");

    let cleared = doc_with_blocks(vec![
        person_block(1, "Before"),
        agent_block(2, "[lane buoy-parser] working"),
        divider_block(3, CONVERSATION_CLEARED_LABEL),
        person_block(4, "After"),
    ]);
    assert_eq!(derive_lane_summary(&cleared), None);

    let stale = doc_with_blocks(vec![
        person_block(1, "Start"),
        agent_block(2, "[lane buoy-parser] working | plan: a; b | 1 working"),
        person_block(3, "Also check the harbour offset."),
        agent_block(4, "Sure, looking now."),
    ]);
    let stale_summary = derive_lane_summary(&stale).expect("stale lane summary");
    assert!(!stale_summary.fresh);
    assert_eq!(stale_summary.block, BlockId::new(2));

    let plain = doc_with_blocks(vec![person_block(1, "Hi"), agent_block(2, "Hello.")]);
    assert_eq!(derive_lane_summary(&plain), None);

    let no_plan_doc = doc_with_blocks(vec![
        person_block(1, "Quick check"),
        agent_block(2, "[lane buoy-parser] waits | waits: CI run | 1 done"),
    ]);
    let no_plan = derive_lane_summary(&no_plan_doc).expect("summary without plan is valid");
    assert_stats(&no_plan, 0, 0, None, Some("CI run"));

    let max_scan = u64::try_from(LANE_MAX_SCAN_BLOCKS).expect("max scan fits u64");
    let mut beyond_cap = Vec::with_capacity(LANE_MAX_SCAN_BLOCKS + 1);
    beyond_cap.push(agent_block(0, "[lane buoy-parser] working"));
    beyond_cap.extend((1..=max_scan).map(|idx| agent_block(idx, "Plain tide status update.")));
    assert_eq!(derive_lane_summary(&doc_with_blocks(beyond_cap)), None);
}

#[test]
fn fold_helper_methods_across_all_five_states_and_tie_break() {
    let cases = [
        (
            "[lane b] working | plan: a; b; c | 1 done | 2 working | next: run | waits: w",
            1,
            3,
            Some(1),
            Some("run"),
        ),
        (
            "[lane b] needs_you | plan: a; b; c | 1 done | 2 working | 3 waits | next: r | waits: ok",
            1,
            3,
            Some(2),
            Some("ok"),
        ),
        (
            "[lane b] waits | plan: a; b | 1 waits | next: run | waits: CI",
            0,
            2,
            Some(0),
            Some("CI"),
        ),
        (
            "[lane b] parked | plan: a; b | 1 done | next: run | waits: later",
            1,
            2,
            None,
            None,
        ),
        (
            "[lane b] done | plan: a; b | 1 done | 2 done | next: run | waits: none",
            2,
            2,
            None,
            None,
        ),
    ];

    for (line, done, steps, now_step, now_text) in cases {
        let doc = doc_with_blocks(vec![person_block(1, "Work"), agent_block(2, line)]);
        let summary = derive_lane_summary(&doc).expect("lane summary");
        assert_stats(&summary, done, steps, now_step, now_text);
    }
}

#[test]
fn carrying_why_summary_fills_lane_and_bounds_text_bytes() {
    let no_person = doc_with_blocks(vec![agent_block(1, "[lane buoy-parser] working | next: check")]);
    let empty_why = derive_why_summary(&no_person, false);
    assert!(empty_why.is_empty());
    assert_eq!(empty_why.lane, None);
    assert_eq!(empty_why.text_bytes(), 0);

    let doc = doc_with_blocks(vec![
        person_block(1, "Check harbour tide offsets"),
        agent_block(
            2,
            "[lane buoy-parser] working | title: Offsets | plan: read; fix | 1 working: r | next: edit",
        ),
    ]);
    let why = derive_why_summary(&doc, false);
    let lane = why.lane.as_ref().expect("lane filled");
    assert_eq!(lane.slug, "buoy-parser");
    assert_eq!(why.text_bytes(), why.asks[0].text.len() + lane.text_bytes());

    let max_slug = "s".repeat(LANE_SLUG_MAX_CHARS);
    let big_mb = "øæå🌊".repeat(80);
    let ten_steps = (0..LANE_MAX_STEPS)
        .map(|_| "🌊".repeat(90))
        .collect::<Vec<_>>()
        .join("; ");
    let mut blocks = vec![
        person_block(1, &"øæå🌊".repeat(200)),
        agent_block(
            2,
            &format!("[lane {max_slug}] working | title: {big_mb} | plan: {ten_steps}"),
        ),
    ];
    for step_num in 1..=u64::try_from(LANE_MAX_STEPS).expect("max steps fits u64") {
        let text = format!("[lane {max_slug}] working | {step_num} working: {big_mb}");
        blocks.push(agent_block(2 + step_num, &text));
    }
    let tail_text = format!("[lane {max_slug}] working | next: {big_mb} | waits: {big_mb}");
    blocks.push(agent_block(50, &tail_text));

    let worst_why = derive_why_summary(&doc_with_blocks(blocks), false);
    let worst_lane = worst_why.lane.as_ref().expect("worst lane");
    assert!(worst_lane.text_bytes() <= LANE_SUMMARY_MAX_TEXT_BYTES);
    assert!(worst_why.text_bytes() <= WHY_SUMMARY_MAX_TEXT_BYTES);
}

#[test]
fn cost_4096_blocks_no_lane_and_plan_3000_blocks_back() {
    #[cfg(debug_assertions)]
    let budget = Duration::from_millis(500);
    #[cfg(not(debug_assertions))]
    let budget = Duration::from_millis(50);

    let prose = "Checked the harbour tide table across all seasonal buoys and verified offsets.";
    let no_lane_blocks: Vec<Block> = (0..4_096u64)
        .map(|idx| {
            if idx % 2 == 0 {
                person_block(idx, "Run check")
            } else {
                agent_block(idx, prose)
            }
        })
        .collect();
    let no_lane_doc = doc_with_blocks(no_lane_blocks);
    let start = Instant::now();
    assert_eq!(derive_lane_summary(&no_lane_doc), None);
    let elapsed = start.elapsed();
    assert!(
        elapsed < budget,
        "4,096-block no-lane scan took {elapsed:?} (budget {budget:?})"
    );

    let mut deep_blocks = Vec::with_capacity(4_001);
    deep_blocks.push(agent_block(
        0,
        "[lane buoy-parser] working | title: Unreachable | plan: stale",
    ));
    deep_blocks.extend((1..999u64).map(|idx| agent_block(idx, prose)));
    deep_blocks.push(agent_block(
        999,
        "[lane buoy-parser] working | title: Tide parser | plan: read; edit; verify",
    ));
    deep_blocks.extend((1_000..4_000u64).map(|idx| agent_block(idx, prose)));
    deep_blocks.push(agent_block(
        4_000,
        "[lane buoy-parser] working | 1 done | 2 working | next: run tests",
    ));
    let deep_doc = doc_with_blocks(deep_blocks);

    let start_deep = Instant::now();
    let deep = derive_lane_summary(&deep_doc).expect("plan 3,000 blocks back");
    let elapsed_deep = start_deep.elapsed();
    assert_eq!(deep.title.as_deref(), Some("Tide parser"));
    assert_stats(&deep, 1, 3, Some(1), Some("run tests"));
    assert!(
        elapsed_deep < budget,
        "3,000-block plan scan took {elapsed_deep:?} (budget {budget:?})"
    );
}

#[test]
fn lane_state_words_and_row_detail_and_row_text_cover_all_five_states() {
    let cases = [
        (
            "[lane buoy-parser] working | next: run tide suite | waits: ignored while working",
            LaneState::Working,
            "Working",
            Some("run tide suite"),
            "Working buoy-parser run tide suite",
        ),
        (
            "[lane buoy-parser] working | waits: only waits present",
            LaneState::Working,
            "Working",
            None,
            "Working buoy-parser",
        ),
        (
            "[lane buoy-parser] needs_you | next: ignored | waits: approve table offset",
            LaneState::NeedsYou,
            "Needs you",
            Some("approve table offset"),
            "Needs you buoy-parser approve table offset",
        ),
        (
            "[lane buoy-parser] needs_you | next: only next present",
            LaneState::NeedsYou,
            "Needs you",
            None,
            "Needs you buoy-parser",
        ),
        (
            "[lane buoy-parser] waits | next: ignored | waits: harbour telemetry feed",
            LaneState::Waits,
            "Waiting",
            Some("harbour telemetry feed"),
            "Waiting buoy-parser harbour telemetry feed",
        ),
        (
            "[lane buoy-parser] waits",
            LaneState::Waits,
            "Waiting",
            None,
            "Waiting buoy-parser",
        ),
        (
            "[lane buoy-parser] parked | next: later | waits: paused",
            LaneState::Parked,
            "Parked",
            None,
            "Parked buoy-parser",
        ),
        (
            "[lane buoy-parser] parked",
            LaneState::Parked,
            "Parked",
            None,
            "Parked buoy-parser",
        ),
        (
            "[lane buoy-parser] done | next: none | waits: none",
            LaneState::Done,
            "Done",
            None,
            "Done buoy-parser",
        ),
        (
            "[lane buoy-parser] done",
            LaneState::Done,
            "Done",
            None,
            "Done buoy-parser",
        ),
    ];

    for (raw, expected_state, expected_word, expected_detail, expected_text) in cases {
        let parsed = parse_lane_line(raw).unwrap_or_else(|| panic!("valid lane line: {raw}"));
        assert_eq!(parsed.state, expected_state);
        assert_eq!(parsed.state.word(), expected_word);
        assert_eq!(parsed.row_detail(), expected_detail, "detail for {raw}");
        assert_eq!(parsed.row_text(), expected_text, "row_text for {raw}");
    }
}

#[test]
fn lane_row_at_accepts_every_state_and_trailing_runs_of_lane_paragraphs() {
    let states = [
        ("[lane buoy-1] working | next: check gauges", LaneState::Working),
        ("[lane buoy-2] needs_you | waits: confirm offset", LaneState::NeedsYou),
        ("[lane buoy-3] waits | waits: build on pod", LaneState::Waits),
        ("[lane buoy-4] parked", LaneState::Parked),
        ("[lane buoy-5] done", LaneState::Done),
    ];

    for (raw, state) in states {
        let nodes = vec![para("Checked the harbour tables."), para(raw)];
        assert!(!is_lane_row_candidate(&nodes, 0));
        assert_eq!(lane_row_at(&nodes, 0), None);
        assert!(is_lane_row_candidate(&nodes, 1));
        let row = lane_row_at(&nodes, 1).unwrap_or_else(|| panic!("expected row for {raw}"));
        assert_eq!(row.state, state);
    }

    // Trailing run of two valid lane paragraphs yields two rows.
    let two_rows = vec![
        para("Finished both checks."),
        para("[lane north-pier] done"),
        para("[lane south-pier] working | next: compare tides"),
    ];
    assert!(!is_lane_row_candidate(&two_rows, 0));
    assert!(is_lane_row_candidate(&two_rows, 1));
    assert!(is_lane_row_candidate(&two_rows, 2));
    assert_eq!(
        lane_row_at(&two_rows, 1).expect("first trailing row").row_text(),
        "Done north-pier"
    );
    assert_eq!(
        lane_row_at(&two_rows, 2).expect("second trailing row").row_text(),
        "Working south-pier compare tides"
    );

    // If a trailing candidate fails to parse, earlier candidates in that run are rejected too.
    let broken_tail = vec![
        para("Summary."),
        para("[lane north-pier] done"),
        para("[lane south-pier] invalid_state"),
    ];
    assert!(is_lane_row_candidate(&broken_tail, 1));
    assert_eq!(lane_row_at(&broken_tail, 1), None);
    assert_eq!(lane_row_at(&broken_tail, 2), None);
}

#[test]
fn lane_row_at_examines_only_the_last_eight_paragraphs_with_a_bounded_parse_count() {
    let max = LANE_ROW_MAX_TRAILING_PARAGRAPHS;
    assert_eq!(max, 8);
    let lane = "[lane buoy-parser] working | next: run tide-pool harbour offset checks";

    let mut at_limit = vec![para("Prose.")];
    at_limit.extend((0..max).map(|_| para(lane)));
    assert_eq!(lane_row_at(&at_limit, 0), None);
    for idx in 1..at_limit.len() {
        assert!(lane_row_at(&at_limit, idx).is_some(), "row {idx} of a run at the limit");
    }

    // The longest run that the reader keeps in one block.
    let run = 1_024;
    let mut nodes = vec![para("Prose.")];
    nodes.extend((0..run).map(|_| para(lane)));
    LANE_ROW_PARAGRAPH_PARSES.with(|parses| parses.set(0));
    for idx in 0..nodes.len() {
        let in_last_eight = nodes.len() - idx <= max;
        assert_eq!(is_lane_row_candidate(&nodes, idx), in_last_eight, "candidate {idx}");
        assert_eq!(lane_row_at(&nodes, idx).is_some(), in_last_eight, "row {idx}");
    }
    let parses = LANE_ROW_PARAGRAPH_PARSES.with(std::cell::Cell::get);
    let bound = u64::try_from(max * (max + 1) / 2).expect("bound fits u64");
    assert_eq!(parses, bound, "paragraph parses for a run of {run} lane paragraphs");
}

#[test]
fn lane_row_at_rejects_middle_non_trailing_inline_styled_invalid_and_overlong_paragraphs() {
    let valid_lane = "[lane buoy-parser] working | next: run tests";

    // Middle paragraph followed by prose.
    let middle = vec![
        para("Format example:"),
        para(valid_lane),
        para("Write that line at the end."),
    ];
    assert!(!is_lane_row_candidate(&middle, 1));
    assert_eq!(lane_row_at(&middle, 1), None);

    // Paragraph before a list.
    let before_list = vec![
        para(valid_lane),
        Node::List {
            ordered: false,
            start: 1,
            items: vec![ListItem {
                task: None,
                nodes: vec![para("item")],
            }],
        },
    ];
    assert!(!is_lane_row_candidate(&before_list, 0));
    assert_eq!(lane_row_at(&before_list, 0), None);

    // Paragraph before a code block.
    let before_code = vec![
        para(valid_lane),
        Node::Code {
            language: Some("rust".to_owned()),
            text: "fn gauge() {}".to_owned(),
            tokens: Vec::new(),
        },
    ];
    assert!(!is_lane_row_candidate(&before_code, 0));
    assert_eq!(lane_row_at(&before_code, 0), None);

    // Sentence followed by a lane line in one paragraph: not a row, while strip still reads it.
    let same_para_text = format!("Finished checking offsets.\n{valid_lane}");
    let same_para_nodes = vec![para(&same_para_text)];
    assert!(!is_lane_row_candidate(&same_para_nodes, 0));
    assert_eq!(lane_row_at(&same_para_nodes, 0), None);
    assert!(lane_line_in_block(&agent_nodes_block(10, same_para_nodes)).is_some());

    // Invalid state word.
    let invalid_state = vec![para("[lane buoy-parser] blocked | next: retry")];
    assert!(is_lane_row_candidate(&invalid_state, 0));
    assert_eq!(lane_row_at(&invalid_state, 0), None);

    // Styled or linked first inline is not plain text.
    let bold_first = vec![Node::Paragraph(vec![styled_inline(valid_lane, InlineStyle::BOLD)])];
    assert!(!is_lane_row_candidate(&bold_first, 0));
    assert_eq!(lane_row_at(&bold_first, 0), None);

    let linked_first = vec![Node::Paragraph(vec![Inline {
        text: valid_lane.to_owned(),
        style: InlineStyle::NONE,
        link: Some("https://example.com".to_owned()),
    }])];
    assert!(!is_lane_row_candidate(&linked_first, 0));
    assert_eq!(lane_row_at(&linked_first, 0), None);

    // Over LANE_LINE_MAX_BYTES is rejected.
    let over_limit = format!("[lane buoy-parser] working | next: {}", "a".repeat(LANE_LINE_MAX_BYTES));
    let over_nodes = vec![para(&over_limit)];
    assert!(is_lane_row_candidate(&over_nodes, 0));
    assert_eq!(lane_row_at(&over_nodes, 0), None);

    // Out-of-bounds indices return false / None.
    let single = vec![para(valid_lane)];
    assert!(!is_lane_row_candidate(&single, 1));
    assert_eq!(lane_row_at(&single, 1), None);
    assert!(!is_lane_row_candidate(&[], 0));
    assert_eq!(lane_row_at(&[], 0), None);
}

#[test]
fn lane_row_at_accepts_wrapped_newlines_and_styled_inner_inlines_and_sanitises_hostile_text() {
    // Wrapped lane line with internal newline in one plain inline.
    let wrapped_single = vec![para(
        "[lane buoy-parser] needs_you | title: Autumn tide fix\n| waits: approve north and\nsouth pier offsets",
    )];
    let row = lane_row_at(&wrapped_single, 0).expect("wrapped lane line is a row");
    assert_eq!(
        row.row_text(),
        "Needs you buoy-parser approve north and south pier offsets"
    );

    // Wrapped lane line split across multiple inlines (plain prefix + code span + plain suffix).
    let wrapped_multi = vec![Node::Paragraph(vec![
        styled_inline("[lane buoy-parser] working | title: Fix ", InlineStyle::NONE),
        styled_inline("buoy_parser", InlineStyle::CODE),
        styled_inline("\n| next: run ", InlineStyle::NONE),
        styled_inline("tide_tests", InlineStyle::CODE),
    ])];
    assert!(is_lane_row_candidate(&wrapped_multi, 0));
    let multi_row = lane_row_at(&wrapped_multi, 0).expect("multi-inline wrapped lane line is a row");
    assert_eq!(multi_row.row_text(), "Working buoy-parser run tide_tests");

    // Hostile text with control characters, bidi overrides, and overlong detail stays sanitised and bounded.
    let long_hostile = format!(
        "[lane buoy-parser] needs_you | waits: \x07\x1b[31mcheck\u{202E}table\u{2066} {}",
        "w".repeat(LANE_WAITS_MAX_CHARS + 80)
    );
    let hostile_nodes = vec![para(&long_hostile)];
    let hostile_row = lane_row_at(&hostile_nodes, 0).expect("hostile waits text parses safely");
    let detail = hostile_row.row_detail().expect("sanitised detail");
    assert_bounded(detail, LANE_WAITS_MAX_CHARS);
    assert!(
        !detail
            .chars()
            .any(|ch| ch.is_control() || is_deceptive_display_char(ch)),
        "row_detail must contain no control or bidi characters: {detail:?}"
    );
    let text = hostile_row.row_text();
    assert!(
        !text.chars().any(|ch| ch.is_control() || is_deceptive_display_char(ch)),
        "row_text must contain no control or bidi characters: {text:?}"
    );
    assert!(text.starts_with("Needs you buoy-parser "));
}
