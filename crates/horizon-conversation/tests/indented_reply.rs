//! A single foreground color can serve both prose and a preformatted example.

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, IncrementalDocumentBuilder, Node, build_paged_history};

fn reply(kind: AgentKind, body: &[&str]) -> Vec<Node> {
    let (person, agent) = if kind == AgentKind::Claude {
        ("❯ Read.", "● ")
    } else {
        ("› Read.", "• ")
    };
    let first = format!("{agent}\x1b[32mHere is an example of normal prose.\x1b[0m");
    let mut rows = vec![person, "", &first, ""];
    rows.extend_from_slice(body);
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
    let input = TerminalLines::from_raw_lines(103, &rows);
    assert_eq!(build_paged_history(kind, &input, 2).blocks, full.blocks);
    let BlockBody::Agent(nodes) = &full.blocks[1].body else {
        panic!("missing reply");
    };
    nodes.clone()
}

#[test]
fn keep_the_relative_indent_of_a_one_color_example() {
    for kind in [AgentKind::Claude, AgentKind::Codex] {
        let nodes = reply(
            kind,
            &[
                "  \x1b[32mA poem:\x1b[0m",
                "    \x1b[32mThe water in the harbor.\x1b[0m",
                "      \x1b[32mThe tide begins to turn.\x1b[0m",
                "    \x1b[32mThe water in the bay.\x1b[0m",
                "  \x1b[32mDone.\x1b[0m",
            ],
        );
        let [Node::Paragraph(_), Node::Code { text, .. }, Node::Paragraph(_)] = nodes.as_slice() else {
            panic!("expected a separate example: {nodes:?}");
        };
        assert_eq!(
            text,
            "A poem:\n  The water in the harbor.\n    The tide begins to turn.\n  The water in the bay."
        );
    }
}

#[test]
fn the_color_alone_is_not_evidence_of_a_preformatted_block() {
    for kind in [AgentKind::Claude, AgentKind::Codex] {
        for rows in [
            [
                "  \x1b[32mA poem:\x1b[0m",
                "  \x1b[32mA line at the same column.\x1b[0m",
                "  \x1b[32mThe last line.\x1b[0m",
            ],
            [
                "  \x1b[32mA poem:\x1b[0m",
                "    \x1b[32m- North\x1b[0m",
                "    \x1b[32m- South\x1b[0m",
            ],
            [
                "  \x1b[32mA poem:\x1b[0m",
                "    \x1b[32mSee http://demo-hub:8846/#plan\x1b[0m",
                "    \x1b[32mThe last line.\x1b[0m",
            ],
            [
                "  \x1b[32mA poem:\x1b[0m",
                "    \x1b[32mA single indented line.\x1b[0m",
                "  \x1b[32mThe last line.\x1b[0m",
            ],
        ] {
            let nodes = reply(kind, &rows);
            assert!(!nodes.iter().any(|node| matches!(node, Node::Code { .. })), "{nodes:?}");
        }
    }
}

#[test]
fn an_explicit_link_stays_clickable_inside_indented_prose() {
    for kind in [AgentKind::Claude, AgentKind::Codex] {
        let nodes = reply(
            kind,
            &[
                "  \x1b[32mA poem:\x1b[0m",
                "    \x1b[32m\x1b]8;;https://example.invalid/harbor\x07Harbor\x1b]8;;\x07\x1b[0m",
                "    \x1b[32mThe tide begins to turn.\x1b[0m",
            ],
        );
        assert!(nodes.iter().any(|node| matches!(
            node,
            Node::Paragraph(runs) if runs.iter().any(|run| run.link.as_deref() == Some("https://example.invalid/harbor"))
        )));
    }
}
