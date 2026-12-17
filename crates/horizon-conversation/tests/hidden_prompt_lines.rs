//! A submitted message can include a count between two visible excerpts.

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, IncrementalDocumentBuilder, Node, build_paged_history};

fn submitted_text(middle: &str) -> String {
    let rows = [
        "\x1b[0;38;5;246;48;5;237m❯ \x1b[0;38;5;231;48;5;237mFirst.\x1b[0m",
        middle,
        "\x1b[0;38;5;231;48;5;237m  Last.\x1b[0m",
        "",
        "⏺ Done.",
    ];
    let kind = AgentKind::Claude;
    let mut live = IncrementalDocumentBuilder::new(kind);
    let mut previous = None;
    for end in 1..=rows.len() {
        let input = TerminalLines::from_raw_lines(103, &rows[..end]);
        let full = build(kind, &input, previous.as_ref());
        assert_eq!(live.build(&input), &full);
        assert_eq!(full.validate(), Ok(()));
        assert!(full.permission_prompt.is_none());
        previous = Some(full);
    }
    let full = previous.expect("message");
    let history = build_paged_history(kind, &TerminalLines::from_raw_lines(103, rows), 2);
    assert_eq!(history.blocks, full.blocks);
    assert_eq!(full.blocks.len(), 2);
    let BlockBody::Person(nodes) = &full.blocks[0].body else {
        panic!("submitted message");
    };
    nodes
        .iter()
        .map(|node| {
            let Node::Paragraph(runs) = node else {
                panic!("expected plain text");
            };
            runs.iter().map(|run| run.text.as_str()).collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn keep_the_hidden_line_count_between_the_visible_excerpts() {
    for label in ["(20 lines hidden)", "(1 line hidden)"] {
        let rule = format!("──────── {label} ────────");
        let row = format!("\x1b[0;38;5;231;48;5;237m  {rule}\x1b[0m");
        assert_eq!(submitted_text(&row), format!("First.\n{rule}\nLast."));
    }
}

#[test]
fn ordinary_rules_still_disappear() {
    for row in [
        "\x1b[0;38;5;231;48;5;237m  ────────────────────\x1b[0m",
        "\x1b[0;38;5;231;48;5;237m  ──────── compacted ────────\x1b[0m",
        "\x1b[0;38;5;231;48;5;237m  ──────── (0 lines hidden) ────────\x1b[0m",
        "  ──────── (20 lines hidden) ────────",
        "\x1b[0;38;5;231;48;5;237m  ──────── (some lines hidden) ────────\x1b[0m",
    ] {
        assert_eq!(submitted_text(row), "First.\nLast.");
    }
}

#[test]
fn the_same_rule_does_not_create_a_message_inside_a_reply() {
    let rows = [
        "❯ Read.",
        "",
        "⏺ First.",
        "\x1b[0;38;5;231;48;5;237m  ──────── (20 lines hidden) ────────\x1b[0m",
        "  Last.",
    ];
    let kind = AgentKind::Claude;
    let without_rule = [rows[0], rows[1], rows[2], rows[4]];
    let full = build(kind, &TerminalLines::from_raw_lines(103, rows), None);
    let reference = build(kind, &TerminalLines::from_raw_lines(103, without_rule), None);
    assert_eq!(full.blocks, reference.blocks);
}
