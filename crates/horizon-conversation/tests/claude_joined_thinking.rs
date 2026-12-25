//! The activity row of Claude Code that starts with the thinking of the group:
//! `Thought for 5s, read 1 file` (`CONV-325`).
//!
//! The fixtures are screens of Claude Code 2.1.358. The other rows are synthetic
//! and have the text layout and the cell styles of these screens.

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{
    AgentKind, BlockBody, ConversationDocument, IncrementalDocumentBuilder, InterruptMarkerKind, Node,
    build_paged_history, derive_why_summary, extract_interrupt_marker, parse_older_history_page,
};

const MARKER: &str = include_str!("fixtures/claude-2-1-358-joined-thinking-marker-60-columns.txt");
const BLANK: &str = include_str!("fixtures/claude-2-1-358-joined-thinking-blank-60-columns.txt");
const DONE: &str = include_str!("fixtures/claude-2-1-358-joined-thinking-done-60-columns.txt");
const FAILED: &str = include_str!("fixtures/claude-2-1-358-joined-thinking-failed-60-columns.txt");
const NOT_RUN: &str = include_str!("fixtures/claude-2-1-358-joined-thinking-not-run-60-columns.txt");
const REPLY: &str = include_str!("fixtures/claude-2-1-358-joined-thinking-reply-60-columns.txt");

const MUTED: &str = "\x1b[38;2;168;168;168m";
const WHITE: &str = "\x1b[38;2;255;255;255m";
const RESET: &str = "\x1b[0m";
const RULE: &str = "────────────────────────────────────────────────────────────";
const HINT: &str = "(ctrl+o to expand)";

fn lines(screen: &str) -> TerminalLines {
    TerminalLines::from_raw_lines_cols(0, 60, screen.lines().map(str::to_owned))
}

fn document(screen: &str) -> ConversationDocument {
    build(AgentKind::Claude, &lines(screen), None)
}

/// The screen of a prompt, then `rows`, then the input field.
fn screen(rows: &[String]) -> String {
    let band = "\x1b[48;2;50;50;50m";
    let mut all = vec![
        format!("{MUTED}{band}❯ {WHITE}Look at the beds      {RESET}"),
        String::new(),
    ];
    all.extend_from_slice(rows);
    all.extend([
        String::new(),
        format!("{MUTED}{RULE}{RESET}"),
        format!("{MUTED}❯\u{a0}{RESET}\x1b[7m {RESET}"),
        format!("{MUTED}{RULE}{RESET}"),
        format!("  {MUTED}⏸ manual mode on · esc to interrupt · ← for agents{RESET}"),
    ]);
    all.join("\n")
}

/// A finished row: all of its text is muted.
fn done(text: &str) -> String {
    format!("  {MUTED}{text}{RESET}")
}

/// A row of a group that works: only the marker and the key hint are muted.
fn works(marker: char, text: &str) -> String {
    format!("{MUTED}{marker}{RESET} {text} {MUTED}{HINT}{RESET}")
}

fn reply(text: &str) -> String {
    format!("{WHITE}●{RESET} {text}")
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

fn summary(screen: &str) -> Vec<String> {
    blocks_of(&document(screen))
}

fn blocks_of(document: &ConversationDocument) -> Vec<String> {
    document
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

#[test]
fn the_two_frames_of_the_blinking_marker_give_the_same_conversation() {
    let expected = [
        "person Please do [xmixed]",
        "tool Reading [1 file, listing 1 directory, calling demo…] [\"$ ls plan.txt\"]",
    ];
    assert_eq!(summary(MARKER), expected);
    assert_eq!(summary(BLANK), expected);

    for text in ["Thinking for 1s, calling demo…", "Thinking for 2m 3s, reading 2 files…"] {
        let frames = ['●', ' '].map(|marker| summary(&screen(&[works(marker, text)])));
        assert_eq!(frames[0], frames[1], "{text}");
        assert_eq!(frames[0].len(), 2, "{text}: {:?}", frames[0]);
        assert_eq!(frames[0][0], "person Look at the beds");
    }
}

#[test]
fn a_finished_row_is_one_tool_row_with_its_failed_calls() {
    assert_eq!(
        summary(DONE)[..3],
        [
            "person Please do [xmixed]",
            "tool Read [1 file, listed 1 directory, called demo · 1 failed] []",
            "agent All done.",
        ]
    );
    assert_eq!(
        summary(FAILED)[..3],
        [
            "person Please do [xread]",
            "tool Searched [for 1 pattern, read 1 file · 2 failed] []",
            "agent The plan has herbs.",
        ]
    );
}

#[test]
fn a_call_that_did_not_run_stays_visible_on_the_tool_row() {
    let blocks = summary(NOT_RUN);
    assert_eq!(blocks.len(), 2, "{blocks:?}");
    assert_eq!(blocks[0], "person Please do [xmixed]");
    assert!(
        blocks[1].starts_with("tool Read [1 file, listed 1 directory, did not run 1 other call] "),
        "{blocks:?}"
    );

    let row = done(&format!("Thought for 1s, did not run 1 call {HINT}"));
    assert_eq!(
        summary(&screen(&[row])),
        ["person Look at the beds", "tool Did not run [1 call] []"]
    );

    // Without a number, the words are not a count of calls.
    let row = done(&format!("Thought for 1s, did not run the tests {HINT}"));
    let blocks = summary(&screen(&[row]));
    assert!(blocks.iter().all(|block| !block.starts_with("tool")), "{blocks:?}");
}

#[test]
fn each_form_of_the_duration_is_removed_from_the_row() {
    for duration in ["<1s", "5s", "1m 5s", "12m", "1h 2m 3s"] {
        let rows = [
            done(&format!("Thought for {duration}, called demo,")),
            done(&format!("read 2 files {HINT}")),
        ];
        assert_eq!(
            summary(&screen(&rows)),
            ["person Look at the beds", "tool Called [demo, read 2 files] []"],
            "{duration}"
        );
    }
    let row = done(&format!("Thought for a moment, called demo {HINT}"));
    let blocks = summary(&screen(&[row])).join("\n");
    assert!(!blocks.contains("tool Called"), "{blocks}");
}

#[test]
fn an_ansi_theme_does_not_mute_the_bold_duration() {
    let row = format!("  \x1b[2m\x1b[37mThought for \x1b[0;1m\x1b[37m1s\x1b[0;2m\x1b[37m, called demo {HINT}{RESET}");
    assert_eq!(
        summary(&screen(&[row])),
        ["person Look at the beds", "tool Called [demo] []"]
    );
}

#[test]
fn a_row_that_wraps_in_its_key_hint_ends_before_the_reply_and_the_child() {
    let wrapped = [
        done("Thought for 1m 5s, read 2 files, called demo (ctrl+o to"),
        done("expand)"),
    ];
    let tool = "tool Read [2 files, called demo] []";
    let mut rows = wrapped.to_vec();
    rows.extend([String::new(), reply("The beds are dry.")]);
    assert_eq!(
        summary(&screen(&rows)),
        ["person Look at the beds", tool, "agent The beds are dry."]
    );

    // A wrapped name of a server can start with a capital letter.
    let rows = [done("Thought for 5s, called"), done(&format!("Garden {HINT}"))];
    assert_eq!(
        summary(&screen(&rows)),
        ["person Look at the beds", "tool Called [Garden] []"]
    );

    let rows = [
        format!("{MUTED}●{RESET} Thinking for 1s, calling demo… {MUTED}(ctrl+o to{RESET}"),
        done("expand)"),
        format!("{MUTED}  ⎿  $ ls plan.txt{RESET}"),
    ];
    assert_eq!(
        summary(&screen(&rows)),
        ["person Look at the beds", "tool Calling [demo…] [\"$ ls plan.txt\"]"]
    );
}

#[test]
fn a_reply_with_the_same_words_stays_the_text_of_the_agent() {
    let blocks = summary(REPLY);
    assert_eq!(blocks[0], "person Please do [xprose]");
    assert_eq!(
        blocks[1],
        "agent Thought for 1s, called demo (ctrl+o to expand) / That is the row."
    );

    for row in [
        reply(&format!("Thinking for 1s, calling demo… {HINT}")),
        reply(&format!("Thinking for 1s, calling demo… {MUTED}{HINT}{RESET}")),
    ] {
        let blocks = summary(&screen(&[row]));
        assert!(
            blocks[1].starts_with("agent Thinking for 1s, calling demo…"),
            "{blocks:?}"
        );
    }
}

#[test]
fn a_message_of_the_person_with_the_same_words_stays_the_message() {
    let band = "\x1b[48;2;50;50;50m";
    let words = format!("Thought for 1s, called demo {HINT}");
    let message = [
        format!("{MUTED}{band}❯ {WHITE}{words}   {RESET}"),
        format!("{band}  {WHITE}                              {RESET}"),
        format!("{band}  {WHITE}{words}   {RESET}"),
        String::new(),
        reply("Yes."),
    ];
    let blocks = summary(&screen(&message));
    assert!(blocks.iter().all(|block| !block.starts_with("tool")), "{blocks:?}");
    assert_eq!(blocks.join("\n").matches("called demo").count(), 2, "{blocks:?}");
}

#[test]
fn a_screen_without_styles_keeps_the_row_as_text() {
    let blocks = summary(&format!(
        "❯ Look at the beds\n\n  Thought for 1s, called demo {HINT}\n\n● Done.\n"
    ));
    assert!(blocks.iter().all(|block| !block.starts_with("tool")), "{blocks:?}");
}

#[test]
fn the_why_row_shows_the_message_without_the_activity_row() {
    for (text, active) in [(MARKER, true), (BLANK, true), (DONE, false), (NOT_RUN, false)] {
        let why = derive_why_summary(&document(text), active);
        let asks: Vec<&str> = why.asks.iter().map(|ask| ask.text.as_str()).collect();
        assert_eq!(asks, ["Please do [xmixed]"]);
    }
}

#[test]
fn a_page_of_older_history_has_the_same_tool_row() {
    let joined = [
        done("Thought for 1m 5s, read 2 files, called demo · 1"),
        done(&format!("failed {HINT}")),
    ];
    let mut rows = joined.to_vec();
    rows.extend([String::new(), reply("The beds are dry."), String::new()]);
    let turn = screen(&rows);
    let turn: Vec<&str> = turn.lines().take(rows.len() + 2).collect();
    let text = [turn.join("\n"), screen(&joined)].join("\n");
    let source = lines(&text);
    let expected = [
        "person Look at the beds",
        "tool Read [2 files, called demo · 1 failed] []",
        "agent The beds are dry.",
    ];

    let (older, newer) = source.lines.split_at(turn.len());
    let older = TerminalLines {
        base_line: 0,
        lines: older.to_vec(),
    };
    let page = parse_older_history_page(AgentKind::Claude, &older, newer.first(), turn.len() as u64);
    assert_eq!(blocks_of(page.document()), expected);

    let whole = build(AgentKind::Claude, &source, None);
    assert_eq!(blocks_of(&whole)[..3], expected);
    assert_eq!(blocks_of(&whole)[3..], expected[..2]);
    assert_eq!(
        IncrementalDocumentBuilder::new(AgentKind::Claude).build(&source),
        &whole
    );
    for page_lines in 1..=source.lines.len() {
        let paged = build_paged_history(AgentKind::Claude, &source, page_lines);
        assert_eq!(blocks_of(&paged), blocks_of(&whole), "{page_lines} lines in a page");
    }
}

#[test]
fn a_stop_below_the_row_is_the_stop_of_a_tool() {
    let stop = format!("{MUTED}  ⎿ \u{a0}Interrupted · What should Claude do instead?{RESET}");
    let kind = |row: String| {
        let source = lines(&screen(&[row, stop.clone()]));
        extract_interrupt_marker(AgentKind::Claude, &source).map(|marker| marker.kind)
    };
    let joined = done(&format!("Thought for 1s, called demo {HINT}"));
    assert_eq!(kind(joined), Some(InterruptMarkerKind::ToolInterrupted));
    // The same words in a reply are not a tool.
    assert_eq!(kind(reply(&format!("Thinking for 1s, calling demo… {HINT}"))), None);
}
