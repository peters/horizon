//! The paint of Claude Code markers decides the kind of a row while the
//! program draws a turn (`CONV-149`).
//!
//! The rows are synthetic. They have the text layout and the cell styles that
//! Claude Code 2.1.355 gives to a reply marker, a tool marker, the blank frame
//! of a blinking tool marker, the row before a dialog and the note below the
//! compaction divider.

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, Node};

const MUTED: &str = "\x1b[38;2;168;168;168m";
const RESET: &str = "\x1b[0m";
const RULE: &str = "────────────────────────────────────────────────────────────";

fn muted(text: &str) -> String {
    format!("{MUTED}{text}{RESET}")
}

fn prompt(text: &str) -> String {
    format!("\x1b[38;2;168;168;168;48;2;50;50;50m❯ \x1b[38;2;255;255;255m{text}\x1b[48;2;50;50;50m          {RESET}")
}

fn reply(text: &str) -> String {
    format!("\x1b[38;2;255;255;255m●{RESET} {text}")
}

/// A tool row with the marker of a completed tool.
fn done_tool(label: &str) -> String {
    format!("\x1b[38;2;78;186;101m●{RESET} {label}")
}

/// The same tool row in the blank frame of the blinking marker.
fn blank_tool(label: &str) -> String {
    format!("{MUTED} {RESET} {label}")
}

fn field() -> Vec<String> {
    vec![
        muted(RULE),
        format!("{MUTED}❯\u{a0}{RESET}\x1b[7m {RESET}"),
        muted(RULE),
        format!("  {}", muted("⏸ manual mode on · esc to interrupt · ← for agents")),
    ]
}

/// The document of `body` with a blank row above the input field.
fn read(body: &[String]) -> ConversationDocument {
    let mut rows = body.to_vec();
    rows.push(String::new());
    read_at_field(&rows)
}

/// The document of `body` directly above the input field.
fn read_at_field(body: &[String]) -> ConversationDocument {
    let rows = body.iter().cloned().chain(field());
    build(
        AgentKind::Claude,
        &TerminalLines::from_raw_lines_cols(0, 120, rows),
        None,
    )
}

fn text_of(nodes: &[Node]) -> String {
    let mut parts = Vec::new();
    for node in nodes {
        match node {
            Node::Paragraph(inlines) => parts.push(inlines.iter().map(|part| part.text.as_str()).collect::<String>()),
            other => parts.push(format!("{other:?}")),
        }
    }
    parts.join(" / ")
}

fn summary(doc: &ConversationDocument) -> Vec<String> {
    doc.blocks
        .iter()
        .map(|block| match &block.body {
            BlockBody::Person(nodes) => format!("person {}", text_of(nodes)),
            BlockBody::Agent(nodes) => format!("agent {}", text_of(nodes)),
            BlockBody::ToolRun(calls) => {
                let calls: Vec<String> = calls
                    .iter()
                    .map(|call| format!("{} {} {:?}", call.name, call.argument, call.preview))
                    .collect();
                format!("tool {}", calls.join(", "))
            }
            BlockBody::Divider(label) => format!("divider {label}"),
            other => format!("{other:?}"),
        })
        .collect()
}

#[test]
fn a_marker_without_its_first_word_adds_no_text() {
    let alone = "\x1b[38;2;255;255;255m●\x1b[0m".to_owned();
    let sent = read(&[prompt("Plan the beds"), String::new(), alone.clone()]);
    assert_eq!(summary(&sent), ["person Plan the beds"]);

    let below_reply = read(&[
        prompt("Plan the beds"),
        String::new(),
        reply("First I look at the soil."),
        String::new(),
        alone,
    ]);
    assert_eq!(
        summary(&below_reply),
        ["person Plan the beds", "agent First I look at the soil."]
    );
}

#[test]
fn a_bold_label_with_a_tool_marker_is_a_tool_in_both_frames() {
    let label = "\x1b[1mUpdated\x1b[0m \x1b[1mplan\x1b[0m";
    for row in [done_tool(label), blank_tool(label), format!("{MUTED}●{RESET} {label}")] {
        let doc = read(&[
            prompt("Plan the beds"),
            String::new(),
            reply("I write the plan first."),
            String::new(),
            row,
        ]);
        assert_eq!(
            summary(&doc),
            [
                "person Plan the beds",
                "agent I write the plan first.",
                "tool Updated plan  []"
            ]
        );
    }
}

#[test]
fn a_bold_reply_stays_a_reply() {
    let doc = read(&[
        prompt("Plan the beds"),
        String::new(),
        reply("\x1b[1mAll beds are ready\x1b[0m"),
    ]);
    assert_eq!(summary(&doc), ["person Plan the beds", "agent All beds are ready"]);
}

#[test]
fn a_continuation_row_of_a_reply_gets_no_tool_marker() {
    // The reply rows start with spaces that have no paint.
    let doc = read(&[
        prompt("Plan the beds"),
        String::new(),
        reply("The next step is this:"),
        String::new(),
        "  \x1b[1mWater the north bed\x1b[0m".to_owned(),
    ]);
    assert_eq!(
        summary(&doc),
        [
            "person Plan the beds",
            "agent The next step is this: / Water the north bed"
        ]
    );
}

#[test]
fn a_tool_call_keeps_its_place_in_the_blank_frame() {
    let label = "\x1b[1mBash\x1b[0m(ls beds)";
    let result = format!("  {}", muted("⎿ \u{a0}Running…"));
    let bodies = [done_tool(label), blank_tool(label)].map(|row| {
        summary(&read(&[
            prompt("List the beds"),
            String::new(),
            reply("I look at the folder."),
            String::new(),
            row,
            result.clone(),
        ]))
    });
    assert_eq!(bodies[0], bodies[1]);
    assert_eq!(bodies[1].len(), 3, "{:?}", bodies[1]);
}

#[test]
fn a_muted_collapsed_row_below_a_tool_result_is_its_own_tool() {
    let doc = read(&[
        prompt("Write the list"),
        String::new(),
        done_tool("\x1b[1mBash\x1b[0m(touch beds.txt)"),
        muted("  ⎿ \u{a0}(No output)"),
        String::new(),
        format!("  {MUTED}Read \x1b[1m1\x1b[22m file (ctrl+o to expand){RESET}"),
        String::new(),
        reply("The list is ready."),
    ]);
    assert_eq!(
        summary(&doc),
        [
            "person Write the list",
            "tool Bash touch beds.txt [\"\\u{a0}(No output)\"], Read 1 file []",
            "agent The list is ready."
        ]
    );
}

#[test]
fn a_result_row_with_the_words_of_a_collapsed_tool_stays_in_the_result() {
    let doc = read(&[
        prompt("Show the log"),
        String::new(),
        done_tool("\x1b[1mBash\x1b[0m(cat log.txt)"),
        format!("  {}  The log of today", muted("⎿")),
        "  Read 1 file".to_owned(),
    ]);
    let summary = summary(&doc);
    assert!(!summary[1].contains("Read 1 file []"), "{summary:?}");
}

#[test]
fn the_row_before_a_dialog_is_status_and_not_reply_text() {
    let doc = read_at_field(&[
        prompt("Plan the beds"),
        String::new(),
        reply("I need one choice before I start."),
        String::new(),
        String::new(),
        format!("  {}", muted("Waiting for permission…")),
    ]);
    assert_eq!(
        summary(&doc),
        ["person Plan the beds", "agent I need one choice before I start."]
    );
    assert_eq!(
        doc.status.as_ref().map(|status| status.text.as_str()),
        Some("Waiting for permission…")
    );
}

#[test]
fn a_reply_that_ends_with_the_waiting_words_keeps_them() {
    let doc = read_at_field(&[
        prompt("What do you do?"),
        String::new(),
        reply("Two things:"),
        String::new(),
        "  Waiting for permission…".to_owned(),
    ]);
    assert_eq!(
        summary(&doc),
        ["person What do you do?", "agent Two things: / Waiting for permission…"]
    );
    assert_ne!(
        doc.status.as_ref().map(|status| status.text.as_str()),
        Some("Waiting for permission…")
    );
}

fn compacted(note: &[&str]) -> Vec<String> {
    let mut rows = vec![
        " \x1b[38;2;215;119;87m▐▛███▛█\x1b[0m   \x1b[1mClaude Code\x1b[0m \x1b[38;2;168;168;168mv2.1.355\x1b[0m"
            .to_owned(),
        "\x1b[38;2;215;119;87m▝▜██████▀\x1b[0m  \x1b[38;2;168;168;168mOpus 5.6 · API Usage Billing\x1b[0m".to_owned(),
        "\x1b[38;2;215;119;87m ▝▝   ▝▝\x1b[0m   \x1b[38;2;168;168;168m/work/garden\x1b[0m".to_owned(),
        String::new(),
        String::new(),
        format!(
            "{} \x1b[3m{MUTED}Conversation compacted (ctrl+o to see full summary){RESET}",
            muted("∷")
        ),
    ];
    rows.extend(note.iter().map(|row| format!("  {}", muted(row))));
    rows.extend([
        String::new(),
        String::new(),
        prompt("/compact"),
        format!(
            "{MUTED} {RESET} {} {}",
            muted("⎿"),
            muted("\u{a0}Compacted (ctrl+o to see full summary)")
        ),
    ]);
    rows
}

#[test]
fn a_long_path_below_the_compaction_divider_is_not_a_reply() {
    let one_row = read(&compacted(&[
        "Earlier messages are saved in ~/.claude/projects/garden/beds.jsonl",
    ]));
    let two_rows = read(&compacted(&[
        "Earlier messages are saved in",
        "~/.claude/projects/garden-with-a-very-long-folder-name/0f94f18e-5614-40b3-a53e-71e3b46c83c6.jsonl",
    ]));
    assert_eq!(summary(&one_row), ["divider Conversation compacted"]);
    assert_eq!(summary(&two_rows), summary(&one_row));
}
