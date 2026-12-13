//! A stop before the first reply keeps the prompt and adds no tool (CONV-116).

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{
    AgentKind, BlockBody, derive_why_summary, extract_interrupt_marker, sanitize_outline_row_text,
};

fn fixture() -> TerminalLines {
    let rows = include_str!("fixtures/program-notices/claude-prompt-interrupt.txt");
    TerminalLines::from_raw_lines(40, rows.lines().map(|line| line.replace("\\x1b", "\x1b")))
}

#[test]
fn a_stop_below_the_request_adds_no_tool() {
    let input = fixture();
    let doc = build(AgentKind::Claude, &input, None);
    assert_eq!(doc.blocks.len(), 1);
    let BlockBody::Person(nodes) = &doc.blocks[0].body else {
        panic!("expected the submitted request");
    };
    assert_eq!(sanitize_outline_row_text(nodes), "Check the harbor.");
    let why = derive_why_summary(&doc, false);
    assert_eq!(why.asks.len(), 1);
    assert_eq!(why.asks[0].text, "Check the harbor.");
}

#[test]
fn the_stop_hook_supplies_its_own_line_id() {
    let input = fixture();
    let marker = extract_interrupt_marker(AgentKind::Claude, &input);
    assert_eq!(marker.map(|m| m.line_id), Some(41));
    assert_eq!(extract_interrupt_marker(AgentKind::Agy, &input), None);
}

#[test]
fn the_fixture_requires_both_styles_and_the_exact_stop_notice() {
    use horizon_conversation::reader::TerminalLine;
    let original = fixture();
    let echo = &original.lines[0];
    let hook = &original.lines[1];
    let substitutions = [
        (0, echo.text.clone()),
        (0, echo.raw().replace("Check the harbor.", "/rename Harbor")),
        (1, hook.text.clone()),
        (1, hook.raw().replace('\u{a0}', " ")),
        (1, hook.raw().replace("Claude", "Pilot")),
        (1, hook.raw().replace("instead?", "instead? Details")),
        (1, hook.raw().replace("Interrupted", "\x1b[3mInterrupted")),
        (1, hook.raw().replace("instead?", "\x1b[39minstead?")),
        (
            1,
            hook.raw()
                .replace("Interrupted", "\x1b]8;;https://example.org\x07Interrupted\x1b]8;;\x07"),
        ),
    ];
    for (row, changed) in substitutions {
        let mut sample = fixture();
        sample.lines[row] = TerminalLine::from_raw(&changed);
        assert!(extract_interrupt_marker(AgentKind::Claude, &sample).is_none());
        if row == 1 {
            let blocks = build(AgentKind::Claude, &sample, None).blocks;
            assert!(blocks.iter().any(|b| matches!(b.body, BlockBody::ToolRun(_))));
        }
    }
}

#[test]
fn a_wrapped_request_stops_once_across_updates() {
    use horizon_conversation::document::{IncrementalDocumentBuilder, build_paged_document};
    use horizon_conversation::reader::TerminalLine;
    let mut sample = fixture();
    let wrap = TerminalLine::from_raw("\x1b[48;2;55;55;55m  before sunset\x1b[0m");
    sample.lines.insert(1, wrap);
    let stopped = build(AgentKind::Claude, &sample, None);
    assert_eq!(stopped.blocks.len(), 1);
    let question = derive_why_summary(&stopped, false);
    assert!(question.asks[0].text.ends_with("before sunset"));

    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Claude);
    assert_eq!(builder.build(&sample).blocks, stopped.blocks);
    assert_eq!(
        extract_interrupt_marker(AgentKind::Claude, &sample).map(|m| m.line_id),
        Some(42)
    );
    let next = TerminalLine::from_raw(&sample.lines[0].raw().replace("Check the harbor.", "And the bay?"));
    sample.lines.insert(4, next);
    assert!(extract_interrupt_marker(AgentKind::Claude, &sample).is_none());
    let latest = build(AgentKind::Claude, &sample, None);
    assert_eq!(latest.blocks.len(), 2);
    assert_eq!(latest.blocks[0], stopped.blocks[0]);
    assert_eq!(builder.build(&sample).blocks, latest.blocks);
    assert_eq!(
        build_paged_document(AgentKind::Claude, &sample, 1).to_document().blocks,
        latest.blocks
    );
}

#[test]
fn an_intervening_row_keeps_the_hook_outside_the_prompt() {
    use horizon_conversation::reader::TerminalLine;
    for row in ["", "  plain text", "\x1b[48;2;80;80;80m  another band\x1b[0m"] {
        let mut sample = fixture();
        sample.lines.insert(1, TerminalLine::from_raw(row));
        assert!(extract_interrupt_marker(AgentKind::Claude, &sample).is_none());
    }
    let mut tool = fixture();
    tool.lines.insert(1, TerminalLine::from_raw("● Read(harbor.txt)"));
    let doc = build(AgentKind::Claude, &tool, None);
    assert!(matches!(&doc.blocks[1].body, BlockBody::ToolRun(calls) if calls[0].name == "Read"));
    assert_eq!(
        extract_interrupt_marker(AgentKind::Claude, &tool).map(|m| m.kind),
        Some(horizon_conversation::InterruptMarkerKind::ToolInterrupted)
    );

    let mut example = fixture();
    example.lines.insert(0, TerminalLine::from_raw("● ~~~text"));
    assert!(extract_interrupt_marker(AgentKind::Claude, &example).is_none());
}

#[test]
fn incomplete_style_runs_prove_neither_the_prompt_nor_a_continuation() {
    use horizon_conversation::reader::{ReaderLimits, TerminalLine};
    let colors = "\x1b[31ma\x1b[32mb".repeat(ReaderLimits::MAX_RUNS_PER_LINE / 2);
    let text = format!("{colors}\x1b[49moutside");
    for index in 0..=1 {
        let mut sample = fixture();
        if index == 0 {
            sample.lines[0] = TerminalLine::from_raw(&sample.lines[0].raw().replace("Check the harbor.", &text));
        } else {
            let continuation = format!("\x1b[48;2;55;55;55m  {text}\x1b[0m");
            sample.lines.insert(index, TerminalLine::from_raw(&continuation));
        }
        let row = &sample.lines[index];
        assert!(row.runs.last().is_some_and(|run| run.end < row.text.len()));
        assert!(extract_interrupt_marker(AgentKind::Claude, &sample).is_none());
        let doc = build(AgentKind::Claude, &sample, None);
        assert!(doc.blocks.iter().any(|b| matches!(b.body, BlockBody::ToolRun(_))));
    }
}
