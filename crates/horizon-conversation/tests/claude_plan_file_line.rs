//! The rule and the path of the plan file that Claude Code 2.1.358 draws above
//! a question form in plan mode.

use horizon_conversation::document::{IncrementalDocumentBuilder, build, build_paged_document};
use horizon_conversation::reader::{TerminalLine, TerminalLines};
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument};

const OPEN: &str = include_str!("fixtures/claude-2-1-358-plan-question.txt");
const OPEN_60: &str = include_str!("fixtures/claude-2-1-358-plan-question-60-columns.txt");
const OPEN_40: &str = include_str!("fixtures/claude-2-1-358-plan-question-40-columns.txt");
const OPEN_TABS: &str = include_str!("fixtures/claude-2-1-358-plan-question-tabs.txt");
const ANSWERED_60: &str = include_str!("fixtures/claude-2-1-358-plan-answered-60-columns.txt");
const ANSWERED_100: &str = include_str!("fixtures/claude-2-1-358-plan-answered-100-columns.txt");
const ANSWERED_REDRAW: &str = include_str!("fixtures/claude-2-1-358-plan-answered-redraw.txt");

/// Each recording and the number of rows with the label and the path.
const SCREENS: [(&str, usize); 7] = [
    (OPEN, 1),
    (OPEN_60, 3),
    (OPEN_40, 3),
    (OPEN_TABS, 2),
    (ANSWERED_60, 2),
    (ANSWERED_100, 1),
    (ANSWERED_REDRAW, 2),
];

const LABEL: &str = "Planning:";
const PERSON: &str = "\u{1b}[48;2;50;50;50m\u{1b}[38;2;255;255;255m";
const MUTED: &str = "\u{1b}[38;2;168;168;168m";
const RESET: &str = "\u{1b}[0m";
const RULE: &str = "────────────────────────────────────────";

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

fn has_question(doc: &ConversationDocument) -> bool {
    doc.blocks
        .iter()
        .any(|block| matches!(block.body, BlockBody::Question(_)))
}

fn bodies(doc: &ConversationDocument) -> Vec<&BlockBody> {
    doc.blocks.iter().map(|block| &block.body).collect()
}

fn label_row(screen: &str) -> usize {
    terminal(screen)
        .lines
        .iter()
        .position(|row| row.text.starts_with("  Planning:"))
        .expect("a row with the label")
}

/// The rows of `screen` above the rule of the form.
fn above_form(screen: &str) -> String {
    let rows: Vec<&str> = screen.lines().take(label_row(screen) - 1).collect();
    rows.join("\n")
}

fn assert_no_plan_path(doc: &ConversationDocument) {
    let blocks = format!("{:?}", doc.blocks);
    for text in [LABEL, "/plans", "ask-me-one-question", "444444444444"] {
        assert!(!blocks.contains(text), "{text}: {blocks}");
    }
}

#[test]
fn the_plan_path_is_in_no_block() {
    for (screen, count) in SCREENS {
        let doc = read(screen);
        assert_no_plan_path(&doc);
        let mut rows: Vec<&str> = screen.lines().collect();
        let start = label_row(screen);
        rows.drain(start..start + count);
        assert_eq!(bodies(&doc), bodies(&read(&rows.join("\n"))));
    }
}

#[test]
fn the_message_above_the_form_has_only_its_own_text() {
    for screen in [OPEN, OPEN_60, OPEN_40, OPEN_TABS, ANSWERED_60] {
        let messages = person_messages(&read(screen));
        assert_eq!(messages.len(), 1);
        assert_eq!(messages, person_messages(&read(&above_form(screen))));
    }
}

#[test]
fn the_open_form_stays_a_question_card() {
    for screen in [OPEN, OPEN_60, OPEN_40, OPEN_TABS] {
        assert!(has_question(&read(screen)));
    }
}

#[test]
fn a_path_from_the_home_folder_is_not_in_the_message() {
    let link_text = "\u{1b}\\/home/garden/";
    assert_eq!(OPEN.matches(link_text).count(), 1);
    let doc = read(&OPEN.replace(link_text, "\u{1b}\\~/"));
    assert_no_plan_path(&doc);
    assert_eq!(person_messages(&doc), person_messages(&read(OPEN)));
}

#[test]
fn a_message_that_starts_with_the_label_stays_complete() {
    let first = format!("{PERSON}❯ Planning: ~/notes/first.md{RESET}\n");
    let second = format!("{PERSON}❯ Read this file{RESET}\n{PERSON}  Planning: ~/notes/second.md{RESET}\n");
    let form = OPEN.lines().skip(label_row(OPEN) - 1).collect::<Vec<_>>().join("\n");
    for (message, path) in [(first, "~/notes/first.md"), (second, "~/notes/second.md")] {
        let alone = person_messages(&read(&message));
        assert!(alone[0].contains(LABEL) && alone[0].contains(path), "{alone:?}");
        let doc = read(&format!("{message}\n{form}"));
        assert_eq!(person_messages(&doc), alone);
        assert!(has_question(&doc));
        assert!(!format!("{:?}", doc.blocks).contains("/plans"));
    }
}

#[test]
fn a_row_with_the_paint_of_a_message_below_a_rule_stays() {
    let screen = format!("{PERSON}❯ Read this file{RESET}\n\n{RULE}\n{PERSON}  Planning: ~/notes/second.md{RESET}\n");
    assert!(person_messages(&read(&screen))[0].contains("~/notes/second.md"));
}

#[test]
fn a_reply_that_quotes_the_rows_stays_complete() {
    let screen = format!(
        "{PERSON}❯ Show the rows{RESET}\n\n● The rows are:\n\n  {RULE}\n{MUTED}  Planning: ~/notes/third.md{RESET}\n\n  That is all.\n"
    );
    let blocks = format!("{:?}", read(&screen).blocks);
    for text in [LABEL, "~/notes/third.md", "That is all."] {
        assert!(blocks.contains(text), "{text}: {blocks}");
    }
}

#[test]
fn only_the_rows_of_the_path_are_removed() {
    let screen = format!(
        "{PERSON}❯ Ask me{RESET}\n\n{RULE}\n{MUTED}  Planning: ~/.claude/plans/a-{RESET}\n{MUTED}  plan.md{RESET}\n{MUTED}  The next muted row{RESET}\n"
    );
    let blocks = format!("{:?}", read(&screen).blocks);
    assert!(!blocks.contains("plan.md"), "{blocks}");
    assert!(blocks.contains("The next muted row"), "{blocks}");
}

#[test]
fn incremental_and_paged_reads_agree_after_each_row() {
    for (screen, _) in SCREENS {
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
