//! The row with the time and the model above each message in the detailed
//! transcript of Claude Code is not conversation text (`CONV-319`).

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{
    AgentKind, BlockBody, ConversationDocument, IncrementalDocumentBuilder, Node, build_paged_document,
};

const MESSAGE_TIMES: [&str; 2] = [
    include_str!("fixtures/claude-2-1-358-message-times-60-columns.txt"),
    include_str!("fixtures/claude-2-1-358-message-times-100-columns.txt"),
];
const MUTED: &str = "\x1b[38;2;168;168;168m";
const WHITE: &str = "\x1b[38;2;255;255;255m";
const GREEN: &str = "\x1b[38;2;78;186;101m";
const RESET: &str = "\x1b[0m";

fn read(rows: &[String]) -> ConversationDocument {
    build(
        AgentKind::Claude,
        &TerminalLines::from_raw_lines_cols(0, 100, rows),
        None,
    )
}

fn text_of(nodes: &[Node]) -> String {
    let parts = nodes.iter().map(|node| match node {
        Node::Paragraph(inlines) => inlines.iter().map(|part| part.text.as_str()).collect(),
        other => format!("{other:?}"),
    });
    parts.collect::<Vec<_>>().join(" / ")
}

fn summary(doc: &ConversationDocument) -> Vec<String> {
    let blocks = doc.blocks.iter().map(|block| match &block.body {
        BlockBody::Person(nodes) => format!("person {}", text_of(nodes)),
        BlockBody::Agent(nodes) => format!("agent {}", text_of(nodes)),
        BlockBody::ToolRun(calls) => {
            let calls = calls.iter().map(|call| {
                let preview: Vec<&str> = call.preview.iter().map(|row| row.trim()).collect();
                format!("tool {} {preview:?}", call.name)
            });
            calls.collect::<Vec<_>>().join(", ")
        }
        other => format!("{other:?}"),
    });
    blocks.collect()
}

#[test]
fn recorded_time_rows_are_not_in_the_conversation() {
    let trails = r#"["Pine loop, 4 km", "Lake path, 7 km", "Ridge way, 12 km"]"#;
    let printed = [
        r#"tool Bash ["03:45 AM", "claude-opus-5-6", "end"]"#,
        r#"tool Bash ["03:45 AM claude-opus-5-6", "end"]"#,
    ];
    for (screen, printed) in MESSAGE_TIMES.into_iter().zip(printed) {
        let doc = build(
            AgentKind::Claude,
            &TerminalLines::from_raw_lines(0, screen.lines()),
            None,
        );
        assert_eq!(
            summary(&doc),
            [
                "person Please do [paren]",
                "agent I save a note with brackets.",
                &format!("tool demo - save_trail (MCP) {trails}"),
                "agent The note is saved.",
                "person Please do [toolfirst]",
                &format!("tool demo - list_trails (MCP) {trails}"),
                "agent Only the north side is open.",
                "person Please do [sayblank]",
                "agent build_order(beds) now returns the total. / The rest is the same.",
                "person Please do [stamp]",
                "agent 03:45 AM claude-opus-5-6 / 03:45 AM claude-opus-5-6 That is the row.",
                "person Please do [stampout]",
                "agent I print a time.",
                printed,
                "agent The time is printed.",
            ]
        );
    }
}

/// A result, `row` and then `below`.
fn result_with(row: &str, below: &[&str]) -> Vec<String> {
    let mut rows = vec![
        format!("{GREEN}●{RESET} \x1b[1mBash\x1b[0m(ls)"),
        format!("  {MUTED}⎿{RESET}  beds"),
        String::new(),
        row.to_owned(),
    ];
    rows.extend(below.iter().map(|&row| row.to_owned()));
    rows
}

#[test]
fn each_part_of_the_proof_is_necessary() {
    let indent = " ".repeat(30);
    let shows = |row: &str, below: &[&str]| {
        let found = summary(&read(&result_with(row, below)));
        assert!(found[0].starts_with("tool Bash [\"beds\""), "{found:#?}");
        found[0].contains("claude")
    };
    let time = format!("{indent}{MUTED}03:45 AM claude-opus-5-6{RESET}");
    let reply = format!("{WHITE}●{RESET} Done.");
    let reply = reply.as_str();
    assert!(!shows(&time, &[reply]));
    assert!(
        !shows(&time, &[&format!("{WHITE}●{RESET}")]),
        "the first word comes later"
    );
    assert!(!shows(&time.replace("AM", "PM"), &[reply]));

    // The row below is not the first row of a message.
    let tool = format!("{GREEN}●{RESET} \x1b[1mRead\x1b[0m(plan.txt)");
    let waiting = format!("{MUTED}●{RESET} \x1b[1mRead\x1b[0m(plan.txt)");
    for below in [&[][..], &["     end"], &["", reply], &[&tool], &[&waiting]] {
        assert!(shows(&time, below), "{below:?}");
    }
    // The row does not have the paint, the place or the words of the program.
    for row in [
        format!("{indent}03:45 AM claude-opus-5-6"),
        format!("{indent}{MUTED}03:45 AM{RESET} claude-opus-5-6"),
        format!("     {MUTED}03:45 AM claude-opus-5-6{RESET}"),
        format!("{indent}{MUTED}03:45 claude-opus-5-6{RESET}"),
        format!("{indent}{MUTED}3:45 AM claude-opus-5-6{RESET}"),
        format!("{indent}{MUTED}03:45 AM claude-opus-5-6 ready{RESET}"),
        format!("{indent}{MUTED}at 03:45 AM claude-opus-5-6{RESET}"),
    ] {
        assert!(shows(&row, &[reply]), "{row:?}");
    }
}

#[test]
fn time_rows_are_out_of_each_build() {
    for (screen, columns) in MESSAGE_TIMES.into_iter().zip([60, 100]) {
        let turns: Vec<&str> = std::iter::repeat_n(screen, 4).flat_map(str::lines).collect();
        let full = TerminalLines::from_raw_lines_cols(0, columns, &turns);
        let one_shot = build(AgentKind::Claude, &full, None);
        let mut builder = IncrementalDocumentBuilder::new(AgentKind::Claude);
        let mut before = None;
        for end in 1..=turns.len() {
            let part = TerminalLines::from_raw_lines_cols(0, columns, &turns[..end]);
            let whole = build(AgentKind::Claude, &part, before.as_ref());
            assert_eq!(builder.build(&part), &whole, "{end} rows at {columns} columns");
            before = Some(whole);
        }
        for size in 1..=64 {
            let paged = build_paged_document(AgentKind::Claude, &full, size).to_document();
            assert_eq!(paged.blocks, one_shot.blocks, "{size} rows in a page");
        }
    }
}
