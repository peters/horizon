//! Reports of teammate agents when the space after the name has the style of the name.
//!
//! Claude Code 2.1.353 to 2.1.358 has two renderers. One moves the cursor over
//! the space, and `agent_reports` has its rows. The other writes the space in
//! the bold colored name. The rows here have the paint of the second renderer.
//! All names and texts are synthetic. The failed and the interrupted agent were
//! not recorded: their rows have the same paint, with the words of the program.
//!
//! The reader proves the paint, and the document reads the name. Each of them
//! needs its own rule for the space. These tests need both. The unit tests in
//! `reader/claude/agent_report.rs` and `document/agent_report.rs` examine one
//! of them alone.

use horizon_conversation::document::{IncrementalDocumentBuilder, agent_report_tool_call, build, build_paged_document};
use horizon_conversation::reader::{TerminalLine, TerminalLines};
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, InlineStyle, Node};

const PROMPT: &str = "\x1b[48;2;50;50;50;38;2;168;168;168m❯ \x1b[38;2;255;255;255mCheck the harbour.\x1b[39m    \x1b[m";
const FINISHED: &str = "\x1b[38;2;78;186;101m● \x1b[mTeammate \x1b[38;2;106;155;204;1m@buoy-reader \x1b[mfinished";
const REPORT: &str = "  \x1b[38;2;168;168;168mAll buoys answer.\x1b[m";
const REPORT_BULLET: &str = "\x1b[38;2;78;186;101m●";
/// The bullet of a reply: the reader does not take its row as a report.
const REPLY_BULLET: &str = "\x1b[38;2;255;255;255m●";

fn fixture(change: impl Fn(&str) -> String) -> TerminalLines {
    let raw = include_str!("fixtures/program-notices/claude-agent-reports-styled-space.txt");
    let lines = raw
        .lines()
        .map(|line| TerminalLine::from_raw(&change(&line.replace("\\x1b", "\x1b"))))
        .collect();
    TerminalLines { base_line: 0, lines }
}

fn read(lines: &TerminalLines) -> ConversationDocument {
    build(AgentKind::Claude, lines, None)
}

fn document(rows: &[&str]) -> ConversationDocument {
    let mut lines = vec![PROMPT, ""];
    lines.extend(rows);
    read(&TerminalLines::from_raw_lines(0, lines))
}

/// The name of each agent and the text of its report, as a client gets them.
fn events(doc: &ConversationDocument) -> Vec<(String, String)> {
    doc.blocks
        .iter()
        .filter_map(|block| agent_report_tool_call(&block.body))
        .map(|call| (call.argument, call.preview.join("\n")))
        .collect()
}

/// The text and the visible style of each run of agent text, block by block.
fn agent_runs(doc: &ConversationDocument) -> Vec<Vec<(String, u8)>> {
    doc.blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::Agent(nodes) => Some(nodes),
            _ => None,
        })
        .map(|nodes| {
            let runs = nodes.iter().flat_map(|node| match node {
                Node::Paragraph(runs) => runs.iter(),
                other => panic!("not a paragraph: {other:#?}"),
            });
            runs.map(|run| (run.text.clone(), run.style.bits())).collect()
        })
        .collect()
}

#[test]
fn a_client_gets_the_name_without_the_space() {
    let expected = [
        (
            "@buoy-reader",
            "The buoy table is complete. All twelve buoys answer, and the slowest answer takes two seconds…",
        ),
        ("@tide-clock", "[lane tide] done | title: Tables…"),
        ("@chart-keeper", ""),
    ]
    .map(|(name, text)| (name.to_owned(), text.to_owned()));

    let lines = fixture(str::to_owned);
    assert_eq!(events(&read(&lines)), expected);
    for page_size in [10, 20, 512] {
        let paged = build_paged_document(AgentKind::Claude, &lines, page_size).to_document();
        assert_eq!(events(&paged), expected, "pages of {page_size} rows");
    }

    let space_outside = fixture(|line| line.replace(" \x1b[mfinished", "\x1b[m finished"));
    assert_ne!(space_outside, lines);
    assert_eq!(events(&read(&space_outside)), expected);
}

#[test]
fn a_line_break_can_take_the_place_of_the_space() {
    let header = FINISHED.strip_suffix(" \x1b[mfinished").expect("a styled space");
    for name_end in ["\x1b[m", " \x1b[m"] {
        let doc = document(&[&format!("{header}{name_end}"), "  finished", REPORT]);
        assert_eq!(
            events(&doc),
            [("@buoy-reader".to_owned(), "All buoys answer.".to_owned())],
            "{name_end:?}"
        );
    }
}

#[test]
fn a_row_with_another_wrong_part_stays_text() {
    let row = |from: &str, to: &str| {
        let changed = FINISHED.replace(from, to);
        assert_ne!(changed, FINISHED, "{from:?} is not in the row");
        changed
    };
    for (what, changed) in [
        ("space in the name", row("@buoy-reader", "@buoy reader")),
        (
            "space between two colors of the name",
            row("@buoy-reader", "@buoy \x1b[38;2;22;163;74;1mreader"),
        ),
        (
            "space before the name",
            row("Teammate \x1b[38;2;106;155;204;1m", "Teammate\x1b[38;2;106;155;204;1m "),
        ),
        ("name that is not bold", row("204;1m", "204m")),
        ("name in the text color", row("38;2;106;155;204;1m", "1m")),
        (
            "name first",
            row(
                "Teammate \x1b[38;2;106;155;204;1m@buoy-reader \x1b[m",
                "\x1b[38;2;106;155;204;1m@buoy-reader \x1b[mTeammate ",
            ),
        ),
        (
            "finished first",
            row(" \x1b[mfinished", " \x1b[m").replace("Teammate ", "finished Teammate "),
        ),
        ("styled outcome", row(" \x1b[mfinished", " finished\x1b[m")),
        ("bullet of a reply", row(REPORT_BULLET, REPLY_BULLET)),
    ] {
        let doc = document(&[&changed, REPORT]);
        assert_eq!(events(&doc), [], "{what}: {:#?}", doc.blocks);
        let text = agent_runs(&doc)
            .concat()
            .iter()
            .map(|run| run.0.as_str())
            .collect::<String>();
        assert!(
            text.contains("finished") && text.contains("All buoys answer."),
            "{what}: {text}"
        );
    }
}

#[test]
fn the_desktop_shows_the_same_runs_as_before() {
    let bold = InlineStyle::BOLD.bits();
    let plain = InlineStyle::NONE.bits();
    let one = agent_runs(&document(&[FINISHED, REPORT]));
    let visible: Vec<(&str, u8)> = one[0].iter().map(|run| (run.0.as_str(), run.1 & 0x7f)).collect();
    assert_eq!(
        visible,
        [
            ("Teammate ", plain),
            ("@buoy-reader ", bold),
            ("finished All buoys answer.", plain),
        ]
    );

    // A reply is never a report. Its text has the default color here, because
    // two muted rows of a reply look like code.
    let as_reply = |line: &str| {
        line.replace(REPORT_BULLET, REPLY_BULLET)
            .replace("  \x1b[38;2;168;168;168m", "  ")
    };
    let without_mark = |lines: &TerminalLines| {
        let mut blocks = agent_runs(&read(lines));
        blocks.iter_mut().flatten().for_each(|run| run.1 &= 0x7f);
        blocks
    };
    assert_eq!(without_mark(&fixture(str::to_owned)), without_mark(&fixture(as_reply)));
}

#[test]
fn the_rows_of_an_ended_agent_are_never_a_code_block() {
    let row = |bullet: &str, end: &str| {
        FINISHED
            .replace("78;186;101", bullet)
            .replace("\x1b[mfinished", &format!("\x1b[m{end}"))
    };
    let failed = "failed\x1b[38;2;168;168;168m: the plan has no depth for the north\x1b[m";
    for (what, header, count) in [
        ("finished", FINISHED.to_owned(), 1),
        ("failed", row("255;107;128", failed), 0),
        ("interrupted", row("255;193;7", "was interrupted"), 0),
    ] {
        let rows = [
            PROMPT,
            "",
            "\x1b[38;2;255;255;255m● \x1b[mThe agents work now.",
            "",
            &header,
            "  \x1b[38;2;168;168;168mAll buoys answer, and the slowest\x1b[m",
            "  \x1b[38;2;168;168;168manswer takes two seconds.\x1b[m",
            "",
            "\x1b[38;2;255;255;255m● \x1b[mNoted.",
        ];
        let doc = read(&TerminalLines::from_raw_lines(0, rows));
        // `agent_runs` stops the test at each node that is not a paragraph.
        let runs = agent_runs(&doc);
        assert_eq!(runs.len(), 3, "{what}: {:#?}", doc.blocks);
        assert_eq!(events(&doc).len(), count, "{what}");

        let mut builder = IncrementalDocumentBuilder::new(AgentKind::Claude);
        for end in 1..rows.len() {
            builder.build(&TerminalLines::from_raw_lines(0, &rows[..end]));
        }
        let last = builder.build(&TerminalLines::from_raw_lines(0, rows));
        assert_eq!(last.blocks, doc.blocks, "{what}");
    }
}

/// A thinking row without a call is in no block (`CONV-326`), so it changes no
/// report above or below it. The marker of a thinking that works is muted, also
/// in the frame that shows a space.
#[test]
fn a_thinking_row_beside_a_report_changes_nothing() {
    const HINT: &str = "\x1b[38;2;168;168;168m(ctrl+o to expand)\x1b[m";
    let report = |text: &str| ("@buoy-reader".to_owned(), text.to_owned());
    for thinking in [
        format!("  \x1b[38;2;168;168;168mThought for \x1b[1m5s\x1b[22m {HINT}"),
        format!("\x1b[38;2;168;168;168m●\x1b[m Thinking for \x1b[1m5s\x1b[m… {HINT}"),
        format!("\x1b[38;2;168;168;168m \x1b[m Thinking for \x1b[1m5s\x1b[m… {HINT}"),
    ] {
        for (rows, expected) in [
            (vec![FINISHED, REPORT, "", &thinking], vec![report("All buoys answer.")]),
            (vec![FINISHED, "", &thinking], vec![report("")]),
            (vec![&thinking, "", FINISHED, REPORT], vec![report("All buoys answer.")]),
            (
                vec![FINISHED, REPORT, "", &thinking, "", FINISHED, REPORT],
                vec![report("All buoys answer."), report("All buoys answer.")],
            ),
        ] {
            let mut lines = vec![PROMPT, ""];
            lines.extend(rows);
            lines.extend(["", "\x1b[38;2;255;255;255m● \x1b[mNoted."]);
            let mut builder = IncrementalDocumentBuilder::new(AgentKind::Claude);
            for end in 1..lines.len() {
                builder.build(&TerminalLines::from_raw_lines(0, &lines[..end]));
            }
            let doc = read(&TerminalLines::from_raw_lines(0, &lines));
            assert_eq!(
                builder.build(&TerminalLines::from_raw_lines(0, &lines)).blocks,
                doc.blocks
            );
            assert_eq!(events(&doc), expected, "{lines:#?}");
            assert_eq!(doc.blocks.len(), expected.len() + 2, "{:#?}", doc.blocks);
        }
    }
}
