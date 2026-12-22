//! Codex can end a row inside a path or a word with hyphens (CONV-155).
//!
//! The fixtures are one reply of Codex 0.179.0 to a synthetic request, in 70
//! and in 90 columns.

use horizon_conversation::document::{IncrementalDocumentBuilder, build, build_paged_history};
use horizon_conversation::model::{AgentKind, BlockBody, ConversationDocument, Inline, Node};
use horizon_conversation::reader::TerminalLines;

const NARROW: &str = include_str!("fixtures/codex-0-179-0-split-words-70.txt");
const WIDE: &str = include_str!("fixtures/codex-0-179-0-split-words-90.txt");
const SUMMER: &str = "/work/garden/north-side/tools/beds/water-plan/summer.ts";
const WINTER: &str = "/work/garden/south-side/tools/beds/rest-plan/winter.ts";

fn read(kind: AgentKind, rows: &[&str]) -> ConversationDocument {
    build(kind, &TerminalLines::from_raw_lines(1, rows.to_vec()), None)
}

fn inline(text: &[Inline]) -> String {
    text.iter().map(|part| part.text.as_str()).collect()
}

/// The text of each paragraph, list item and table cell.
fn texts(nodes: &[Node], out: &mut Vec<String>) {
    for node in nodes {
        match node {
            Node::Paragraph(text) => out.push(inline(text)),
            Node::List { items, .. } => items.iter().for_each(|item| texts(&item.nodes, out)),
            Node::Table { head, rows } => out.extend(head.iter().chain(rows.iter().flatten()).map(|cell| inline(cell))),
            other => out.push(format!("{other:?}")),
        }
    }
}

fn blocks(document: &ConversationDocument) -> Vec<String> {
    let mut out = Vec::new();
    for block in &document.blocks {
        match &block.body {
            BlockBody::Person(nodes) | BlockBody::Agent(nodes) => texts(nodes, &mut out),
            _ => {}
        }
    }
    out
}

#[test]
fn a_path_and_a_word_with_hyphens_have_no_space_at_the_row_end() {
    let expected = [
        format!("Show {SUMMER} and the well-kept, hand-made, slow-growing, half-shaded beds in it [paths]"),
        format!(
            "The north bed reads its water plan from {SUMMER} before the pump starts. The plan is in the summer file \
             ({SUMMER}:42) and it holds a well-kept, hand-made, slow-growing, frost-resistant, half-shaded, \
             south-facing bed for the year."
        ),
        format!(
            "Open {WINTER} and then /work/garden/south-side/tools/beds/rest-plan/ for the files that the shed needs."
        ),
        "Rake the pre-sown, half-dry, stone-free, well-watered, wind-sheltered, south-facing beds in tools/ then \
         rest and sow."
            .to_owned(),
        "Bed".to_owned(),
        "File".to_owned(),
        "Kind".to_owned(),
        "North".to_owned(),
        SUMMER.to_owned(),
        "a well-kept, hand-made, slow-growing, frost-resistant bed".to_owned(),
        "South".to_owned(),
        WINTER.to_owned(),
        "a half-shaded, south-facing bed that rests".to_owned(),
        "That is all.".to_owned(),
    ];
    for screen in [NARROW, WIDE] {
        let rows: Vec<&str> = screen.lines().collect();
        assert_eq!(blocks(&read(AgentKind::Codex, &rows)), expected);
    }
}

/// The two rows of a reply below one row that proves the width.
fn reply(first: &str, second: &str) -> String {
    let rows = [
        "\x1b[1;2m› \x1b[0mShow the plan",
        "",
        "\x1b[0;2m• \x1b[0mThe pump waters each bed in the morning and the hose rests in the shed",
        "",
        first,
        second,
    ];
    let kind = AgentKind::Codex;
    blocks(&read(kind, &rows)).pop().unwrap_or_default()
}

#[test]
fn a_folder_name_before_plain_text_keeps_its_space() {
    let path = "\x1b[0;38;2;166;227;161m";
    assert_eq!(
        reply(
            &format!("  All of the files that the north bed needs now are in {path}garden/beds/\x1b[0m"),
            "  folders of the shed.",
        ),
        "All of the files that the north bed needs now are in garden/beds/ folders of the shed."
    );
    assert_eq!(
        reply(
            &format!("  All of the files that the north bed needs now are in {path}garden/beds/\x1b[0m"),
            &format!("  {path}north.rs\x1b[0m of the shed."),
        ),
        "All of the files that the north bed needs now are in garden/beds/north.rs of the shed."
    );
}

#[test]
fn a_dash_between_words_keeps_its_spaces() {
    assert_eq!(
        reply(
            "  The north bed gets water in the morning and also in the evening -",
            "  then the hose rests.",
        ),
        "The north bed gets water in the morning and also in the evening - then the hose rests."
    );
}

#[test]
fn a_range_of_numbers_has_no_space_and_a_number_after_a_slash_keeps_it() {
    assert_eq!(
        reply(
            "  The water plan for the north bed is now in the rows of the file 120-",
            "  135 and the hose rests.",
        ),
        "The water plan for the north bed is now in the rows of the file 120-135 and the hose rests."
    );
    assert_eq!(
        reply(
            "  The number of files that the north bed needs now in garden/beds/",
            "  12 and not more.",
        ),
        "The number of files that the north bed needs now in garden/beds/ 12 and not more."
    );
}

#[test]
fn a_prompt_has_no_space_inside_a_path() {
    let rows = [
        "\x1b[1;2m› \x1b[0mRead the water plan of the north bed in the folder /work/garden/",
        "  north-side/tools and rake.",
        "",
        "\x1b[0;2m• \x1b[0mDone.",
    ];
    assert_eq!(
        blocks(&read(AgentKind::Codex, &rows))[0],
        "Read the water plan of the north bed in the folder /work/garden/north-side/tools and rake."
    );
}

/// Claude Code ends a row only at a space.
#[test]
fn a_row_of_claude_that_ends_with_a_slash_keeps_the_space() {
    let rows = [
        "❯ Show the plan",
        "",
        "⏺ All of the files that the north bed needs now are in garden/beds/",
        "  folders of the shed.",
    ];
    assert_eq!(
        blocks(&read(AgentKind::Claude, &rows)).pop().unwrap_or_default(),
        "All of the files that the north bed needs now are in garden/beds/ folders of the shed."
    );
}

#[test]
fn pages_and_streamed_steps_agree_with_the_full_document() {
    for screen in [NARROW, WIDE] {
        let rows: Vec<&str> = screen.lines().collect();
        let mut live = IncrementalDocumentBuilder::new(AgentKind::Codex);
        let mut previous = None;
        for end in 1..=rows.len() {
            let input = TerminalLines::from_raw_lines(40, &rows[..end]);
            let full = build(AgentKind::Codex, &input, previous.as_ref());
            assert_eq!(live.build(&input), &full, "step {end}");
            for page in [2, 5, 9] {
                let paged = build_paged_history(AgentKind::Codex, &input, page);
                assert_eq!(paged.blocks, full.blocks, "step {end}, page {page}");
            }
            previous = Some(full);
        }
    }
}
