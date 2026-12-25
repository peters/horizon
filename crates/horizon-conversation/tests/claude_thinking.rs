//! The thinking and the footer that Claude Code writes in its detailed
//! transcript are not conversation text (`CONV-321`).

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{
    AgentKind, BlockBody, ConversationDocument, IncrementalDocumentBuilder, Node, build_paged_document,
};

/// The first screen ends with the footer, the second with the input field.
const THINKING: [(&str, usize); 2] = [
    (include_str!("fixtures/claude-2-1-358-thinking-60-columns.txt"), 60),
    (include_str!("fixtures/claude-2-1-358-thinking-120-columns.txt"), 120),
];
const MUTED: &str = "\x1b[38;2;168;168;168m";
const ACCENT: &str = "\x1b[38;2;215;119;87m";
const WHITE: &str = "\x1b[38;2;255;255;255m";
const GREEN: &str = "\x1b[38;2;78;186;101m";
const RESET: &str = "\x1b[0m";

fn read<S: AsRef<str>>(rows: &[S]) -> ConversationDocument {
    build(
        AgentKind::Claude,
        &TerminalLines::from_raw_lines_cols(0, 100, rows),
        None,
    )
}

fn text_of(nodes: &[Node]) -> String {
    let parts = nodes.iter().map(|node| match node {
        Node::Paragraph(inlines) => inlines.iter().map(|part| part.text.as_str()).collect(),
        Node::Code { text, .. } => format!("code {text}"),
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
fn recorded_thinking_is_not_in_the_conversation() {
    let trails = r#"tool demo - list_trails (MCP) ["Pine loop, 4 km", "Lake path, 7 km", "Ridge way, 12 km"]"#;
    let quote = "∴ I compare the north side and the south side.";
    for (screen, columns) in THINKING {
        let rows: Vec<&str> = screen.lines().collect();
        let doc = build(
            AgentKind::Claude,
            &TerminalLines::from_raw_lines_cols(0, columns, &rows),
            None,
        );
        assert_eq!(
            summary(&doc),
            [
                "person Please do [thinkparas]",
                "agent I take the north side.",
                "person Please do [thinkmd]",
                "agent The plan is ready.",
                "person Please do [thinktool]",
                trails,
                "agent Three trails are open.",
                "person Please do [sayfirst]",
                "agent I look at the trails.",
                trails,
                "agent One moment.",
                "agent The pine loop is short.",
                "person Please do [thinktwo]",
                "agent Both sides are open.",
                "person Please do [thinkend]",
                trails,
                "person Please do [quotesay]",
                &format!("agent {quote}"),
                "person Please do [quotepara]",
                &format!("agent The screen shows this row: / {quote} / That is a thought."),
                "person Please do [quotecode]",
                &format!("agent The screen shows this row: / {quote} / That is a thought."),
                "person Please do [quoteout]",
                "agent I print a thought.",
                r#"tool Bash ["∴ I compare", "the north side", "end"]"#,
                "agent The thought is printed.",
                "person ∴ I compare the north side and the south side of the map, with each bench and each bridge [quoteask]",
                "agent I see your row.",
            ],
            "{columns} columns"
        );
        assert!(doc.status.is_some(), "{columns} columns");
    }
}

fn call(command: &str) -> String {
    format!("{GREEN}●{RESET} \x1b[1mBash\x1b[0m({command})")
}

fn result(text: &str) -> String {
    format!("  {MUTED}⎿{RESET}  {text}")
}

/// A result, a blank row and then `rows`.
fn below_a_result(rows: &[&str]) -> Vec<String> {
    let mut screen = vec![call("ls"), result("beds"), String::new()];
    screen.extend(rows.iter().map(|&row| row.to_owned()));
    screen
}

#[test]
fn each_part_of_the_proof_of_a_thinking_is_necessary() {
    let thinking = format!("{MUTED}∴{RESET} {MUTED}The lake is long.{RESET}");
    let hides = |rows: &[String]| !format!("{:?}", read(rows).blocks).contains("lake");
    assert!(hides(&below_a_result(&[&thinking])));
    assert!(
        hides(&below_a_result(&[&format!(
            "{MUTED}∴{RESET} The \x1b[1mlake{RESET} is long."
        )])),
        "a thinking can have its own paint"
    );
    for row in [
        "∴ The lake is long.".to_owned(),
        format!("{GREEN}∴{RESET} {MUTED}The lake is long.{RESET}"),
        format!("{MUTED}∴The lake is long.{RESET}"),
        format!("  {MUTED}∴ The lake is long.{RESET}"),
        format!("{WHITE}●{RESET} {MUTED}∴ The lake is long.{RESET}"),
    ] {
        assert!(!hides(&below_a_result(&[&row])), "{row:?}");
    }
    let no_gap = [call("ls"), result("beds"), thinking];
    assert!(!hides(&no_gap), "the rows of a result have no blank row above them");
}

#[test]
fn a_thinking_ends_at_the_next_row_of_something_else() {
    let after = |rows: &[&str]| {
        let first = format!("{MUTED}∴{RESET} {MUTED}The lake is long.{RESET}");
        let last = format!("  {MUTED}The rest of it.{RESET}");
        let mut screen = vec!["\x1b[38;2;255;255;255m●\x1b[0m I look.", "", &first, "", &last, ""];
        screen.extend(rows);
        let shown = summary(&read(&screen));
        assert_eq!(shown[0], "agent I look.");
        assert!(!format!("{shown:?}").contains("lake"), "{shown:#?}");
        assert!(!format!("{shown:?}").contains("rest"), "{shown:#?}");
        shown[1..].to_vec()
    };
    let reply = format!("{WHITE}●{RESET} Done.");
    assert_eq!(
        after(&[&reply, "", "  The map is ready."]),
        ["agent Done. / The map is ready."]
    );
    assert_eq!(after(&[&call("pwd"), &result("garden")]), [r#"tool Bash ["garden"]"#]);
    // Claude Code writes no call row above the result of a call that it refused.
    assert_eq!(
        after(&[&result("Error: No such tool"), "     available: Plant", "", &reply]),
        [r#"tool  ["Error: No such tool", "available: Plant"]"#, "agent Done."]
    );
    // Claude Code draws the marker of a running call off and on.
    let running = format!("{MUTED} \x1b[39m \x1b[1mBash{RESET}(sleep 12)");
    assert_eq!(
        after(&[&running, &format!("  {MUTED}⎿ \u{a0}Running…{RESET}")]),
        [r#"tool Bash ["Running…"]"#]
    );
}

fn footer(state: &str, label: &str) -> String {
    format!("  {ACCENT}{state}{MUTED}{label}{RESET}")
}

#[test]
fn the_footer_of_the_detailed_transcript_is_not_in_the_conversation() {
    let reply = format!("{WHITE}●{RESET} The north side is short.");
    let rule = format!("\x1b[2m{}{RESET}", "─".repeat(60));
    let shown = |rows: &[&str]| {
        let mut screen = vec![reply.as_str(), ""];
        screen.extend(rows);
        summary(&read(&screen)).join(" / ")
    };
    let hidden = "agent The north side is short.";
    let label = "Showing detailed transcript · ctrl+o to toggle · ctrl+e to show all";
    for state in ["", "working · ", "dialog waiting · "] {
        assert_eq!(shown(&[&rule, &footer(state, label)]), hidden, "{state:?}");
    }
    let narrow = footer("", "Showing detailed tran…verbos");
    let wrapped = format!("{}{MUTED}e{RESET}", " ".repeat(24));
    assert_eq!(shown(&[&rule, &narrow, &wrapped]), hidden);

    // One sign is missing each time.
    let reply_rule = format!("  {rule}");
    for rows in [
        vec![footer("", label)],
        vec![rule.clone(), String::new(), footer("", label)],
        vec![reply_rule, footer("", label)],
        vec![rule.clone(), format!("  {label}")],
        vec![rule.clone(), format!("  {MUTED}Showing{RESET} detailed transcript")],
        vec![rule.clone(), footer("", "Showing the transcript")],
        vec![rule, footer("ready · ", label)],
    ] {
        let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
        assert!(shown(&rows).contains("transcript"), "{rows:?}");
    }
}

/// Each page start, also each row of a thinking, gives the one full parse.
#[test]
fn a_thinking_is_out_of_each_build() {
    let text = format!("  {MUTED}The lake is long.{RESET}\n").repeat(150);
    let long = format!("❯ Look\n\n{MUTED}∴ I look.{RESET}\n{text}\n{WHITE}●{RESET} Done.\n");
    for (screen, columns) in THINKING.into_iter().chain([(long.as_str(), 100)]) {
        let rows: Vec<&str> = screen.lines().collect();
        let full = TerminalLines::from_raw_lines_cols(0, columns, &rows);
        let one_shot = build(AgentKind::Claude, &full, None);
        let mut builder = IncrementalDocumentBuilder::new(AgentKind::Claude);
        let mut before = None;
        for end in 1..=rows.len() {
            let part = TerminalLines::from_raw_lines_cols(0, columns, &rows[..end]);
            let whole = build(AgentKind::Claude, &part, before.as_ref());
            assert_eq!(builder.build(&part), &whole, "{end} rows at {columns} columns");
            before = Some(whole);
        }
        for size in 1..=rows.len() {
            let paged = build_paged_document(AgentKind::Claude, &full, size).to_document();
            assert_eq!(
                paged.blocks, one_shot.blocks,
                "{size} rows in a page, {columns} columns"
            );
        }
    }
}
