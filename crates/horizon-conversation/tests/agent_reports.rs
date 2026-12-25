//! Reports of finished teammate agents in a Claude Code transcript (`CONV-195`).
//!
//! The rows have the shape and the colors of Claude Code 2.1.358. All names and
//! texts are synthetic.

use horizon_conversation::document::{
    IncrementalDocumentBuilder, agent_report_from_tool_calls, agent_report_tool_call, build,
};
use horizon_conversation::reader::{TerminalLine, TerminalLines};
use horizon_conversation::{
    AGENT_REPORT_TOOL_NAME, AgentKind, Block, BlockBody, ConversationDocument, InlineStyle, Node, ToolCall,
    derive_why_summary, is_background_notice_tool_call,
};

const PROMPT: &str =
    "\x1b[38;2;168;168;168m\x1b[48;2;50;50;50m❯ \x1b[38;2;255;255;255mCheck the harbour.\x1b[39m\x1b[49m";
const FINISHED: &str =
    "\x1b[38;2;78;186;101m●\x1b[39m Teammate \x1b[1m\x1b[38;2;87;105;247m@buoy-reader\x1b[0m finished";
const REPORT: &str = "  \x1b[38;2;168;168;168mAll buoys answer.\x1b[39m";

/// The bullet of a reply: the program did not write such a row, so it gets no mark.
const REPLY_BULLET: &str = "\x1b[38;2;255;255;255m●";
const REPORT_BULLET: &str = "\x1b[38;2;78;186;101m●";

fn document(rows: &[&str]) -> ConversationDocument {
    let mut lines = vec![PROMPT, ""];
    lines.extend(rows);
    build(AgentKind::Claude, &TerminalLines::from_raw_lines(0, lines), None)
}

fn fixture(change: impl Fn(&str) -> String) -> ConversationDocument {
    let raw = include_str!("fixtures/program-notices/claude-agent-reports.txt");
    let lines = raw
        .lines()
        .map(|line| TerminalLine::from_raw(&change(&line.replace("\\x1b", "\x1b"))))
        .collect();
    build(AgentKind::Claude, &TerminalLines { base_line: 0, lines }, None)
}

fn reports(doc: &ConversationDocument) -> Vec<ToolCall> {
    doc.blocks
        .iter()
        .filter_map(|block| agent_report_tool_call(&block.body))
        .collect()
}

/// The blocks without the mark, as another device or an older program holds them.
fn unmarked(doc: &ConversationDocument) -> Vec<Block> {
    let mut blocks = doc.blocks.clone();
    for block in &mut blocks {
        if let BlockBody::Agent(nodes) = &mut block.body
            && let Some(Node::Paragraph(runs)) = nodes.first_mut()
        {
            runs[0].style = InlineStyle::from_bits_truncate(runs[0].style.bits());
        }
    }
    blocks
}

/// The text of all agent blocks, with one space between words.
fn agent_text(doc: &ConversationDocument) -> String {
    let bodies: Vec<String> = doc
        .blocks
        .iter()
        .filter(|block| matches!(block.body, BlockBody::Agent(_)))
        .map(|block| format!("{:?}", block.body))
        .collect();
    bodies
        .join(" ")
        .replace("\\n", " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn assert_stays_a_reply(what: &str, rows: &[&str]) {
    let doc = document(rows);
    assert!(reports(&doc).is_empty(), "{what}: became a report: {:#?}", doc.blocks);
    let text = agent_text(&doc);
    assert!(
        text.contains("buoy-reader") && text.contains("finished"),
        "{what}: lost its words: {text}"
    );
}

#[test]
fn a_client_gets_the_name_and_the_text_of_each_finished_agent() {
    let doc = fixture(str::to_owned);
    let found = reports(&doc);
    let found: Vec<(&str, Vec<&str>)> = found
        .iter()
        .map(|call| {
            (
                call.argument.as_str(),
                call.preview.iter().map(String::as_str).collect(),
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            (
                "@buoy-reader",
                vec!["The buoy table is complete. All twelve buoys answer, and the slowest answer takes two seconds…"]
            ),
            ("@tide-clock", vec!["[lane tide] done | title: Tables…"]),
            (
                "@harbour-light-and-signal-survey-of-the-tide-pool-project",
                vec!["The lights are in order."]
            ),
            ("@chart-keeper", vec![]),
        ]
    );
    assert!(
        reports(&doc).iter().all(|call| !is_background_notice_tool_call(call)),
        "a client separates a report from a finished command by the name of the event"
    );
}

#[test]
fn a_document_holds_a_report_as_the_same_agent_text_as_a_reply() {
    // Two muted rows of a reply look like code, so the reply has the default color.
    let as_reply = |line: &str| {
        line.replace(REPORT_BULLET, REPLY_BULLET)
            .replace("  \x1b[38;2;168;168;168m", "  ")
    };
    let three = fixture(str::to_owned);
    assert_eq!(unmarked(&three), fixture(as_reply).blocks);
    assert!(!three.blocks.iter().any(|b| matches!(b.body, BlockBody::ToolRun(_))));
    assert_eq!(
        derive_why_summary(&three, false),
        derive_why_summary(&fixture(as_reply), false),
        "the summary of the conversation does not change"
    );

    let one = document(&[FINISHED, REPORT]);
    assert_eq!(reports(&one).len(), 1);
    assert_eq!(unmarked(&one), document(&[&as_reply(FINISHED), REPORT]).blocks);
}

#[test]
fn an_event_gives_the_agent_text_of_the_document_again() {
    let styled = document(&[
        FINISHED,
        "  \x1b[38;2;168;168;168m## All **lights** report `state`, see [table](https://example.com/t) or https://example.com/a. 2 * 3 * 4. See /tmp/tide.png.\x1b[39m",
    ]);
    let without_text = document(&[FINISHED]);
    for doc in [&document(&[FINISHED, REPORT]), &styled, &without_text] {
        let [call] = &reports(doc)[..] else {
            panic!("not one report: {:#?}", doc.blocks);
        };
        let body = agent_report_from_tool_calls(std::slice::from_ref(call));
        assert_eq!(body.as_ref(), doc.blocks.last().map(|block| &block.body));
    }
    // Another device does not get the row breaks of the terminal.
    for call in reports(&fixture(str::to_owned)) {
        let body = agent_report_from_tool_calls(std::slice::from_ref(&call)).expect("a report");
        assert_eq!(agent_report_tool_call(&body), Some(call));
    }
}

#[test]
fn calls_of_another_form_stay_a_tool_run() {
    let call = |name: &str, argument: &str, preview: &[&str]| ToolCall {
        name: name.to_owned(),
        argument: argument.to_owned(),
        preview: preview.iter().map(|&line| line.to_owned()).collect(),
    };
    let good = call(AGENT_REPORT_TOOL_NAME, "@tide", &["Done."]);
    assert!(agent_report_from_tool_calls(std::slice::from_ref(&good)).is_some());
    for calls in [
        vec![],
        vec![good.clone(), good],
        vec![call("Background", "@tide", &["Done."])],
        vec![call(AGENT_REPORT_TOOL_NAME, "", &["Done."])],
        vec![call(AGENT_REPORT_TOOL_NAME, "@", &["Done."])],
        vec![call(AGENT_REPORT_TOOL_NAME, "tide", &["Done."])],
        vec![call(AGENT_REPORT_TOOL_NAME, "@tide pool", &["Done."])],
        vec![call(AGENT_REPORT_TOOL_NAME, "@tide ", &["Done."])],
        vec![call(AGENT_REPORT_TOOL_NAME, "@tide", &["One.", "Two."])],
        vec![call(AGENT_REPORT_TOOL_NAME, "@tide", &["One.\n\nTwo."])],
    ] {
        assert_eq!(agent_report_from_tool_calls(&calls), None, "{calls:?}");
    }
}

#[test]
fn failed_and_interrupted_agents_are_not_reports() {
    let doc = fixture(str::to_owned);
    let text = agent_text(&doc);
    for words in [
        "dredge-plan",
        "the plan has no depth for the north basin",
        "The south basin is ready.",
        "night-watch",
        "was interrupted",
        "The dredge plan needs a depth from you.",
    ] {
        assert!(text.contains(words), "{words:?} is not visible: {text}");
    }
    let events = format!("{:?}", reports(&doc));
    assert!(!events.contains("dredge") && !events.contains("night"), "{events}");
}

/// The rows of one agent with a text of two muted rows, below a header.
fn two_rows_below(header: &str) -> [String; 3] {
    let muted = |text: &str| format!("  \x1b[38;2;168;168;168m{text}\x1b[39m");
    [
        header.to_owned(),
        muted("All buoys answer, and the slowest"),
        muted("answer takes two seconds."),
    ]
}

fn code_blocks(doc: &ConversationDocument) -> usize {
    doc.blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::Agent(nodes) => Some(nodes),
            _ => None,
        })
        .flatten()
        .filter(|node| matches!(node, Node::Code { .. }))
        .count()
}

#[test]
fn the_text_of_an_ended_agent_is_never_a_code_block() {
    const NAME: &str = "Teammate \x1b[1m\x1b[38;2;87;105;247m@buoy-reader\x1b[0m";
    let failed = format!(
        "\x1b[38;2;255;107;128m●\x1b[39m {NAME} failed\x1b[38;2;168;168;168m: the plan has no depth for the north\x1b[39m"
    );
    let stopped = format!("\x1b[38;2;255;193;7m●\x1b[39m {NAME} was interrupted");
    for (what, header) in [("finished", FINISHED), ("failed", &failed), ("interrupted", &stopped)] {
        // The color of the replies decides which rows look like code.
        for reply in ["", "\x1b[38;2;255;255;255m●\x1b[39m The agents work now."] {
            let report = two_rows_below(header);
            let mut rows = vec![PROMPT, "", reply, ""];
            rows.extend(report.iter().map(String::as_str));
            rows.extend(["", reply]);
            let lines = TerminalLines::from_raw_lines(0, &rows);
            let doc = build(AgentKind::Claude, &lines, None);
            assert_eq!(code_blocks(&doc), 0, "{what}: {:#?}", doc.blocks);
            assert_eq!(reports(&doc).len(), usize::from(what == "finished"), "{what}");
            let text = agent_text(&doc);
            assert!(text.contains("the slowest answer takes two seconds."), "{what}: {text}");

            let mut builder = IncrementalDocumentBuilder::new(AgentKind::Claude);
            for end in 1..rows.len() {
                builder.build(&TerminalLines::from_raw_lines(0, &rows[..end]));
            }
            assert_eq!(builder.build(&lines).blocks, doc.blocks, "{what}");
        }
    }
    assert_eq!(code_blocks(&fixture(str::to_owned)), 0);
}

#[test]
fn colored_rows_that_are_not_of_an_ended_agent_stay_code() {
    const CODE: [&str; 2] = [
        "  \x1b[38;5;5mlet\x1b[39m depth = \x1b[38;5;2m\"north\"\x1b[39m;",
        "  \x1b[38;5;5mlet\x1b[39m width = \x1b[38;5;2m\"south\"\x1b[39m;",
    ];
    // Code below a report, with and without a blank row.
    assert_eq!(code_blocks(&document(&[FINISHED, REPORT, "", CODE[0], CODE[1]])), 1);
    assert_eq!(code_blocks(&document(&[FINISHED, CODE[0], CODE[1]])), 1);
    // The bullet of a reply is no proof, so the muted rows are read as before.
    let reply = two_rows_below(&FINISHED.replace(REPORT_BULLET, REPLY_BULLET));
    let rows: Vec<&str> = reply.iter().map(String::as_str).collect();
    assert_eq!(code_blocks(&document(&rows)), 1);
}

#[test]
fn a_reply_with_the_same_words_stays_a_reply() {
    let white = "\x1b[38;2;255;255;255m●\x1b[39m";
    let bold = "\x1b[1m@buoy-reader\x1b[0m";
    let name = "\x1b[1m\x1b[38;2;87;105;247m@buoy-reader\x1b[0m";
    assert_stays_a_reply("plain words", &[&format!("{white} Teammate @buoy-reader finished")]);
    assert_stays_a_reply("bold name", &[&format!("{white} Teammate {bold} finished")]);
    assert_stays_a_reply("colored name", &[&format!("{white} Teammate {name} finished")]);
    assert_stays_a_reply("no color", &["● Teammate @buoy-reader finished"]);
    assert_stays_a_reply(
        "sentence",
        &[&format!("{white} Teammate @buoy-reader finished the table."), REPORT],
    );
    assert_stays_a_reply(
        "quote",
        &[&format!("{white} It wrote:"), "", "  ▎ Teammate @buoy-reader finished"],
    );
    assert_stays_a_reply(
        "list",
        &[&format!("{white} Status:"), "", "  - Teammate @buoy-reader finished"],
    );
    assert_stays_a_reply(
        "code block",
        &[
            &format!("{white} The row is:"),
            "",
            "  ```",
            "  ● Teammate @buoy-reader finished",
            "  ```",
        ],
    );
}

#[test]
fn a_row_with_one_wrong_part_stays_a_reply() {
    let row = |from: &str, to: &str| {
        let changed = FINISHED.replace(from, to);
        assert_ne!(changed, FINISHED, "{from:?} is not in the row");
        changed
    };
    for (what, changed) in [
        ("more words", row("finished", "finished the work")),
        ("other first word", row("Teammate ", "Colleague ")),
        ("name without a mark", row("@buoy-reader", "buoy-reader")),
        ("name of two words", row("@buoy-reader", "@buoy-reader two")),
        ("name in the text color", row("\x1b[38;2;87;105;247m", "")),
        ("name that is not bold", row("\x1b[1m", "")),
        ("colored words", row(" finished", " \x1b[38;2;78;186;101mfinished")),
        ("muted bullet", row("78;186;101", "168;168;168")),
    ] {
        assert_stays_a_reply(what, &[&changed, REPORT]);
    }
}

#[test]
fn a_report_with_other_content_in_its_block_stays_text() {
    assert_stays_a_reply(
        "text directly below",
        &[FINISHED, REPORT, "  The harbour opens at noon."],
    );
    assert_stays_a_reply(
        "text after a blank row",
        &[FINISHED, REPORT, "", "  The harbour opens at noon."],
    );
}

#[test]
fn a_report_that_arrives_in_parts_ends_the_same() {
    let rows = [
        PROMPT,
        "",
        "\x1b[38;2;78;186;101m●\x1b[39m Teammate \x1b[1m\x1b[38;2;87;105;247m@buoy-\x1b[0m",
        "  \x1b[1m\x1b[38;2;87;105;247mreader\x1b[0m finished",
        "  \x1b[38;2;168;168;168mAll buoys\x1b[39m",
        "  \x1b[38;2;168;168;168manswer.\x1b[39m",
        "",
        "\x1b[38;2;255;255;255m●\x1b[39m The harbour is ready.",
    ];
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Claude);
    let mut last = None;
    for end in 1..=rows.len() {
        let doc = builder
            .build(&TerminalLines::from_raw_lines(0, rows[..end].to_vec()))
            .clone();
        assert!(reports(&doc).len() <= 1, "{end} rows give more than one report");
        last = Some(doc);
    }
    let last = last.expect("rows");
    let whole = build(
        AgentKind::Claude,
        &TerminalLines::from_raw_lines(0, rows.to_vec()),
        None,
    );
    assert_eq!(last.blocks, whole.blocks);
    let found = reports(&whole);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].argument, "@buoy-reader");
    assert_eq!(found[0].preview, ["All buoys answer."]);
}

#[test]
fn a_report_directly_after_a_tool_call_is_a_report() {
    const RESULT: &str = "  \x1b[38;2;168;168;168m⎿\x1b[39m  ok";
    let call = |argument: &str| format!("{REPORT_BULLET}\x1b[39m \x1b[1mBash\x1b[22m({argument}");
    let cases: [(&str, Vec<String>, &str); 4] = [
        ("a result", vec![call("ls buoys)"), RESULT.to_owned()], "ls buoys"),
        ("no result", vec![call("ls buoys)")], "ls buoys"),
        (
            "a second argument row",
            vec![call("cd $(pwd)"), "      ls buoys)".to_owned()],
            "cd $(pwd) ls buoys",
        ),
        (
            "a second argument row and a result",
            vec![call("cd $(pwd)"), "      ls buoys)".to_owned(), RESULT.to_owned()],
            "cd $(pwd) ls buoys",
        ),
    ];
    for (what, call_rows, argument) in cases {
        for blank_rows in [0, 1] {
            let mut rows = vec![PROMPT.to_owned(), String::new()];
            rows.extend(call_rows.iter().cloned());
            rows.extend(std::iter::repeat_n(String::new(), blank_rows));
            rows.extend([FINISHED.to_owned(), REPORT.to_owned(), String::new()]);
            // A call directly below the report keeps its own argument too.
            rows.extend(call_rows.iter().cloned());

            let doc = build(AgentKind::Claude, &TerminalLines::from_raw_lines(0, &rows), None);
            let found = reports(&doc);
            assert_eq!(found.len(), 1, "{what}, {blank_rows} blank rows: {:#?}", doc.blocks);
            assert_eq!(found[0].argument, "@buoy-reader", "{what}");
            assert_eq!(found[0].preview, ["All buoys answer."], "{what}");
            let arguments: Vec<&str> = doc
                .blocks
                .iter()
                .filter_map(|block| match &block.body {
                    BlockBody::ToolRun(calls) => Some(calls),
                    _ => None,
                })
                .flatten()
                .map(|call| call.argument.as_str())
                .collect();
            assert_eq!(arguments, [argument, argument], "{what}, {blank_rows} blank rows");

            let mut builder = IncrementalDocumentBuilder::new(AgentKind::Claude);
            for end in 1..rows.len() {
                builder.build(&TerminalLines::from_raw_lines(0, &rows[..end]));
            }
            let last = builder.build(&TerminalLines::from_raw_lines(0, &rows));
            assert_eq!(last.blocks, doc.blocks, "{what}, {blank_rows} blank rows");
        }
    }
}
