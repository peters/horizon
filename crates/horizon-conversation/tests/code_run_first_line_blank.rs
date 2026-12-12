//! A syntax-colored code run keeps a first line that has one colored keyword
//! and plain words when a blank line follows it (CONV-91).

use horizon_conversation::document::{IncrementalDocumentBuilder, build};
use horizon_conversation::model::{AgentKind, BlockBody, ConversationDocument, Node};
use horizon_conversation::reader::TerminalLines;

const KINDS: [(AgentKind, &str); 2] = [(AgentKind::Claude, "●"), (AgentKind::Codex, "•")];

fn person_line(kind: AgentKind, text: &str) -> String {
    match kind {
        AgentKind::Claude => format!("\x1b[0;38;5;246;48;5;237m❯ \x1b[0;38;5;231;48;5;237m{text}\x1b[0m"),
        _ => format!("\x1b[1;2m› \x1b[0m{text}"),
    }
}

fn reply(kind: AgentKind, marker: &str, body: &[&str]) -> Vec<String> {
    let mut lines = vec![
        person_line(kind, "Show the tide example."),
        String::new(),
        format!("\x1b[0;38;5;231m{marker}\x1b[0m The example computes one tide value from a time."),
        String::new(),
    ];
    lines.extend(body.iter().map(|line| (*line).to_owned()));
    lines
}

fn agent_nodes(doc: &ConversationDocument) -> Vec<Node> {
    doc.blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::Agent(nodes) => Some(nodes.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

fn code_texts(nodes: &[Node]) -> Vec<&str> {
    nodes
        .iter()
        .filter_map(|node| match node {
            Node::Code { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

const IMPORT_LINE: &str = "  \x1b[0;94mimport\x1b[0m math";
const DEF_LINE: &str = "  \x1b[0;94mdef\x1b[0m \x1b[0;33mtide\x1b[0m(t):";
const RETURN_LINE: &str = "      \x1b[0;94mreturn\x1b[0m math.\x1b[0;33msin\x1b[0m(t)";
const FULL_CODE: &str = "import math\n\ndef tide(t):\n    return math.sin(t)";

#[test]
fn single_keyword_first_line_before_a_blank_line_stays_in_the_code_card() {
    for (kind, marker) in KINDS {
        let lines = reply(
            kind,
            marker,
            &[
                IMPORT_LINE,
                "",
                DEF_LINE,
                RETURN_LINE,
                "",
                "  The function returns a value from -1 to 1 for each time.",
            ],
        );
        let doc = build(kind, &TerminalLines::from_raw_lines(1, &lines), None);
        let nodes = agent_nodes(&doc);
        assert_eq!(
            code_texts(&nodes),
            vec![FULL_CODE],
            "{kind:?}: the import line and the blank line belong to the one code card, got {nodes:?}"
        );
        assert!(
            matches!(nodes.last(), Some(Node::Paragraph(_))),
            "{kind:?}: the prose after the card stays a paragraph, got {nodes:?}"
        );
    }
}

#[test]
fn single_keyword_first_line_joins_the_card_at_each_streamed_step() {
    for (kind, marker) in KINDS {
        let lines = reply(kind, marker, &[IMPORT_LINE, "", DEF_LINE, RETURN_LINE]);
        let mut builder = IncrementalDocumentBuilder::new(kind);
        let head = lines.len() - 3;
        for end in head..=lines.len() {
            let doc = builder.build(&TerminalLines::from_raw_lines(1, &lines[..end]));
            let nodes = agent_nodes(&doc);
            let codes = code_texts(&nodes);
            if end >= lines.len() - 1 {
                assert_eq!(codes.len(), 1, "{kind:?} step {end}: one code card, got {nodes:?}");
                assert!(
                    codes[0].starts_with("import math\n\ndef tide(t):"),
                    "{kind:?} step {end}: the card starts with the import line, got {nodes:?}"
                );
            } else {
                assert!(
                    codes.is_empty(),
                    "{kind:?} step {end}: no card before the second code line"
                );
            }
        }
    }
}

#[test]
fn prose_row_with_an_inline_span_before_a_blank_line_stays_a_paragraph() {
    for (kind, marker) in KINDS {
        // Three uncolored words: prose with an inline span, not a code line.
        let sentence = reply(
            kind,
            marker,
            &[
                "  The \x1b[0;36mmath\x1b[0m module supplies it",
                "",
                DEF_LINE,
                RETURN_LINE,
            ],
        );
        let nodes = agent_nodes(&build(kind, &TerminalLines::from_raw_lines(1, &sentence), None));
        assert_eq!(
            code_texts(&nodes),
            vec!["def tide(t):\n    return math.sin(t)"],
            "{kind:?}: a prose row before the blank line stays outside the card, got {nodes:?}"
        );

        // A trailing sentence stop or colon marks prose.
        for prose in ["  Use \x1b[0;36mmath\x1b[0m.", "  Uses \x1b[0;36mmath\x1b[0m:"] {
            let lines = reply(kind, marker, &[prose, "", DEF_LINE, RETURN_LINE]);
            let nodes = agent_nodes(&build(kind, &TerminalLines::from_raw_lines(1, &lines), None));
            assert_eq!(
                code_texts(&nodes),
                vec!["def tide(t):\n    return math.sin(t)"],
                "{kind:?}: {prose:?} stays outside the card, got {nodes:?}"
            );
        }

        // No code-evidenced line after the blank line: no card at all.
        let lone = reply(
            kind,
            marker,
            &[IMPORT_LINE, "", "  That line loads the module for the next step."],
        );
        let nodes = agent_nodes(&build(kind, &TerminalLines::from_raw_lines(1, &lone), None));
        assert!(
            code_texts(&nodes).is_empty(),
            "{kind:?}: one keyword line with prose after the blank line stays prose, got {nodes:?}"
        );
    }
}
