//! Code blocks of Claude Code, which colors only a part of its code (CONV-151).
//!
//! The fixtures are replies of Claude Code 2.1.355 to synthetic requests.

use horizon_conversation::document::{IncrementalDocumentBuilder, build, build_paged_document};
use horizon_conversation::model::{AgentKind, BlockBody, ConversationDocument, Inline, Node};
use horizon_conversation::reader::TerminalLines;

const BLOCKS: &str = include_str!("fixtures/claude-2-1-355-code-blocks.txt");
const TOUCHING: &str = include_str!("fixtures/claude-2-1-355-code-touching.txt");
const ON_MARKER_ROW: &str = include_str!("fixtures/claude-2-1-355-code-on-marker-row.txt");

/// The reply between its request and the input field of the program.
fn screen<'a>(reply: &[&'a str]) -> Vec<&'a str> {
    let request = "\x1b[0;38;2;168;168;168;48;2;50;50;50m❯ \x1b[0;38;2;255;255;255;48;2;50;50;50mShow the code\x1b[0m";
    let rule = "\x1b[0;38;2;136;136;136m────────────────────────────────────────────────────────────────────────────────\x1b[0m";
    let field = [
        "",
        rule,
        "❯\u{a0}\x1b[0;7m \x1b[0m",
        rule,
        "  \x1b[0;38;2;168;168;168m⏸ manual mode on · ? for shortcuts\x1b[0m",
    ];
    [request, ""]
        .into_iter()
        .chain(reply.iter().copied())
        .chain(field)
        .collect()
}

fn rows(reply: &str) -> Vec<&str> {
    screen(&reply.lines().collect::<Vec<_>>())
}

fn document(rows: &[&str]) -> ConversationDocument {
    build(AgentKind::Claude, &TerminalLines::from_raw_lines(1, rows), None)
}

fn joined(spans: &[Inline]) -> String {
    spans.iter().map(|span| span.text.as_str()).collect()
}

/// One entry for each block of the reply, `code:` or `text:` and its text.
fn outline(document: &ConversationDocument) -> Vec<String> {
    let replies = document.blocks.iter().filter_map(|block| match &block.body {
        BlockBody::Agent(nodes) => Some(nodes),
        _ => None,
    });
    let mut entries = Vec::new();
    for nodes in replies {
        push_entries(nodes, &mut entries);
    }
    entries
}

fn push_entries(nodes: &[Node], entries: &mut Vec<String>) {
    for node in nodes {
        match node {
            Node::Code { text, .. } => entries.push(format!("code:{text}")),
            Node::Paragraph(spans) => entries.push(format!("text:{}", joined(spans))),
            Node::Heading { text, .. } => entries.push(format!("text:{}", joined(text))),
            Node::List { items, .. } => {
                for item in items {
                    push_entries(&item.nodes, entries);
                }
            }
            Node::Quote(_) => entries.push("quote".to_owned()),
            Node::Table { .. } => entries.push("table".to_owned()),
            Node::Embed(_) => entries.push("embed".to_owned()),
        }
    }
}

/// The text of a row without its colors.
fn plain(row: &str) -> String {
    let mut text = String::new();
    let mut parts = row.split("\x1b[");
    text.push_str(parts.next().unwrap_or_default());
    for part in parts {
        text.push_str(part.split_once('m').map_or("", |(_, rest)| rest));
    }
    text
}

/// Each case of the fixture is one sentence and one code block.
fn expected_blocks(reply: &str) -> Vec<String> {
    let mut entries: Vec<String> = Vec::new();
    for row in reply.lines().map(plain) {
        let text = row.get(2..).unwrap_or_default();
        if let Some(case) = row.trim_start_matches(['●', ' ']).strip_prefix("Case ") {
            entries.push(format!("text:Case {case}"));
            entries.push("code:".to_owned());
        } else if let Some(code) = entries.last_mut() {
            code.push_str(text);
            code.push('\n');
        }
    }
    entries
        .iter()
        .map(|entry| entry.trim_end().replacen("code:\n", "code:", 1))
        .collect()
}

#[test]
fn a_partly_colored_block_is_one_code_block_with_its_indentation() {
    let expected = expected_blocks(BLOCKS);
    assert_eq!(expected.len(), 80);
    assert_eq!(outline(&document(&rows(BLOCKS))), expected);
}

#[test]
fn text_that_touches_a_code_block_stays_text() {
    let found = outline(&document(&rows(TOUCHING)));
    let first = [
        "text:The first step is short and easy to follow:",
        "code:if bed.dry {\n    bed.water();\n}",
        "text:The next line touches the block above, bold and code and a link (https://example.org/a).",
        "text:Rake the soil with the tool from the shed:",
        "code:if dry {\n    rake();\n}\nrest();",
        "text:Sow the seeds:",
        "code:cd garden\nnpm install",
        "text:Then rest for a while.",
        "text:Water it",
        "code:if dry:\n    water",
        "text:Done",
        "quote",
        "text:A soft line break stays here with code and ends",
    ];
    assert!(found.len() > first.len(), "{found:#?}");
    assert_eq!(found[..first.len()], first);
    let code = found.iter().filter(|entry| entry.starts_with("code:")).count();
    assert_eq!(code, 6, "{found:#?}");
    assert!(found.last().is_some_and(|entry| entry.starts_with("code:let water = ")));
}

#[test]
fn a_block_on_the_marker_row_keeps_its_rows_and_ends_at_the_text() {
    assert_eq!(
        outline(&document(&rows(ON_MARKER_ROW))),
        ["code:if dry {\n    water();\n}\nrest();", "text:Done now."]
    );
}

#[test]
fn colored_sentences_and_lists_are_not_code() {
    let reply = "\x1b[0;38;2;255;255;255m●\x1b[0m The colors of the theme mark names in the text:\n\
        \n  \
        The tool \x1b[0;38;5;12mrake\x1b[0m cleans the soil and \x1b[0;38;5;3mhose\x1b[0m waters it.\n  \
        Then look at \x1b[0;38;5;12mbeds\x1b[0m again.\n\
        \n  \
        - \x1b[0;38;5;12mrake\x1b[0m\n  \
        - \x1b[0;38;5;12mhose\x1b[0m";
    let found = outline(&document(&rows(reply)));
    assert!(found.iter().all(|entry| entry.starts_with("text:")), "{found:#?}");
}

#[test]
fn pages_and_streamed_steps_agree_with_the_full_document() {
    for reply in [BLOCKS, TOUCHING, ON_MARKER_ROW] {
        let reply: Vec<&str> = reply.lines().collect();
        let mut incremental = IncrementalDocumentBuilder::new(AgentKind::Claude);
        for end in 1..=reply.len() {
            let input = TerminalLines::from_raw_lines(1, screen(&reply[..end]));
            let full = build(AgentKind::Claude, &input, None);
            assert_eq!(incremental.build(&input).blocks, full.blocks, "row {end}");
            let paged = build_paged_document(AgentKind::Claude, &input, 4).to_document();
            assert_eq!(paged.blocks, full.blocks, "row {end}");
        }
    }
}
