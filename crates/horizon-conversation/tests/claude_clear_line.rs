//! The line of a clear in a Claude Code conversation (CONV-69, CONV-334).
//!
//! The rows above a clear stay in the conversation. The clear is one line at
//! the row that Horizon marked, and no rule pairs a row above it with a row
//! below it. Text is never a clear.

#[path = "common/clear_mark.rs"]
mod clear_mark;

use clear_mark::{MARK, marked_lines};
use horizon_conversation::document::{IncrementalDocumentBuilder, build};
use horizon_conversation::reader::{ReaderLimits, TerminalLines};
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, Node};

const CLEARED: &str = "Conversation cleared";
const COMPACTED: &str = "Conversation compacted";

fn input(rows: &[String]) -> TerminalLines {
    marked_lines(0, rows)
}

fn read(rows: &[String]) -> ConversationDocument {
    let doc = build(AgentKind::Claude, &input(rows), None);
    assert_eq!(doc.validate(), Ok(()));
    doc
}

fn turn(prompt: &str, answer: &str) -> Vec<String> {
    vec![
        format!("❯ {prompt}"),
        String::new(),
        format!("● {answer}"),
        String::new(),
    ]
}

fn finished_turn(prompt: &str, answer: &str, footer: &str) -> Vec<String> {
    let mut rows = turn(prompt, answer);
    rows.extend([format!("✻ {footer}"), String::new()]);
    rows
}

fn banner() -> Vec<String> {
    vec![
        "\x1b[38;5;209m ▐▛███▛█\x1b[39m   Claude Code v2.1.99".to_owned(),
        "\x1b[38;5;209m▝▜█████▛\x1b[39m  Opus 5.5 · Claude Max".to_owned(),
        "\x1b[38;5;209m ▝▝\x1b[39m   \x1b[38;5;209m▝▝\x1b[39m   \x1b[38;2;153;153;153m/work/dock\x1b[39m".to_owned(),
        String::new(),
    ]
}

/// The marked row and the logo of the new session.
fn clear() -> Vec<String> {
    let mut rows = vec![MARK.to_owned()];
    rows.extend(banner());
    rows
}

/// The row that shows the command. It proves nothing.
fn command() -> Vec<String> {
    vec!["\x1b[38;5;250m❯ /clear\x1b[0m".to_owned(), String::new()]
}

fn compact() -> Vec<String> {
    let mut rows = banner();
    rows.extend([
        "\x1b[38;2;153;153;153m∷\x1b[39m \x1b[3m\x1b[38;2;153;153;153mConversation compacted (ctrl+o to see the history)\x1b[0m".to_owned(),
        String::new(),
    ]);
    rows
}

fn join(parts: &[Vec<String>]) -> Vec<String> {
    parts.concat()
}

fn text(nodes: &[Node]) -> String {
    format!("{nodes:?}")
}

/// One short name for each block: `P`, `A`, `T` or the divider label, with the
/// words that the block must hold.
fn outline(doc: &ConversationDocument, words: &[&str]) -> Vec<String> {
    doc.blocks
        .iter()
        .map(|block| {
            let (name, body) = match &block.body {
                BlockBody::Person(nodes) => ("P", text(nodes)),
                BlockBody::Agent(nodes) => ("A", text(nodes)),
                BlockBody::Divider(label) => return label.clone(),
                other => ("T", format!("{other:?}")),
            };
            let found: Vec<&str> = words.iter().copied().filter(|word| body.contains(word)).collect();
            format!("{name} {}", found.join("+"))
        })
        .collect()
}

#[test]
fn the_older_turns_stay_above_the_clear_line() {
    let rows = join(&[
        turn("Name the tide", "High tide."),
        clear(),
        turn("Name the wind", "West wind."),
    ]);
    let doc = read(&rows);
    assert_eq!(
        outline(&doc, &["tide", "wind"]),
        ["P tide", "A tide", CLEARED, "P wind", "A wind"]
    );
    let clear_row = rows.iter().position(|row| row == MARK).expect("clear row");
    assert_eq!(doc.blocks[2].id.line(), clear_row as u64, "the line has its own row");
}

#[test]
fn two_clears_give_two_lines() {
    let doc = read(&join(&[
        turn("Name the tide", "High tide."),
        clear(),
        turn("Name the wind", "West wind."),
        clear(),
        turn("Name the wave", "Long wave."),
    ]));
    assert_eq!(
        outline(&doc, &["tide", "wind", "wave"]),
        [
            "P tide", "A tide", CLEARED, "P wind", "A wind", CLEARED, "P wave", "A wave"
        ]
    );
}

#[test]
fn nothing_collapses_across_a_clear() {
    // The same turn with the same footer on both sides, as a redraw has it.
    let same = finished_turn("Name the tide", "High tide.", "Worked for 1s · done 1:10 AM");
    let doc = read(&join(&[same.clone(), clear(), same.clone()]));
    assert_eq!(
        outline(&doc, &["tide"]),
        ["P tide", "A tide", CLEARED, "P tide", "A tide"]
    );

    // A cut turn above the clear is no older copy of the complete turn below.
    let doc = read(&join(&[
        vec!["❯ Name the tide".to_owned(), String::new()],
        clear(),
        same,
    ]));
    assert_eq!(outline(&doc, &["tide"]), ["P tide", CLEARED, "P tide", "A tide"]);
}

#[test]
fn equal_sessions_keep_their_own_clear_lines() {
    // Also with equal footers: Claude Code never prints a mark again.
    let same = finished_turn("Name the tide", "High tide.", "Worked for 1s · done 1:10 AM");
    let later = finished_turn("Name the tide", "High tide.", "Worked for 1s · done 1:12 AM");
    for second in [&same, &later] {
        let doc = read(&join(&[clear(), same.clone(), clear(), second.clone()]));
        assert_eq!(
            outline(&doc, &["tide"]),
            [CLEARED, "P tide", "A tide", CLEARED, "P tide", "A tide"]
        );
    }
}

#[test]
fn two_clears_with_no_turn_between_them_give_one_line() {
    let rows = join(&[turn("Name the tide", "High tide."), clear(), clear()]);
    let doc = read(&rows);
    assert_eq!(outline(&doc, &["tide"]), ["P tide", "A tide", CLEARED]);
    let last = rows.iter().rposition(|row| row == MARK).expect("mark");
    assert_eq!(doc.blocks[2].id.line(), last as u64, "the later clear has the line");
}

#[test]
fn an_open_fence_ends_at_the_clear() {
    let mut open = vec![
        "❯ Show the tide".to_owned(),
        "● Start of the tide code:".to_owned(),
        "  ```rust".to_owned(),
        "  let tide = 1;".to_owned(),
        String::new(),
    ];
    open.extend(clear());
    let doc = read(&open);
    assert_eq!(outline(&doc, &["tide"]), ["P tide", "A tide", CLEARED]);
    open.extend(turn("Name the wind", "West wind."));
    let doc = read(&open);
    assert_eq!(
        outline(&doc, &["tide", "wind"]),
        ["P tide", "A tide", CLEARED, "P wind", "A wind"]
    );
}

#[test]
fn the_status_of_the_old_session_ends_at_the_clear() {
    let mut rows = turn("Name the tide", "High tide.");
    rows.extend(["✻ Worked for 3s · done 1:10 AM".to_owned(), String::new()]);
    assert!(read(&rows).status.is_some());
    rows.extend(clear());
    let doc = read(&rows);
    assert_eq!(outline(&doc, &["tide"]), ["P tide", "A tide", CLEARED]);
    assert_eq!(doc.status, None, "a new session has no status yet");
}

#[test]
fn a_compact_in_an_older_session_keeps_its_own_line() {
    let doc = read(&join(&[
        turn("Name the tide", "High tide."),
        compact(),
        turn("Name the wind", "West wind."),
        clear(),
        turn("Name the wave", "Long wave."),
    ]));
    assert_eq!(
        outline(&doc, &["tide", "wind", "wave"]),
        [
            "P tide", "A tide", COMPACTED, "P wind", "A wind", CLEARED, "P wave", "A wave"
        ]
    );
}

#[test]
fn a_compact_of_a_long_session_has_no_logo_and_is_no_clear() {
    let command = vec![
        "\x1b[38;2;168;168;168m\x1b[48;2;50;50;50m❯ \x1b[38;2;255;255;255m/compact\x1b[0m".to_owned(),
        "\x1b[38;2;168;168;168m  ⎿  Compacted (ctrl+o to see full summary)\x1b[0m".to_owned(),
        String::new(),
    ];
    let doc = read(&join(&[
        turn("Name the tide", "High tide."),
        command,
        turn("Name the wind", "West wind."),
    ]));
    assert_eq!(
        outline(&doc, &["tide", "wind"]),
        ["P tide", "A tide", COMPACTED, "P wind", "A wind"]
    );
}

#[test]
fn text_gives_no_clear_line() {
    let old = turn("Name the tide", "High tide.");
    let new = turn("Name the wind", "West wind.");
    let queued = vec![
        "❯ /clear".to_owned(),
        "  ⎿  Queued · ctrl+enter to send now".to_owned(),
        String::new(),
    ];
    let quoted = vec![
        "❯ What does it do?".to_owned(),
        "● Type this:".to_owned(),
        "  ❯ /clear".to_owned(),
    ];
    for rows in [
        join(&[old.clone(), banner(), new.clone()]),
        join(&[old.clone(), compact(), new.clone()]),
        join(&[old.clone(), banner(), command(), new.clone()]),
        join(&[old.clone(), banner(), queued.clone()]),
        join(&[old.clone(), banner(), queued, new.clone()]),
        join(&[old.clone(), quoted]),
    ] {
        let doc = read(&rows);
        assert!(!doc.has_clear_divider(), "{:?}", outline(&doc, &["tide", "wind"]));
        assert_eq!(outline(&doc, &["tide"])[..2], ["P tide", "A tide"]);
    }

    // The words of the marked row without the mark.
    let rows = join(&[old, vec![MARK.to_owned(), String::new()], banner(), new]);
    let doc = build(AgentKind::Claude, &TerminalLines::from_raw_lines(0, &rows), None);
    assert!(!doc.has_clear_divider(), "{:?}", outline(&doc, &["tide", "wind"]));
}

#[test]
fn a_queued_or_quoted_command_gives_no_line_beside_a_true_one() {
    let start = join(&[
        turn("Name the tide", "High tide."),
        clear(),
        turn("Name the wind", "West wind."),
    ]);
    let queued = vec![
        "❯ /clear".to_owned(),
        "  ⎿  Queued · ctrl+enter to send now".to_owned(),
        String::new(),
    ];
    let quoted = turn("What does it do?", "Type this:\n  ❯ /clear\n    Conversation cleared");
    let quoted: Vec<String> = quoted
        .iter()
        .flat_map(|row| row.split('\n').map(str::to_owned))
        .collect();
    for tail in [
        queued.clone(),
        join(&[banner(), queued.clone()]),
        join(&[banner(), queued, turn("Name the wave", "Long wave.")]),
        quoted.clone(),
        join(&[banner(), quoted]),
        join(&[banner(), command()]),
    ] {
        let doc = read(&join(&[start.clone(), tail]));
        let outline = outline(&doc, &["tide", "wind"]);
        assert_eq!(outline[..5], ["P tide", "A tide", CLEARED, "P wind", "A wind"]);
        assert!(!outline[5..].contains(&CLEARED.to_owned()), "{outline:?}");
    }
}

#[test]
fn a_mark_in_a_codex_terminal_gives_no_line() {
    let doc = build(AgentKind::Codex, &input(&join(&[clear(), clear()])), None);
    assert!(!doc.has_clear_divider());
}

#[test]
fn the_command_of_a_named_clear_is_no_message() {
    for command in ["❯ /clear morning notes", "❯ /clear", "❯ /new", "❯ /reset"] {
        let doc = read(&join(&[
            turn("Name the tide", "High tide."),
            clear(),
            vec![command.to_owned(), String::new()],
            turn("Name the wind", "West wind."),
        ]));
        assert_eq!(
            outline(&doc, &["tide", "wind"]),
            ["P tide", "A tide", CLEARED, "P wind", "A wind"],
            "{command}"
        );
    }
}

#[test]
fn an_incremental_build_equals_one_build_while_the_clear_leaves_the_window() {
    let mut rows = join(&[
        turn("Name the tide", "High tide."),
        clear(),
        turn("Name the wind", "West wind."),
    ]);
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Claude);
    let mut seen_with_line = 0;
    for step in 0..ReaderLimits::MAX_PARSED_LINES / 4 + 20 {
        let doc = builder.build(&input(&rows)).clone();
        let one = read(&rows);
        assert_eq!(doc.blocks, one.blocks, "step {step}");
        seen_with_line += usize::from(doc.has_clear_divider());
        rows.extend(turn(&format!("Check {step}"), &format!("Done {step}.")));
    }
    assert!(seen_with_line > 400, "the line stays while its row is in the window");
    assert!(!read(&rows).has_clear_divider());
}
