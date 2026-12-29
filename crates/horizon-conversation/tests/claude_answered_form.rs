//! The rows of an answered command or file form that Claude Code 2.1.358 leaves in the scrollback when the form
//! is longer than the panel.
//!
//! Each file is the history of one recording at 120 columns and 30 rows.

use horizon_conversation::document::{IncrementalDocumentBuilder, build, build_paged_document};
use horizon_conversation::reader::{TerminalLine, TerminalLines};
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument};

const COMMAND: &str = include_str!("fixtures/claude-2-1-358-remnant-command.txt");
const COMMAND_HEADING: &str = include_str!("fixtures/claude-2-1-358-remnant-command-heading.txt");
const COMMAND_THREE_ROWS: &str = include_str!("fixtures/claude-2-1-358-remnant-command-three-rows.txt");
const COMMAND_OF_AGENT: &str = include_str!("fixtures/claude-2-1-358-remnant-command-of-agent.txt");
const CREATE: &str = include_str!("fixtures/claude-2-1-358-remnant-create.txt");
const CREATE_WRAPPED: &str = include_str!("fixtures/claude-2-1-358-remnant-create-wrapped.txt");
const EDIT: &str = include_str!("fixtures/claude-2-1-358-remnant-edit.txt");

const ALL: [(&str, &str); 7] = [
    ("command", COMMAND),
    ("heading only", COMMAND_HEADING),
    ("three rows", COMMAND_THREE_ROWS),
    ("agent", COMMAND_OF_AGENT),
    ("create", CREATE),
    ("wrapped", CREATE_WRAPPED),
    ("edit", EDIT),
];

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

fn text_of(doc: &ConversationDocument) -> String {
    format!("{:?}", doc.blocks)
}

fn messages(doc: &ConversationDocument) -> usize {
    let is_person = |body: &BlockBody| matches!(body, BlockBody::Person(_));
    doc.blocks.iter().filter(|block| is_person(&block.body)).count()
}

/// The name and the first result row of each tool call.
fn tools(doc: &ConversationDocument) -> Vec<(&str, &str)> {
    doc.blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::ToolRun(calls) => Some(calls),
            _ => None,
        })
        .flatten()
        .map(|call| {
            let result = call.preview.first().map_or("", |row| row.trim_matches([' ', '\u{a0}']));
            (call.name.as_str(), result)
        })
        .collect()
}

fn row_of(screen: &str, is_row: impl Fn(&str) -> bool) -> usize {
    let lines = terminal(screen).lines;
    lines.iter().position(|row| is_row(&row.text)).expect("the row")
}

fn dashed_rule(screen: &str) -> usize {
    row_of(screen, |row| row.starts_with('╌'))
}

#[test]
fn the_rest_of_an_answered_form_is_not_part_of_the_conversation() {
    for (name, screen) in ALL {
        let doc = read(screen);
        let text = text_of(&doc);
        for part in [
            "print lines and run it",
            "Create file",
            "Edit file",
            "╌╌╌",
            "│",
            "Waiting…",
        ] {
            assert!(!text.contains(part), "{name}: {part}: {text}");
        }
        assert_eq!(messages(&doc), 2, "{name}");
    }
}

#[test]
fn the_call_shows_one_time_with_its_answer() {
    let refused = "Interrupted · What should Claude do instead?";
    for (screen, expected) in [
        (COMMAND, vec![("Bash", refused)]),
        (COMMAND_HEADING, vec![("Bash", refused)]),
        (COMMAND_THREE_ROWS, vec![("Bash", "Visit pool 1")]),
        (CREATE, vec![("Write", "Wrote 45 lines to notes.md")]),
        (CREATE_WRAPPED, vec![("Write", "Wrote 30 lines to notes.md")]),
        (EDIT, vec![("Read", ""), ("Update", "Added 31 lines, removed 31 lines")]),
    ] {
        assert_eq!(tools(&read(screen)), expected);
    }
}

/// Claude Code draws the end of the conversation again below the rest of the form.
#[test]
fn text_that_stands_above_and_below_the_form_shows_one_time() {
    let text = text_of(&read(COMMAND_OF_AGENT));
    for part in [
        "Lighthouses have guided sailors",
        "Over the centuries, lighthouse technology",
        "Keepers once maintained the lamps",
        "the light, often working long shifts",
        "Today most lighthouses are automated",
    ] {
        assert_eq!(text.matches(part).count(), 1, "{part}: {text}");
    }
    let text = text_of(&read(COMMAND));
    assert_eq!(text.matches("Falling air pressure raises").count(), 1, "{text}");
}

#[test]
fn a_form_without_an_answer_stays() {
    for (name, screen) in ALL {
        let rule = dashed_rule(screen);
        let open: Vec<&str> = screen.lines().take(rule + 1).collect();
        let heading = &terminal(screen).lines[rule - 2].text;
        assert!(text_of(&read(&open.join("\n"))).contains(heading.trim()), "{name}");
    }
}

/// The text of a reply has an indent, so it cannot draw the rules of the form.
#[test]
fn a_reply_that_quotes_the_form_stays_complete() {
    let rule = dashed_rule(COMMAND);
    let quote: Vec<String> = COMMAND
        .lines()
        .skip(rule - 4)
        .take(12)
        .map(|row| format!("  {row}"))
        .collect();
    let screen = format!(
        "❯ Show the form\n\n● The form is:\n\n{}\n\n  That is all.\n\n● Next.\n",
        quote.join("\n")
    );
    let text = text_of(&read(&screen));
    for part in ["Bash command", "Visit pool 1", "Visit pool 6", "That is all."] {
        assert!(text.contains(part), "{part}: {text}");
    }
}

/// A row without the dim cell of the program ends the form, also with the same characters.
#[test]
fn text_below_the_form_stays_when_it_looks_like_a_row_of_the_form() {
    let row = "  │ a table of the reply\n  12 boats are in the harbor\n";
    let below = dashed_rule(COMMAND_THREE_ROWS) + 4;
    let mut rows: Vec<&str> = COMMAND_THREE_ROWS.lines().collect();
    rows.splice(below..below, row.lines());
    let text = text_of(&read(&rows.join("\n")));
    for part in [
        "a table of the reply",
        "12 boats are in the harbor",
        "Floating pontoons rise",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
}

/// The screen below the form can start in the middle of a message, which has a gray band.
#[test]
fn a_message_of_the_person_directly_below_the_form_stays() {
    let lines = terminal(COMMAND_THREE_ROWS).lines;
    let field = lines
        .iter()
        .rposition(|row| row.text.starts_with("❯ Use the Bash"))
        .expect("a message");
    let below = dashed_rule(COMMAND_THREE_ROWS) + 4;
    let rows: Vec<&str> = COMMAND_THREE_ROWS.lines().collect();
    let screen = [&rows[..below], &rows[field + 1..]].concat().join("\n");
    let doc = read(&screen);
    assert_eq!(messages(&doc), 2);
    assert!(text_of(&doc).contains("Do not use other tools. If it is refused"));
    assert_eq!(tools(&doc), [("Bash", "Visit pool 1")]);
}

fn assert_same_reads(name: &str, screen: &str, counts: impl Iterator<Item = usize>) {
    let rows = terminal(screen).lines;
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Claude);
    for count in counts {
        let lines = TerminalLines {
            base_line: 0,
            lines: rows[..count.min(rows.len())].to_vec(),
        };
        let full = build(AgentKind::Claude, &lines, None);
        assert_eq!(builder.build(&lines).blocks, full.blocks, "{name}: {count} rows");
        for page_lines in [1, 10] {
            let paged = build_paged_document(AgentKind::Claude, &lines, page_lines).to_document();
            assert_eq!(
                paged.blocks, full.blocks,
                "{name}: {count} rows in pages of {page_lines}"
            );
        }
    }
}

#[test]
fn a_later_answer_gives_the_same_document_as_a_full_read() {
    for (name, screen) in ALL {
        assert_same_reads(name, screen, 1..=terminal(screen).lines.len());
    }
}

#[test]
fn a_long_conversation_below_the_form_reads_the_same() {
    for (name, screen) in [("command", COMMAND), ("agent", COMMAND_OF_AGENT)] {
        let end = row_of(screen, |row| row.contains("done 2:5") && !row.is_empty());
        assert!(end < dashed_rule(screen), "{name}: the first turn is above the form");
        let box_start = terminal(screen)
            .lines
            .iter()
            .rposition(|row| row.text.starts_with('❯'))
            .expect("a field")
            - 1;
        let mut rows: Vec<String> = screen.lines().take(box_start).map(str::to_owned).collect();
        let start = rows.len();
        for turn in 0..60 {
            rows.extend([
                format!("❯ Ask {turn}"),
                String::new(),
                format!("● Boat {turn} is in the harbor."),
                String::new(),
            ]);
            rows.extend([
                format!("  It is at pier {turn}."),
                String::new(),
                "✻ Worked for 3s".to_owned(),
                String::new(),
            ]);
        }
        let all = rows.len();
        assert_same_reads(name, &rows.join("\n"), (start..=all).step_by(7));
    }
}
