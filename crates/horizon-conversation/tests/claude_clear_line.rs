//! The line of a clear in a Claude Code conversation (CONV-69, CONV-334).
//!
//! The rows above `/clear` stay in the conversation. The clear is one line at
//! its own row, and no rule pairs a row above it with a row below it.

use horizon_conversation::document::{IncrementalDocumentBuilder, build};
use horizon_conversation::reader::{ReaderLimits, TerminalLines};
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, Node};

const CLEARED: &str = "Conversation cleared";
const COMPACTED: &str = "Conversation compacted";

fn input(rows: &[String]) -> TerminalLines {
    TerminalLines::from_raw_lines(0, rows)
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

fn clear() -> Vec<String> {
    let mut rows = banner();
    rows.extend(["\x1b[38;5;250m❯ /clear\x1b[0m".to_owned(), String::new()]);
    rows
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
    let clear_row = rows.iter().position(|row| row.contains("/clear")).expect("clear row");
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
fn a_session_that_repeats_a_prompt_keeps_its_own_clear_line() {
    // Two clears, and the person asks the same after each one. The footers
    // tell two sessions from one session that was printed again.
    let doc = read(&join(&[
        clear(),
        finished_turn("Name the tide", "High tide.", "Worked for 1s · done 1:10 AM"),
        clear(),
        finished_turn("Name the tide", "High tide.", "Worked for 1s · done 1:12 AM"),
    ]));
    assert_eq!(
        outline(&doc, &["tide"]),
        [CLEARED, "P tide", "A tide", CLEARED, "P tide", "A tide"]
    );
}

#[test]
fn a_session_that_is_printed_again_after_a_resize_has_one_clear_line() {
    let session = finished_turn("Name the wind", "West wind.", "Worked for 1s · done 1:10 AM");
    let doc = read(&join(&[
        turn("Name the tide", "High tide."),
        clear(),
        session.clone(),
        clear(),
        session,
        turn("Name the wave", "Long wave."),
    ]));
    assert_eq!(
        outline(&doc, &["tide", "wind", "wave"]),
        ["P tide", "A tide", CLEARED, "P wind", "A wind", "P wave", "A wave"]
    );
}

#[test]
fn two_clears_with_no_turn_between_them_give_one_line() {
    let doc = read(&join(&[turn("Name the tide", "High tide."), clear(), clear()]));
    assert_eq!(outline(&doc, &["tide"]), ["P tide", "A tide", CLEARED]);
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
fn a_banner_without_a_clear_row_gives_no_clear_line() {
    for rows in [
        join(&[
            turn("Name the tide", "High tide."),
            banner(),
            turn("Name the wind", "West wind."),
        ]),
        join(&[
            turn("Name the tide", "High tide."),
            compact(),
            turn("Name the wind", "West wind."),
        ]),
        join(&[
            turn("Name the tide", "High tide."),
            vec![
                "❯ What does it do?".to_owned(),
                "● Type this:".to_owned(),
                "  ❯ /clear".to_owned(),
            ],
        ]),
    ] {
        let doc = read(&rows);
        assert!(!doc.has_clear_divider(), "{:?}", outline(&doc, &["tide", "wind"]));
        assert_eq!(outline(&doc, &["tide"])[..2], ["P tide", "A tide"]);
    }
}

/// The rows that the stand-in script of the procedure CV-334 prints.
#[test]
fn the_stand_in_of_the_procedure_gives_both_lines() {
    let banner = || {
        [
            "\x1b[38;5;209m ▐▛███▛█   Claude Code v2.1.99\x1b[0m",
            "\x1b[38;5;209m▝▜██████▀  Opus 5.5 · Claude Max\x1b[0m",
            "\x1b[38;5;209m ▝▝   ▝▝   Orchard\x1b[0m",
            "",
        ]
        .map(str::to_owned)
        .to_vec()
    };
    let row = |row: &str| vec![row.to_owned(), String::new()];
    let before = join(&[
        banner(),
        turn("Old question 1", "Old answer 1"),
        turn("Old question 2", "Old answer 2"),
    ]);
    let cleared = join(&[
        before.clone(),
        banner(),
        row("\x1b[38;5;250m❯ /clear\x1b[0m"),
        turn("New question", "New answer"),
    ]);
    let compacted = join(&[
        cleared.clone(),
        banner(),
        row("\x1b[38;5;246m∷ \x1b[3mConversation compacted\x1b[0m"),
        turn("Last question", "Last answer"),
    ]);
    let words = ["1", "2", "New", "Last"];
    let old = ["P 1", "A 1", "P 2", "A 2"];
    let new = ["P New", "A New"];
    assert_eq!(outline(&read(&before), &words), old);
    assert_eq!(outline(&read(&cleared), &words), [&old[..], &[CLEARED], &new].concat());
    assert_eq!(
        outline(&read(&compacted), &words),
        [&old[..], &[CLEARED], &new, &[COMPACTED, "P Last", "A Last"]].concat()
    );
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
