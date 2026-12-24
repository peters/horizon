//! A message of the person keeps the indentation of its rows (CV-236).

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, IncrementalDocumentBuilder, Node, build_paged_history};

const WIDTH: usize = 40;

/// Draw a sent message as the agent does, with a short reply below it.
fn screen(kind: AgentKind, message: &[&str]) -> Vec<String> {
    let mark = match kind {
        AgentKind::Codex => "› ",
        AgentKind::Agy => "> ",
        _ => "❯ ",
    };
    let mut rows: Vec<String> = message
        .iter()
        .enumerate()
        .map(|(n, text)| {
            let margin = if n == 0 { mark } else { "  " };
            if kind == AgentKind::Claude {
                format!("\x1b[0;38;5;246;48;5;237m{margin}\x1b[0;38;5;231;48;5;237m{text:<WIDTH$}\x1b[0m")
            } else {
                format!("{margin}{text}")
            }
        })
        .collect();
    let reply = if kind == AgentKind::Codex {
        "• Done."
    } else {
        "⏺ Done."
    };
    rows.extend([
        String::new(),
        if kind == AgentKind::Agy { "  Done." } else { reply }.to_owned(),
    ]);
    rows
}

/// The text of the message. Each length must give the same document in one
/// step, in many steps and in pages.
fn message_text(kind: AgentKind, rows: &[String]) -> String {
    let mut live = IncrementalDocumentBuilder::new(kind);
    let mut previous = None;
    for end in 1..=rows.len() {
        let input = TerminalLines::from_raw_lines(103, &rows[..end]);
        let full = build(kind, &input, previous.as_ref());
        assert_eq!(live.build(&input), &full, "{kind:?} step {end}");
        assert_eq!(full.validate(), Ok(()));
        previous = Some(full);
    }
    let full = previous.expect("document");
    let input = TerminalLines::from_raw_lines(103, rows);
    assert_eq!(build_paged_history(kind, &input, 2).blocks, full.blocks);
    let BlockBody::Person(nodes) = &full.blocks[0].body else {
        panic!("expected a sent message: {:?}", full.blocks);
    };
    nodes
        .iter()
        .map(|node| {
            let Node::Paragraph(runs) = node else {
                panic!("expected plain text: {node:?}");
            };
            runs.iter().map(|run| run.text.as_str()).collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[test]
fn an_indented_row_keeps_ordinary_spaces_for_each_agent() {
    for kind in [AgentKind::Claude, AgentKind::Codex, AgentKind::Agy] {
        let rows = screen(kind, &["Fix this:", "def total(items):", "    return sum(items)"]);
        let text = message_text(kind, &rows);
        assert!(
            text.ends_with("def total(items):\n    return sum(items)"),
            "{kind:?}: {text:?}"
        );
    }
}

#[test]
fn a_fence_and_a_new_paragraph_keep_the_indentation() {
    let fenced = [
        "Fix this:",
        "```python",
        "def total(items):",
        "    return sum(items)",
        "```",
    ];
    let text = message_text(AgentKind::Claude, &screen(AgentKind::Claude, &fenced));
    assert!(text.contains("def total(items):\n    return sum(items)"), "{text:?}");

    for kind in [AgentKind::Claude, AgentKind::Codex] {
        let text = message_text(kind, &screen(kind, &["Fix this:", "", "    return sum(items)"]));
        assert_eq!(text, "Fix this:\n\n    return sum(items)", "{kind:?}");
    }
}

#[test]
fn an_indented_row_is_text_and_not_markdown() {
    let rows = screen(AgentKind::Claude, &["Keep:", "    # *one*", "      - two &amp; three"]);
    assert_eq!(
        message_text(AgentKind::Claude, &rows),
        "Keep:\n    # *one*\n      - two &amp; three"
    );
}

#[test]
fn a_wrapped_message_gets_no_spaces_at_the_join() {
    for kind in [AgentKind::Claude, AgentKind::Codex, AgentKind::Agy] {
        let rows = screen(
            kind,
            &[
                "Compare the low tide with the high tide",
                "in the harbor and list the three largest",
                "changes.",
            ],
        );
        assert_eq!(
            message_text(kind, &rows),
            "Compare the low tide with the high tide in the harbor and list the three largest changes.",
            "{kind:?}"
        );
    }
}
