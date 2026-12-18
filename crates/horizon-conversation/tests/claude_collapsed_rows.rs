//! A collapsed tool row of Claude Code is a tool call in each frame
//! (`CONV-146`).
//!
//! The rows are synthetic. They have the form that Claude Code shows while a
//! collapsed tool group works (`Calling <server>… (ctrl+o to expand)`) and the
//! cell styles of the program: a muted key hint and a muted marker glyph.

use horizon_conversation::document::{IncrementalDocumentBuilder, build, build_paged_document};
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, Block, BlockBody, Node};

const MUTED: &str = "\x1b[38;2;153;153;153m";
const PROMPT_BG: &str = "\x1b[48;2;55;55;55m";
const AGENT_DOT: &str = "\x1b[38;2;255;255;255m●\x1b[39m";
const TOOL_DOT: &str = "\x1b[38;2;78;186;101m●\x1b[39m";
const WORKING_DOT: &str = "\x1b[2m●\x1b[22m";
const STATUS: &str = "\x1b[38;2;215;119;87m✻\x1b[39m \x1b[38;2;215;119;87mStewing…\x1b[39m \x1b[38;2;153;153;153m(2m 58s · ↓ 2.8k tokens)\x1b[39m";
const BORDER: &str = "────────────────────────────────────────────────────────────────";
const HINT: &str = "(ctrl+o to expand)";

const WORKING_VERBS: &[&str] = &[
    "Analyzing",
    "Calling",
    "Checking",
    "Creating",
    "Deleting",
    "Editing",
    "Exploring",
    "Fetching",
    "Finding",
    "Listing",
    "Patching",
    "Reading",
    "Running",
    "Searching",
    "Updating",
    "Viewing",
    "Waiting",
    "Writing",
];

fn text_of(nodes: &[Node]) -> String {
    let mut out = String::new();
    for node in nodes {
        if let Node::Paragraph(inlines) | Node::Heading { text: inlines, .. } = node {
            for inline in inlines {
                out.push_str(&inline.text);
            }
            out.push_str(" / ");
        }
    }
    out.trim_end_matches(" / ").to_owned()
}

/// `P@<id>`, `A@<id>:<text>` and `T@<id>:<name> <argument>, ...` for each block.
fn summary(blocks: &[Block]) -> Vec<String> {
    blocks
        .iter()
        .map(|block| {
            let id = block.id.0;
            match &block.body {
                BlockBody::Person(_) => format!("P@{id}"),
                BlockBody::Agent(nodes) => format!("A@{id}:{}", text_of(nodes)),
                BlockBody::ToolRun(calls) => {
                    let calls: Vec<String> = calls
                        .iter()
                        .map(|call| format!("{} {}", call.name, call.argument))
                        .collect();
                    format!("T@{id}:{}", calls.join(", "))
                }
                BlockBody::Question(_) => format!("Q@{id}"),
                BlockBody::Divider(label) => format!("D@{id}:{label}"),
                BlockBody::QuestionsWaiting(count) => format!("W@{id}:{count}"),
            }
        })
        .collect()
}

/// `P`, `A` and `T<number of calls>` with the block id, without the text.
fn shape(blocks: &[Block]) -> Vec<String> {
    blocks
        .iter()
        .map(|block| {
            let id = block.id.0;
            match &block.body {
                BlockBody::Person(_) => format!("P@{id}"),
                BlockBody::Agent(_) => format!("A@{id}"),
                BlockBody::ToolRun(calls) => format!("T{}@{id}", calls.len()),
                BlockBody::Question(_) => format!("Q@{id}"),
                BlockBody::Divider(_) => format!("D@{id}"),
                BlockBody::QuestionsWaiting(count) => format!("W@{id}:{count}"),
            }
        })
        .collect()
}

fn terminal(lines: &[String]) -> TerminalLines {
    TerminalLines::from_raw_lines(0, lines.iter().map(String::as_str).collect::<Vec<_>>())
}

fn read(lines: &[String]) -> Vec<Block> {
    build(AgentKind::Claude, &terminal(lines), None).blocks
}

fn prompt(text: &str) -> String {
    format!("{MUTED}{PROMPT_BG}❯ \x1b[38;2;255;255;255m{text}\x1b[39m\x1b[49m")
}

fn reply(text: &str) -> String {
    format!("{AGENT_DOT} {text}")
}

/// The working row with the muted marker glyph and the muted key hint.
fn working_row(summary: &str) -> String {
    format!("{WORKING_DOT} {summary}… {MUTED}{HINT}\x1b[39m")
}

/// The working row in the blank frame of the blinking marker glyph.
fn working_row_blank_frame(summary: &str) -> String {
    format!("  {summary}… {MUTED}{HINT}\x1b[39m")
}

/// The completed row: two spaces and the complete row muted.
fn completed_row(summary: &str) -> String {
    format!("  \x1b[2m{summary} {HINT}\x1b[0m")
}

fn tail() -> Vec<String> {
    vec![
        String::new(),
        STATUS.to_owned(),
        String::new(),
        BORDER.to_owned(),
        "❯ ".to_owned(),
        BORDER.to_owned(),
    ]
}

/// A turn with a tool call, a reply paragraph and `row` as the last row.
fn screen_after_reply(row: &str) -> Vec<String> {
    let mut lines = vec![
        prompt("Check the harbour notes"),
        String::new(),
        format!("{TOOL_DOT} \x1b[1mBash\x1b[22m(ls notes)"),
        "  ⎿  tide.md".to_owned(),
        String::new(),
        reply("I will ask the documents next."),
        String::new(),
        row.to_owned(),
    ];
    lines.extend(tail());
    lines
}

/// A turn with a tool call and `row` directly after its result.
fn screen_after_tool(row: &str) -> Vec<String> {
    let mut lines = vec![
        prompt("Check the harbour notes"),
        String::new(),
        format!("{TOOL_DOT} \x1b[1mBash\x1b[22m(ls notes)"),
        "  ⎿  tide.md".to_owned(),
        String::new(),
        row.to_owned(),
    ];
    lines.extend(tail());
    lines
}

fn assert_all_builders_agree(lines: &[String]) {
    let input = terminal(lines);
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Claude);
    for end in 1..=input.lines.len() {
        let prefix = TerminalLines {
            base_line: 0,
            lines: input.lines[..end].to_vec(),
        };
        let full = build(AgentKind::Claude, &prefix, None);
        let incremental = builder.build(&prefix);
        assert_eq!(incremental.blocks, full.blocks, "incremental length {end}");
        for page_size in [1, 2, 4, 10] {
            let paged = build_paged_document(AgentKind::Claude, &prefix, page_size).to_document();
            assert_eq!(paged.blocks, full.blocks, "page size {page_size}, length {end}");
        }
    }
}

#[test]
fn working_row_after_a_reply_is_a_tool_call_in_each_frame() {
    let frames = [
        working_row("Calling Tide Docs"),
        working_row_blank_frame("Calling Tide Docs"),
        // Only the key hint is muted.
        format!("{AGENT_DOT} Calling Tide Docs… {MUTED}{HINT}\x1b[39m"),
        // Only the marker glyph is muted.
        format!("{WORKING_DOT} Calling Tide Docs… {HINT}"),
    ];
    for frame in &frames {
        let blocks = read(&screen_after_reply(frame));
        assert_eq!(
            summary(&blocks),
            [
                "P@0",
                "T@2:Bash ls notes",
                "A@5:I will ask the documents next.",
                "T@7:Calling Tide Docs…",
            ],
            "frame {frame:?}"
        );
    }
    let completed = read(&screen_after_reply(&completed_row("Called Tide Docs")));
    assert_eq!(
        shape(&completed),
        shape(&read(&screen_after_reply(&frames[0]))),
        "the completed row keeps the kind and the block id"
    );
    assert_eq!(
        summary(&completed).last().map(String::as_str),
        Some("T@7:Called Tide Docs")
    );
}

#[test]
fn working_row_after_a_tool_call_joins_that_tool_run_in_each_frame() {
    let completed = read(&screen_after_tool(&completed_row("Called Tide Docs")));
    assert_eq!(shape(&completed), ["P@0", "T2@2"]);
    for frame in [
        working_row("Calling Tide Docs"),
        working_row_blank_frame("Calling Tide Docs"),
    ] {
        let blocks = read(&screen_after_tool(&frame));
        assert_eq!(
            summary(&blocks),
            ["P@0", "T@2:Bash ls notes, Calling Tide Docs…"],
            "frame {frame:?}"
        );
        assert_eq!(shape(&blocks), shape(&completed), "frame {frame:?}");
    }
}

#[test]
fn working_row_with_a_result_hook_keeps_its_summary() {
    let mut lines = screen_after_reply(&working_row("Reading 2 files"));
    lines.insert(8, format!("  {MUTED}⎿  notes/tide.md\x1b[39m"));
    assert_eq!(
        summary(&read(&lines)),
        [
            "P@0",
            "T@2:Bash ls notes",
            "A@5:I will ask the documents next.",
            "T@7:Reading 2 files…",
        ]
    );
}

#[test]
fn each_working_verb_is_a_tool_call_with_and_without_the_glyph() {
    for verb in WORKING_VERBS {
        let text = format!("{verb} 2 tide tables");
        for frame in [working_row(&text), working_row_blank_frame(&text)] {
            for lines in [screen_after_reply(&frame), screen_after_tool(&frame)] {
                let blocks = read(&lines);
                let last = summary(&blocks).pop().unwrap_or_default();
                assert!(
                    last.starts_with('T') && last.ends_with(&format!("{verb} 2 tide tables…")),
                    "{verb}: {last}"
                );
                assert!(
                    blocks.iter().all(|block| match &block.body {
                        BlockBody::Agent(nodes) => !text_of(nodes).contains(verb),
                        _ => true,
                    }),
                    "{verb} is not reply text"
                );
            }
        }
    }
}

#[test]
fn reply_text_with_the_same_words_stays_reply_text() {
    // The marker glyph and the complete row have the prose color.
    let prose_color = reply(&format!("Calling Tide Docs… {HINT}"));
    // A row without cell styles gives no proof.
    let no_styles = format!("● Calling Tide Docs… {HINT}");
    // The key hint is muted but the row does not start with a tool verb.
    let other_head = format!("{AGENT_DOT} The row shows Calling Tide Docs… {MUTED}{HINT}\x1b[39m");
    // A muted hint in the middle of the row is not the program hint.
    let hint_in_the_middle = format!("{AGENT_DOT} Reading 2 files… {MUTED}{HINT}\x1b[39m is the row text");
    for row in [prose_color, no_styles, other_head, hint_in_the_middle] {
        let blocks = read(&screen_after_reply(&row));
        let shapes = shape(&blocks);
        assert_eq!(shapes, ["P@0", "T1@2", "A@5", "A@7"], "row {row:?}");
        let Some(BlockBody::Agent(nodes)) = blocks.last().map(|block| &block.body) else {
            panic!("the last block is a reply");
        };
        assert!(text_of(nodes).contains("… "), "row {row:?}: {}", text_of(nodes));
    }
}

#[test]
fn one_shot_incremental_and_paged_builds_agree() {
    for row in [
        working_row("Calling Tide Docs"),
        working_row_blank_frame("Calling Tide Docs"),
        completed_row("Called Tide Docs"),
    ] {
        assert_all_builders_agree(&screen_after_reply(&row));
        assert_all_builders_agree(&screen_after_tool(&row));
    }
}
