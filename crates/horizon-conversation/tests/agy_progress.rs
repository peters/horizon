//! Visible activity while Agy folds the middle of a long run (CONV-172, CONV-176).

use horizon_conversation::document::{build, build_paged_history};
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, DocumentLimits, IncrementalDocumentBuilder};

const NO_LABELS: [&str; 0] = [];
const RULE: &str = "────────────────────────────────────────────────────────────";
const WORK: &str = "\
> Check the greenhouse.

○ Thought for 5m 32s (Checking the vents before the next test)
● Ran (ls beds)
● Explored 4 files (roof.py, vent.py, door.py, +1)
… 56 more actions (44 reads, 12 commands: 1 failed) …
● Edited 4 files (roof.py, vent.py, door.py, +1)
● Explored 3 files (air.py, light.py, fan.py) (ctrl+o to expand)";
const STEPS: &str = "\
⢸ 2/5 steps · Reading file...
  └ ✓ Check the plan
    ✓ Inspect the roof
    ● Test the vents
    ○ Start the fans
    ○ Write the report";

fn screen(rows: &str) -> TerminalLines {
    let text = format!("{rows}\n{RULE}\n>\n{RULE}\nesc to cancel");
    TerminalLines::from_raw_lines(40, text.lines())
}

fn read(rows: &str) -> ConversationDocument {
    let doc = build(AgentKind::Agy, &screen(rows), None);
    assert_eq!(doc.validate(), Ok(()));
    doc
}

fn labels(doc: &ConversationDocument) -> Vec<&str> {
    doc.blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::Divider(label) => Some(label.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn the_visible_work_stays_between_the_prompt_and_the_live_status() {
    let doc = read(&format!("{WORK}\n{STEPS}"));
    assert_eq!(
        doc.status.as_ref().map(|s| s.text.as_str()),
        Some("2/5 steps · Reading file...")
    );
    assert_eq!(doc.permission_prompt, None);
    assert_eq!(
        labels(&doc),
        [
            "Checking the vents before the next test · 5m 32s",
            "56 more actions (44 reads, 12 commands: 1 failed)",
            "Now · Test the vents",
        ]
    );
    let bodies: Vec<_> = doc.blocks.iter().map(|block| &block.body).collect();
    let [
        BlockBody::Person(_),
        BlockBody::Divider(_),
        BlockBody::ToolRun(before),
        BlockBody::Divider(_),
        BlockBody::ToolRun(after),
        BlockBody::Divider(_),
    ] = bodies.as_slice()
    else {
        panic!("unexpected blocks: {bodies:?}");
    };
    assert_eq!(before.len(), 2);
    assert_eq!(before[0].argument, "ls beds");
    assert_eq!(before[1].argument, "4 files (roof.py, vent.py, door.py, +1)");
    assert_eq!(after.len(), 2);
    assert_eq!(after[0].name, "Edited");
    assert_eq!(after[1].argument, "3 files (air.py, light.py, fan.py)");
}

#[test]
fn the_active_step_changes_without_copying_the_plan_or_the_queue() {
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Agy);
    let next = STEPS
        .replace("2/5", "3/5")
        .replace("● Test", "✓ Test")
        .replace("○ Start", "● Start");
    let mut previous = None;
    for (tail, expected) in [(STEPS, "Now · Test the vents"), (next.as_str(), "Now · Start the fans")] {
        let input = screen(&format!("{WORK}\n{tail}\n▸ Check again (alt+m to send immediately)"));
        let doc = build(AgentKind::Agy, &input, previous.as_ref());
        assert_eq!(builder.build(&input), &doc);
        assert_eq!(doc.validate(), Ok(()));
        assert_eq!(labels(&doc).last().copied(), Some(expected));
        assert_eq!(doc.queued_previews, ["Check again"]);
        previous = Some(doc);
    }
    let input = screen(&format!("{WORK}\n\n  Ready."));
    let done = build(AgentKind::Agy, &input, previous.as_ref());
    assert_eq!(builder.build(&input), &done);
    assert!(done.status.is_none());
    assert!(labels(&done).iter().all(|label| !label.starts_with("Now ·")));
    assert_eq!(done.queued_previews, Vec::<String>::new());
}

#[test]
fn only_an_active_step_of_a_live_list_gets_a_label() {
    for hook in ["  └ ", "  ⎿  "] {
        let rows = format!("> Check it\n⣽ 0/2 steps · Working...\n{hook}● Test roof\n    ○ Paint roof");
        assert_eq!(labels(&read(&rows)), ["Now · Test roof"]);
        assert_eq!(labels(&read(&rows.replace("●", "✓"))), NO_LABELS);
        assert_eq!(
            labels(&read(&rows.replace("⣽ 0/2 steps · Working...", "  A list follows."))),
            NO_LABELS
        );
    }
}

#[test]
fn counts_require_the_tool_rows_and_keep_their_own_position() {
    let run = "● Ran (ls)\n… 1 more action (1 read) …\n○ Exploring 2 files (a, b)";
    let doc = read(&format!("> Check it\n{run}\n{run}"));
    assert_eq!(labels(&doc), ["1 more action (1 read)"; 2]);
    for (result, preview) in [
        ("  ⎿  Handle with care.", &["Handle with care."][..]),
        ("  └ First row\n     Second row", &["First row", "Second row"][..]),
    ] {
        let doc = read(&format!(
            "> Check it\n● Explored 1 file (note.txt)\n{result}\n… 3 more actions (2 reads, 1 command) …\n● Ran (pwd)"
        ));
        assert_eq!(labels(&doc), ["3 more actions (2 reads, 1 command)"]);
        let BlockBody::ToolRun(calls) = &doc.blocks[1].body else {
            panic!("missing first tool: {doc:?}");
        };
        assert_eq!(calls[0].preview, preview);
    }
    for example in [
        "  … 1 more action (1 read) …",
        "… 0 more actions …",
        "… 3 more actions (   ) …",
        "… 2 more action (2 reads) …",
        "… 03 more actions …",
        "… 999999999999999999999 more actions …",
        "… 3 more actions are needed …",
        "… 3 more actions (2 reads, 1 command) …\n  This is prose.",
        "… 3 more actions (2 reads, 1 command) …\n  └ output",
        "\x1b]8;;https://example.org/\x1b\\… 3 more actions (2 reads, 1 command) …\x1b]8;;\x1b\\",
    ] {
        let doc = read(&format!("> Check it\n● Ran (ls)\n{example}\n● Ran (pwd)"));
        assert_eq!(labels(&doc), NO_LABELS, "{example}: {doc:?}");
        assert!(format!("{:?}", doc.blocks).contains("more action"), "{example}");
    }
}

#[test]
fn ordinary_text_code_and_output_keep_their_words() {
    let row = "… 3 more actions (2 reads, 1 command) …";
    for rows in [
        format!("> Check it\n\n  {row}"),
        format!("> Check it\n\n  ~~~\n● Ran (ls)\n{row}\n● Ran (pwd)\n  ~~~"),
        format!("> Check it\n● Ran (ls)\n  └ output\n     {row}\n● Ran (pwd)"),
        format!("> Check it\n  {row}\n\n  The reply."),
        format!("> Check it\n  └ Just an example\n{row}\n● Ran (pwd)"),
        format!("> Check it\n● Ran (ls)\n  └ output\n  Some prose.\n{row}\n● Ran (pwd)"),
        format!("> Check it\n● Ran (ls)\n\n{row}\n● Ran (pwd)"),
    ] {
        let doc = read(&rows);
        assert_eq!(labels(&doc), NO_LABELS, "{rows}: {doc:?}");
        assert!(format!("{:?}", doc.blocks).contains("3 more actions"), "{rows}");
    }
}

#[test]
fn task_text_is_bounded_plain_text_and_does_not_change_the_status() {
    let name = format!("running SessionEnd hook\u{202e}test\u{2028}{}!", "ø🪴".repeat(300));
    let doc = read(&format!("> Inspect\n⣷ 0/1 steps · Working...\n  └ ● {name}"));
    let label = labels(&doc).first().copied().expect("active step");
    assert!(label.starts_with("Now · running SessionEnd hook\\u{202E}test "));
    assert!(label.ends_with('…'));
    assert!(label.len() <= DocumentLimits::MAX_STATUS_BYTES);
    assert_eq!(
        doc.status.as_ref().map(|s| s.text.as_str()),
        Some("0/1 steps · Working...")
    );
}

#[test]
fn the_live_label_names_only_the_solid_dots_in_the_task_column() {
    let list = "> Check it\n⣽ 1/5 steps · Working...\n  └ ✓ Start\n    ● Test vents\n      ● Example\n    ● Test fans\n    ✗ Check roof\n    ○ Finish";
    let doc = read(list);
    assert_eq!(labels(&doc), ["Now · Test vents · Test fans"]);
    for bad in ["5/5 steps", "0/0 steps", "one step", "20 steps"] {
        assert_eq!(labels(&read(&list.replace("1/5 steps", bad))), NO_LABELS);
    }
    let linked = list.replace("Test fans", "\x1b]8;;https://example.org/\x1b\\Test fans\x1b]8;;\x1b\\");
    assert_eq!(labels(&read(&linked)), ["Now · Test vents"]);
    let single = "> Check it\n⣽ 0/1 step · Working...\n  └ ● Test roof";
    assert_eq!(labels(&read(single)), ["Now · Test roof"]);
}

#[test]
fn only_the_description_visible_before_a_tool_becomes_a_label() {
    for timing in [
        "○ Thought for 7s",
        "○ Thought for 7s ()",
        "○ Thought for 7s (ctrl+o to expand)",
        "▸ Thought for 2s, 100 tokens",
        "○ Thought for 7s (Example)\n  Some text.",
        "○ Thought for later (Example)",
        "  ○ Thought for 7s (Example)",
        "○ Thought for 7s (\x1b]8;;https://example.org/\x1b\\Example\x1b]8;;\x1b\\)",
    ] {
        let doc = read(&format!("> Check it\n\n{timing}\n● Ran (ls)"));
        assert_eq!(labels(&doc), NO_LABELS, "{timing}: {doc:?}");
    }
    let recording = TerminalLines::from_raw_lines(0, include_str!("fixtures/agy-running-task.txt").lines());
    let doc = build(AgentKind::Agy, &recording, None);
    assert!(
        labels(&doc)
            .iter()
            .any(|label| label.starts_with("Command execution timeout") && label.ends_with(" · 6.2s"))
    );
}

#[test]
fn a_complete_logical_line_keeps_its_label_after_terminal_wrapping() {
    let mut input = screen(&format!("{WORK}\n{STEPS}"));
    for row in &mut input.lines {
        if row.text.starts_with("○ Thought for ") || row.text.starts_with("… ") || row.text.contains("● Test the vents")
        {
            row.mark_soft_wrapped();
        }
    }
    let doc = build(AgentKind::Agy, &input, None);
    assert_eq!(doc, read(&format!("{WORK}\n{STEPS}")));
    let incomplete = WORK.replace("next test)", "next test");
    let doc = read(&incomplete);
    assert_eq!(labels(&doc), ["56 more actions (44 reads, 12 commands: 1 failed)"]);
}

#[test]
fn a_long_session_keeps_each_label_once_across_page_edges_and_redraws() {
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Agy);
    let history = format!("{WORK}\n\n  Ready.\n\n").repeat(8);
    let mut previous = None;
    for status in [
        STEPS.to_owned(),
        STEPS.replace("Test the vents", "Inspect the valves"),
        String::new(),
    ] {
        let input = screen(&format!("{history}{WORK}\n{status}"));
        let doc = build(AgentKind::Agy, &input, previous.as_ref());
        assert_eq!(builder.build(&input), &doc);
        assert_eq!(labels(&doc).len(), 18 + usize::from(!status.is_empty()));
        for size in [4, 9, 17, 40] {
            let paged = build_paged_history(AgentKind::Agy, &input, size);
            assert_eq!(paged.blocks, doc.blocks, "page size {size}");
            assert_eq!(paged.status, doc.status);
        }
        previous = Some(doc);
    }
}

#[test]
fn the_marks_do_not_create_these_labels_for_other_agents() {
    let input = screen(&format!("{WORK}\n{STEPS}"));
    for kind in [AgentKind::Claude, AgentKind::Codex, AgentKind::Grok, AgentKind::Pi] {
        let doc = build(kind, &input, None);
        assert_eq!(doc.validate(), Ok(()));
        assert_eq!(labels(&doc), NO_LABELS, "{kind:?}");
    }
}
