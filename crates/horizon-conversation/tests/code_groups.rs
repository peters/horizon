//! Code blocks of Claude Code, which colors only a part of its code (CONV-151).
//!
//! The fixtures are replies of Claude Code 2.1.355 to synthetic requests.

use horizon_conversation::document::{IncrementalDocumentBuilder, build, build_paged_document};
use horizon_conversation::model::{AgentKind, BlockBody, ConversationDocument, InlineStyle, Node};
use horizon_conversation::reader::TerminalLines;
use outline::outline;

mod outline;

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
fn a_code_row_with_only_a_bracket_stays_in_its_block() {
    let reply = [
        "\x1b[0;38;2;255;255;255m●\x1b[0m Use this button:",
        "",
        "  \x1b[0;38;5;8m<\x1b[0;38;5;12mbutton\x1b[0m",
        "    \x1b[0;38;5;6mtype\x1b[0m=\x1b[0;38;5;1m\"submit\"\x1b[0m",
        "  \x1b[0;38;5;8m>\x1b[0m",
        "    Save",
        "  \x1b[0;38;5;8m</\x1b[0;38;5;12mbutton\x1b[0;38;5;8m>\x1b[0m",
    ];
    assert_eq!(
        outline(&document(&screen(&reply))),
        [
            "text:Use this button:",
            "code:<button\n  type=\"submit\"\n>\n  Save\n</button>"
        ]
    );
}

#[test]
fn a_code_comment_with_a_rule_stays_in_its_block() {
    let reply = [
        "\x1b[0;38;2;255;255;255m●\x1b[0m Use this module:",
        "",
        "  \x1b[0;38;5;12mimport\x1b[0m garden",
        "  \x1b[0;38;5;2m# Helpers ────────────────────\x1b[0m",
        "  \x1b[0;38;5;12mdef\x1b[0m \x1b[0;38;5;3mwater\x1b[0m():",
        "      \x1b[0;38;5;12mpass\x1b[0m",
    ];
    assert_eq!(
        outline(&document(&screen(&reply))),
        [
            "text:Use this module:",
            "code:import garden\n# Helpers ────────────────────\ndef water():\n    pass"
        ]
    );
}

/// A known limit: Claude Code draws the same rows for one block with an empty row in its code.
#[test]
fn two_code_blocks_with_only_a_blank_row_between_them_are_one_block() {
    let define = "  \x1b[0;38;5;12mdef\x1b[0m \x1b[0;38;5;3mwater\x1b[0m():";
    let pass = "      \x1b[0;38;5;12mpass\x1b[0m";
    let water = "  \x1b[0;38;5;12mreturn\x1b[0m water()";
    let intro = "\x1b[0;38;2;255;255;255m●\x1b[0m Use these two parts:";
    assert_eq!(
        outline(&document(&screen(&[intro, "", define, pass, "", water]))),
        [
            "text:Use these two parts:",
            "code:def water():\n    pass\n\nreturn water()"
        ]
    );
    let sentence = "  The second part goes at the end of the file:";
    assert_eq!(
        outline(&document(&screen(&[intro, "", define, pass, "", sentence, "", water]))),
        [
            "text:Use these two parts:",
            "code:def water():\n    pass",
            "text:The second part goes at the end of the file:",
            "code:return water()"
        ]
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

#[test]
fn a_table_cell_keeps_inline_code_and_bold_text() {
    // The recorded table has inline code in its first cell and bold text in
    // its second cell.
    let document = document(&rows(TOUCHING));
    let cells: Vec<_> = document
        .blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::Agent(nodes) => Some(nodes),
            _ => None,
        })
        .flatten()
        .filter_map(|node| match node {
            Node::Table { rows, .. } => Some(rows),
            _ => None,
        })
        .flatten()
        .flatten()
        .flatten()
        .map(|span| (span.text.as_str(), span.style))
        .collect();
    assert_eq!(cells, [("x", InlineStyle::CODE), ("y", InlineStyle::BOLD)]);
}
