//! The rows of an answered plan form that Claude Code 2.1.357 leaves in the
//! scrollback when the plan is longer than the panel.

use horizon_conversation::document::{IncrementalDocumentBuilder, build, build_paged_document};
use horizon_conversation::reader::{TerminalLine, TerminalLines};
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument};

const REJECTED_LONG: &str = include_str!("fixtures/claude-2-1-357-plan-rejected-long.txt");
const REJECTED_OWN_MENU: &str = include_str!("fixtures/claude-2-1-357-plan-rejected-own-menu.txt");
const REJECTED_SHORT: &str = include_str!("fixtures/claude-2-1-357-plan-rejected-short.txt");
const APPROVED_LONG: &str = include_str!("fixtures/claude-2-1-357-plan-approved-long.txt");

const HEADING: &str = "Ready to code?";

fn terminal(screen: &str) -> TerminalLines {
    TerminalLines {
        base_line: 0,
        lines: screen.trim_end().lines().map(TerminalLine::from_raw).collect(),
    }
}

fn read(screen: &str) -> ConversationDocument {
    let doc = build(AgentKind::Claude, &terminal(screen), None);
    assert_eq!(doc.validate(), Ok(()));
    doc
}

fn person_messages(doc: &ConversationDocument) -> Vec<String> {
    let person = |body: &BlockBody| match body {
        BlockBody::Person(nodes) => Some(format!("{nodes:?}")),
        _ => None,
    };
    doc.blocks.iter().filter_map(|block| person(&block.body)).collect()
}

/// The names and the previews of all tool calls.
fn tools(doc: &ConversationDocument) -> Vec<(&str, &[String])> {
    doc.blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::ToolRun(calls) => Some(calls),
            _ => None,
        })
        .flatten()
        .map(|call| (call.name.as_str(), call.preview.as_slice()))
        .collect()
}

fn row_of(screen: &str, text: &str) -> usize {
    terminal(screen)
        .lines
        .iter()
        .position(|row| row.text.contains(text))
        .unwrap_or_else(|| panic!("no row with {text}"))
}

/// `screen` without the rows from `start` to before `end`.
fn without_rows(screen: &str, start: usize, end: usize) -> String {
    let rows: Vec<&str> = screen.lines().collect();
    [&rows[..start], &rows[end..]].concat().join("\n")
}

/// The remnant: from its solid rule to the row before the answer.
fn remnant(screen: &str, answer: &str) -> (usize, usize) {
    (row_of(screen, HEADING) - 1, row_of(screen, answer))
}

/// The recording without the row "Updated plan" above the form.
fn directly_below_the_request() -> String {
    let start = row_of(REJECTED_LONG, "Updated plan");
    without_rows(REJECTED_LONG, start, row_of(REJECTED_LONG, HEADING) - 1)
}

#[test]
fn the_rest_of_a_rejected_plan_form_is_not_part_of_the_conversation() {
    for (screen, answer) in [
        (REJECTED_LONG, "Rejected Claude's plan:"),
        (REJECTED_OWN_MENU, "Rejected Claude's plan:"),
        (APPROVED_LONG, "Approved Claude's plan"),
    ] {
        let doc = read(screen);
        assert!(!format!("{:?}", doc.blocks).contains(HEADING), "{:?}", doc.blocks);
        let (start, end) = remnant(screen, answer);
        let clean = read(&without_rows(screen, start, end));
        assert_eq!(person_messages(&doc), person_messages(&clean));
        assert_eq!(tools(&doc), tools(&clean));
    }
}

#[test]
fn the_answer_of_a_long_plan_reads_as_the_answer_of_a_short_plan() {
    let (long, short) = (read(REJECTED_LONG), read(REJECTED_SHORT));
    let (long, short) = (tools(&long), tools(&short));
    assert_eq!(long[0].0, "Updated plan");
    assert_eq!(long[0].0, short[0].0);
    let start = |preview: &[String]| -> Vec<String> {
        let text = preview.iter().filter(|row| !row.is_empty());
        text.take(3).cloned().collect()
    };
    assert_eq!(start(long[0].1), start(short[0].1));
    assert!(long[0].1.iter().any(|row| row.contains("Visit pool 1 ")));
}

#[test]
fn a_rejected_plan_does_not_join_the_request_above_it() {
    let messages = person_messages(&read(&directly_below_the_request()));
    assert_eq!(messages, person_messages(&read("❯ ask longplan\n")));
}

#[test]
fn each_of_two_answered_forms_is_removed() {
    let (start, end) = remnant(REJECTED_LONG, "Rejected Claude's plan:");
    let rows: Vec<&str> = REJECTED_LONG.lines().collect();
    let screen = [&rows[..end], &rows[start..]].concat().join("\n");
    assert_eq!(tools(&read(&screen)), tools(&read(REJECTED_LONG)));
}

#[test]
fn a_form_without_an_answer_stays() {
    let (_, end) = remnant(REJECTED_LONG, "Rejected Claude's plan:");
    let rows: Vec<&str> = REJECTED_LONG.lines().take(end).collect();
    let doc = read(&rows.join("\n"));
    assert!(format!("{doc:?}").contains("Visit pool 23"), "{doc:?}");
}

#[test]
fn a_reply_that_quotes_the_form_stays_complete() {
    let (start, end) = remnant(REJECTED_LONG, "Rejected Claude's plan:");
    let rows = &terminal(REJECTED_LONG).lines[start..end];
    let quote: Vec<String> = rows.iter().map(|row| format!("  {}", row.text)).collect();
    let screen = format!(
        "❯ Show the form\n\n● The form is:\n\n{}\n\n  That is all.\n",
        quote.join("\n")
    );
    let blocks = format!("{:?}", read(&screen).blocks);
    for text in [HEADING, "Visit pool 1 ", "Visit pool 23 ", "That is all."] {
        assert!(blocks.contains(text), "{text}: {blocks}");
    }
}

#[test]
fn a_later_answer_gives_the_same_document_as_a_full_read() {
    let below_request = directly_below_the_request();
    for screen in [REJECTED_LONG, REJECTED_OWN_MENU, APPROVED_LONG, &below_request] {
        let rows: Vec<&str> = screen.trim_end().lines().collect();
        let mut builder = IncrementalDocumentBuilder::new(AgentKind::Claude);
        for count in 1..=rows.len() {
            let lines = terminal(&rows[..count].join("\n"));
            let full = build(AgentKind::Claude, &lines, None);
            assert_eq!(builder.build(&lines).blocks, full.blocks, "{count} rows");
            for page_lines in [1, 10] {
                let paged = build_paged_document(AgentKind::Claude, &lines, page_lines).to_document();
                assert_eq!(paged.blocks, full.blocks, "{count} rows in pages of {page_lines}");
            }
        }
    }
}
