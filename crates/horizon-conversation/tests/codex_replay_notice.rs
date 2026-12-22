//! The notice above a shortened Codex replay is a cut start (CONV-153).
//!
//! The rows have the style of Codex 0.179.0 after it opens a long session and
//! after a change of the terminal width.

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{
    AgentKind, BlockBody, ConversationDocument, IncrementalDocumentBuilder, build_paged_history,
};

const BAND: &str = "48;2;53;56;64;38;2;224;230;241";
const WIDTH: usize = 90;
const NOTICE: &str = "Earlier messages are available — press ctrl+t to view the full transcript";

fn band_row(text: &str) -> String {
    format!("\x1b[0;{BAND}m{text:WIDTH$}\x1b[0m")
}

fn dim(text: &str) -> String {
    format!("\x1b[2m{text}\x1b[0m")
}

fn owned(rows: &[&str]) -> Vec<String> {
    rows.iter().map(|row| (*row).to_owned()).collect()
}

fn banner() -> Vec<String> {
    vec![
        "\x1b[2m╭──────────────────────────────╮\x1b[0m".to_owned(),
        "\x1b[2m│ >_ \x1b[0;1mOpenAI Codex\x1b[0;2m (v0.179.0)   │\x1b[0m".to_owned(),
        "\x1b[2m╰──────────────────────────────╯\x1b[0m".to_owned(),
        String::new(),
        "  \x1b[1mTip:\x1b[0m Use the garden plan for complex work.".to_owned(),
        String::new(),
    ]
}

/// A later turn and the input box.
fn later_turn() -> Vec<String> {
    let mut rows = vec![String::new(), band_row("")];
    rows.push(format!(
        "\x1b[0;1;2;{BAND}m› \x1b[0;{BAND}m{:1$}\x1b[0m",
        "Water the tulips",
        WIDTH - 2
    ));
    rows.extend([
        band_row(""),
        String::new(),
        "\x1b[2m• \x1b[0mWatered.".to_owned(),
        String::new(),
        band_row(""),
        format!(
            "\x1b[0;1;{BAND}m›\x1b[22m \x1b[2m{:1$}\x1b[0m",
            "Ask Codex to do anything",
            WIDTH - 2
        ),
        band_row(""),
        "  GPT-6-Luna medium · /home/demo/garden".to_owned(),
    ]);
    rows
}

fn read(rows: &[String]) -> ConversationDocument {
    let input = TerminalLines::from_raw_lines(40, rows);
    let doc = build(AgentKind::Codex, &input, None);
    let paged = build_paged_history(AgentKind::Codex, &input, 16);
    assert_eq!(paged.blocks, doc.blocks, "pages");
    let mut reader = IncrementalDocumentBuilder::new(AgentKind::Codex);
    for len in 1..=rows.len() {
        let mut prefix = input.clone();
        prefix.lines.truncate(len);
        let step = reader.build(&prefix).blocks.clone();
        assert_eq!(step, build(AgentKind::Codex, &prefix, None).blocks, "length {len}");
    }
    doc
}

/// The kind and the text of each block before the later turn.
fn cut_blocks(above: &[String], notice: &[String], cut: &[String]) -> Vec<(&'static str, String)> {
    let doc = read(&[above, notice, cut, &later_turn()].concat());
    let mut blocks: Vec<_> = doc
        .blocks
        .iter()
        .map(|block| match &block.body {
            BlockBody::Person(body) => ("person", format!("{body:?}")),
            BlockBody::Agent(body) => ("agent", format!("{body:?}")),
            BlockBody::ToolRun(body) => ("tools", format!("{body:?}")),
            other => ("other", format!("{other:?}")),
        })
        .collect();
    let later = blocks.split_off(blocks.len().checked_sub(2).expect("the later turn"));
    assert!(
        later[0].0 == "person" && later[0].1.contains("Water the tulips"),
        "{later:?}"
    );
    assert!(later[1].0 == "agent" && later[1].1.contains("Watered."), "{later:?}");
    for (_, text) in blocks.iter().chain(&later) {
        assert!(
            !text.contains("Earlier messages") && !text.contains("transcript"),
            "{text}"
        );
        assert!(!text.contains("Ask Codex"), "{text}");
    }
    blocks
}

fn starts() -> [(Vec<String>, Vec<String>); 4] {
    let wrapped = NOTICE.replace("full transcript", "full\ntranscript");
    let narrow = NOTICE.replace("press ctrl+t to view", "press ^t to\nview");
    [
        (banner(), vec![dim(NOTICE)]),
        // A change of the width clears the banner.
        (Vec::new(), vec![dim(NOTICE)]),
        (banner(), wrapped.lines().map(dim).collect()),
        (vec![String::new()], narrow.lines().map(dim).collect()),
    ]
}

#[test]
fn a_prompt_cut_at_the_notice_stays_text_of_the_person() {
    for (above, notice) in starts() {
        for first in [vec![], vec![band_row("")]] {
            let mut cut = first;
            cut.extend([
                band_row("  - rake the leaves"),
                band_row("  - trim the hedge"),
                band_row(""),
                String::new(),
                "\x1b[2m• \x1b[0mRaked.".to_owned(),
            ]);
            let blocks = cut_blocks(&above, &notice, &cut);
            assert_eq!(blocks.len(), 2, "{blocks:?}");
            assert_eq!(blocks[0].0, "person");
            assert!(blocks[0].1.contains("rake the leaves") && blocks[0].1.contains("trim the hedge"));
            assert_eq!(blocks[1].0, "agent");
        }
    }
}

#[test]
fn a_reply_cut_at_the_notice_is_a_reply() {
    for (above, notice) in starts() {
        for lead in [vec![], vec![String::new()]] {
            let mut cut = lead;
            cut.extend(owned(&["  The tulips are red.", "", "  The roses are white."]));
            let blocks = cut_blocks(&above, &notice, &cut);
            assert_eq!(blocks.len(), 1, "{blocks:?}");
            assert_eq!(blocks[0].0, "agent");
            assert!(blocks[0].1.contains("The tulips are red."));
            assert!(blocks[0].1.contains("The roses are white."));
            assert!(!blocks[0].1.contains("Code"), "{blocks:?}");
        }
    }
}

#[test]
fn tool_output_cut_at_the_notice_is_not_a_reply() {
    for (above, notice) in starts() {
        let mut cut = vec![dim("  └ south gate"), String::new()];
        cut.push("\x1b[2m• \x1b[0mThe gate is open.".to_owned());
        let blocks = cut_blocks(&above, &notice, &cut);
        assert_eq!(blocks.len(), 1, "{blocks:?}");
        assert!(blocks[0].0 == "agent" && !blocks[0].1.contains("south gate"));

        let mut cut = vec![dim("  └ south gate"), String::new()];
        cut.push("\x1b[2m• \x1b[0;1mRan\x1b[0m measure-hedge".to_owned());
        cut.push(dim("  └ 12 meters"));
        let blocks = cut_blocks(&above, &notice, &cut);
        assert_eq!(blocks.len(), 1, "{blocks:?}");
        assert!(
            blocks[0].0 == "tools" && !blocks[0].1.contains("south gate"),
            "{blocks:?}"
        );
        assert!(blocks[0].1.contains("measure-hedge") && blocks[0].1.contains("12 meters"));
    }
}

#[test]
fn a_whole_cell_below_the_notice_is_complete() {
    for (above, notice) in starts() {
        let mut cut = vec!["\x1b[2m• \x1b[0;1mRan\x1b[0m measure-hedge".to_owned()];
        cut.push(dim("  └ 12 meters"));
        let blocks = cut_blocks(&above, &notice, &cut);
        assert_eq!(blocks.len(), 1, "{blocks:?}");
        assert!(blocks[0].0 == "tools" && blocks[0].1.contains("12 meters"));
    }
}

/// Text that only looks like the notice does not remove a row.
#[test]
fn a_quoted_notice_stays_in_its_block() {
    let mut rows = banner();
    rows.push(format!("\x1b[2m• \x1b[0m{NOTICE}"));
    rows.push(String::new());
    rows.push(format!("  {NOTICE}"));
    rows.extend(later_turn());
    let doc = read(&rows);
    let BlockBody::Agent(body) = &doc.blocks[0].body else {
        panic!("{:?}", doc.blocks);
    };
    assert_eq!(format!("{body:?}").matches("Earlier messages are available").count(), 2);
}
