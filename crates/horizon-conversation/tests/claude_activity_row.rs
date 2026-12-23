//! The activity row of Claude Code without its key hint (`CONV-159`).
//!
//! The rows are synthetic. They have the text layout and the cell styles that
//! Claude Code 2.1.355 gives to the row that counts the calls of a tool group.

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, Node};

const MUTED: &str = "\x1b[38;2;168;168;168m";
const RED: &str = "\x1b[38;2;255;107;128m";
const RESET: &str = "\x1b[0m";
const RULE: &str = "────────────────────────────────────────────────────────────";
const HINT: &str = " (ctrl+o to expand)";

/// Muted text with a bold number for each word that is a number.
fn counted(text: &str) -> String {
    let words: Vec<String> = text
        .split(' ')
        .map(|word| {
            if word.parse::<u32>().is_ok() {
                format!("\x1b[1m{word}\x1b[22m")
            } else {
                word.to_owned()
            }
        })
        .collect();
    format!("  {MUTED}{}{RESET}", words.join(" "))
}

fn prompt(text: &str) -> String {
    format!("\x1b[38;2;168;168;168;48;2;50;50;50m❯ \x1b[38;2;255;255;255m{text}\x1b[48;2;50;50;50m          {RESET}")
}

fn reply(text: &str) -> String {
    format!("\x1b[38;2;255;255;255m●{RESET} {text}")
}

fn after_prompt() -> Vec<String> {
    vec![prompt("Look at the beds"), String::new()]
}

fn after_reply() -> Vec<String> {
    let mut rows = after_prompt();
    rows.extend([reply("I look."), String::new()]);
    rows
}

fn after_result() -> Vec<String> {
    let mut rows = after_prompt();
    rows.extend([
        format!("\x1b[38;2;78;186;101m●{RESET} \x1b[1mBash{RESET}(touch beds.txt)"),
        format!("{MUTED}  ⎿ \u{a0}(No output){RESET}"),
        String::new(),
    ]);
    rows
}

fn read(body: &[String]) -> ConversationDocument {
    let field = [
        format!("{MUTED}{RULE}{RESET}"),
        format!("{MUTED}❯\u{a0}{RESET}\x1b[7m {RESET}"),
        format!("{MUTED}{RULE}{RESET}"),
        format!("  {MUTED}⏸ manual mode on · esc to interrupt · ← for agents{RESET}"),
    ];
    let rows = body.iter().cloned().chain([String::new()]).chain(field);
    build(
        AgentKind::Claude,
        &TerminalLines::from_raw_lines_cols(0, 120, rows),
        None,
    )
}

fn text_of(nodes: &[Node]) -> String {
    let parts: Vec<String> = nodes
        .iter()
        .map(|node| match node {
            Node::Paragraph(inlines) => inlines.iter().map(|part| part.text.as_str()).collect(),
            other => format!("{other:?}"),
        })
        .collect();
    parts.join(" / ")
}

fn summary(body: &[String]) -> Vec<String> {
    read(body)
        .blocks
        .iter()
        .map(|block| match &block.body {
            BlockBody::Person(nodes) => format!("person {}", text_of(nodes)),
            BlockBody::Agent(nodes) => format!("agent {}", text_of(nodes)),
            BlockBody::ToolRun(calls) => {
                let calls: Vec<String> = calls
                    .iter()
                    .map(|call| format!("{} [{}] {:?}", call.name, call.argument, call.preview))
                    .collect();
                format!("tool {}", calls.join(", "))
            }
            other => format!("{other:?}"),
        })
        .collect()
}

fn with(mut before: Vec<String>, rows: &[String]) -> Vec<String> {
    before.extend_from_slice(rows);
    before
}

#[test]
fn an_activity_row_without_its_key_hint_is_the_same_tool_row() {
    for text in [
        "Read 1 file",
        "Ran 1 shell command",
        "Searched for 1 pattern, read 2 files, ran 1 shell command",
        "Read 1 file, listed 1 directory",
        "Reading 2 files…",
        "Called garden 3 times",
        "Called garden",
    ] {
        for before in [after_prompt(), after_reply(), after_result()] {
            let hinted = with(before.clone(), &[counted(&format!("{text}{HINT}"))]);
            let bare = with(before, &[counted(text)]);
            assert_eq!(summary(&bare), summary(&hinted), "live: {text}");

            let answer = [String::new(), reply("The beds are dry.")];
            let hinted = summary(&with(hinted, &answer));
            assert_eq!(summary(&with(bare, &answer)), hinted, "complete: {text}");
            assert_eq!(hinted.last().map(String::as_str), Some("agent The beds are dry."));
        }
    }
}

#[test]
fn an_activity_row_does_not_join_the_prompt_the_reply_or_the_result() {
    let row = [counted("Read 1 file")];
    assert_eq!(
        summary(&with(after_prompt(), &row)),
        ["person Look at the beds", "tool Read [1 file] []"]
    );
    assert_eq!(
        summary(&with(after_reply(), &row)),
        ["person Look at the beds", "agent I look.", "tool Read [1 file] []"]
    );
    let after_tool = summary(&with(after_result(), &row)).join("\n");
    assert!(after_tool.contains("Read [1 file] []"), "{after_tool}");
}

#[test]
fn the_red_count_of_failed_calls_keeps_the_row_a_tool_row() {
    for hint in ["", HINT] {
        let row = format!(
            "  {MUTED}Read \x1b[1m2\x1b[22m files · {RED}1 failed{RESET}{}",
            if hint.is_empty() {
                String::new()
            } else {
                format!("{MUTED}{hint}{RESET}")
            }
        );
        for before in [after_prompt(), after_reply(), after_result()] {
            let blocks = summary(&with(before, std::slice::from_ref(&row))).join("\n");
            assert!(blocks.contains("Read [2 files · 1 failed] []"), "{blocks}");
        }
    }
}

#[test]
fn a_wrapped_activity_row_is_one_tool_row() {
    for last in ["ran 1 shell command", "ran 1 shell command (ctrl+o to expand)"] {
        let rows = [counted("Searched for 1 pattern, read 2 files,"), counted(last)];
        assert_eq!(
            summary(&with(after_prompt(), &rows)),
            [
                "person Look at the beds",
                "tool Searched [for 1 pattern, read 2 files, ran 1 shell command] []"
            ]
        );
    }
}

#[test]
fn a_program_row_directly_below_an_activity_row_is_not_a_part_of_it() {
    for text in ["Read 1 file", "Read 1 file (ctrl+o to expand)"] {
        let rows = [counted(text), counted("Claude is planning an approach.")];
        let blocks = summary(&with(after_prompt(), &rows)).join("\n");
        assert!(blocks.contains("Read [1 file]"), "{blocks}");
    }
}

#[test]
fn the_same_words_with_other_paint_are_not_a_tool_row() {
    // Reply text, a thought in italic type, and muted words without a count.
    for row in [
        "  Read 1 file".to_owned(),
        format!("  {MUTED}\x1b[3mRead \x1b[1m1\x1b[22m file{RESET}"),
        format!("  {MUTED}Read the label first{RESET}"),
    ] {
        let blocks = summary(&with(after_reply(), &[row.clone(), String::new(), reply("Done.")])).join("\n");
        assert!(!blocks.contains("tool Read"), "{row:?}: {blocks}");
    }
}
