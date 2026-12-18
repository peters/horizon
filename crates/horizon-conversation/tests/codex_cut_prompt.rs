//! A Codex prompt whose first row is above the reader input stays text of
//! the person (CONV-121).

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument};

const PERSON_BAND: &str = "48;2;53;56;64";
const PLAN_BAND: &str = "48;2;43;47;55";
const DIFF_BAND: &str = "48;2;33;58;43";
const WIDTH: usize = 120;

fn band_row(band: &str, text: &str) -> String {
    format!("\x1b[0;{band}m{text:WIDTH$}\x1b[0m")
}

fn prompt_row(text: &str) -> String {
    let pad = WIDTH - 2;
    format!("\x1b[0;1;2;{PERSON_BAND}m› \x1b[0;{PERSON_BAND}m{text:pad$}\x1b[0m")
}

fn sample_rows(band: &str, range: std::ops::Range<usize>) -> Vec<String> {
    range.map(|n| band_row(band, &format!("  sample-{n:03}"))).collect()
}

fn reply(text: &str) -> String {
    format!("\x1b[2m• \x1b[0m{text}")
}

fn composer() -> Vec<String> {
    vec![
        String::new(),
        "\x1b[1m›\x1b[0m \x1b[2mAsk Codex to do anything\x1b[0m".to_owned(),
        String::new(),
        "  GPT-6-Luna medium · /home/demo/tide-pool".to_owned(),
    ]
}

fn document(parts: &[Vec<String>]) -> ConversationDocument {
    let raw: Vec<String> = parts.concat();
    build(AgentKind::Codex, &TerminalLines::from_raw_lines(0, &raw), None)
}

fn texts(doc: &ConversationDocument, person: bool) -> String {
    doc.blocks
        .iter()
        .filter(|block| match block.body {
            BlockBody::Person(_) => person,
            BlockBody::Agent(_) => !person,
            _ => false,
        })
        .map(|block| format!("{:?}", block.body))
        .collect::<Vec<_>>()
        .join("\n")
}

fn kinds(doc: &ConversationDocument) -> Vec<&'static str> {
    doc.blocks
        .iter()
        .map(|block| match &block.body {
            BlockBody::Person(_) => "person",
            BlockBody::Agent(_) => "agent",
            BlockBody::ToolRun(_) => "tools",
            BlockBody::Question(_) => "question",
            BlockBody::Divider(_) | BlockBody::QuestionsWaiting(_) => "divider",
        })
        .collect()
}

/// The rows below a band: the row that closes the band, one empty row, then
/// `below`.
fn below_band(band: &str, below: &[String]) -> Vec<String> {
    let mut rows = vec![band_row(band, ""), String::new()];
    rows.extend_from_slice(below);
    rows
}

#[test]
fn prompt_cut_above_the_input_stays_text_of_the_person() {
    let doc = document(&[
        sample_rows(PERSON_BAND, 380..505),
        below_band(PERSON_BAND, &[reply("Done")]),
        composer(),
    ]);
    assert_eq!(kinds(&doc), ["person", "agent"]);
    let person = texts(&doc, true);
    assert!(
        person.contains("sample-380") && person.contains("sample-504"),
        "{person}"
    );
    assert!(!texts(&doc, false).contains("sample-"), "{doc:?}");
}

#[test]
fn cut_prompt_has_the_text_of_the_same_rows_of_the_whole_prompt() {
    let mut whole = vec![band_row(PERSON_BAND, ""), prompt_row("Note")];
    whole.extend(sample_rows(PERSON_BAND, 0..40));
    let below = below_band(PERSON_BAND, &[reply("Done")]);
    let whole_doc = document(&[whole, below.clone(), composer()]);
    let cut_doc = document(&[sample_rows(PERSON_BAND, 30..40), below, composer()]);
    assert_eq!(kinds(&whole_doc), kinds(&cut_doc));
    let whole_person = texts(&whole_doc, true);
    let cut_person = texts(&cut_doc, true);
    for n in 30..40 {
        let row = format!("sample-{n:03}");
        assert!(whole_person.contains(&row) && cut_person.contains(&row), "{row}");
    }
    assert!(!cut_person.contains("sample-029"));
}

#[test]
fn cut_prompt_with_an_empty_row_keeps_its_paragraphs() {
    let mut rows = sample_rows(PERSON_BAND, 0..2);
    rows.push(band_row(PERSON_BAND, ""));
    rows.extend(sample_rows(PERSON_BAND, 2..4));
    let doc = document(&[rows, below_band(PERSON_BAND, &[reply("Done")]), composer()]);
    assert_eq!(kinds(&doc), ["person", "agent"]);
    let person = texts(&doc, true);
    assert!(
        person.contains("sample-001") && person.contains("sample-003"),
        "{person}"
    );
}

#[test]
fn cut_prompt_above_a_tool_call_or_the_live_status_stays_text_of_the_person() {
    let tool = vec![
        "\x1b[2m• \x1b[0;1mRan\x1b[0m ls".to_owned(),
        "\x1b[2m  └ \x1b[0mnotes.txt".to_owned(),
    ];
    let doc = document(&[
        sample_rows(PERSON_BAND, 0..3),
        below_band(PERSON_BAND, &tool),
        composer(),
    ]);
    assert_eq!(kinds(&doc), ["person", "tools"]);

    let status = vec!["\x1b[2m• \x1b[0;1mWorking\x1b[0;2m (3s • esc to interrupt)\x1b[0m".to_owned()];
    let doc = document(&[
        sample_rows(PERSON_BAND, 0..3),
        below_band(PERSON_BAND, &status),
        composer(),
    ]);
    assert_eq!(kinds(&doc), ["person"]);
    assert!(texts(&doc, true).contains("sample-002"));
}

#[test]
fn band_without_an_agent_marker_below_it_is_not_a_prompt() {
    // A plan uses a band. A time row or the next prompt follows it.
    let clock = vec!["\x1b[2m  Worked for 2s • 3:23 PM\x1b[0m".to_owned()];
    let next_prompt = vec![
        band_row(PERSON_BAND, ""),
        prompt_row("Name one animal of the low zone"),
        band_row(PERSON_BAND, ""),
        String::new(),
        reply("A sea star lives there."),
    ];
    for below in [clock, next_prompt] {
        let doc = document(&[sample_rows(PLAN_BAND, 0..3), below_band(PLAN_BAND, &below), composer()]);
        assert!(!texts(&doc, true).contains("sample-"), "{doc:?}");
    }
}

#[test]
fn rows_that_are_not_a_prompt_band_stay_text_of_the_agent() {
    // A coloured band (a diff), rows without the indent of a prompt, and rows
    // without a band.
    let diff = sample_rows(DIFF_BAND, 0..3);
    let no_indent: Vec<String> = (0..3)
        .map(|n| band_row(PERSON_BAND, &format!("sample-{n:03}")))
        .collect();
    let no_band: Vec<String> = (0..3).map(|n| format!("  sample-{n:03}")).collect();
    for (rows, band) in [(diff, DIFF_BAND), (no_indent, PERSON_BAND)] {
        let doc = document(&[rows, below_band(band, &[reply("Done")]), composer()]);
        assert!(!texts(&doc, true).contains("sample-"), "{doc:?}");
    }
    let doc = document(&[no_band, vec![String::new(), reply("Done")], composer()]);
    assert!(!texts(&doc, true).contains("sample-"), "{doc:?}");
}
