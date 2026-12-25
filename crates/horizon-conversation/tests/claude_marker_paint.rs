//! The paint of Claude Code markers decides the kind of a row while the
//! program draws a turn (`CONV-149`), and tells a tool call from reply text
//! (`CONV-230` to `CONV-232`, `CONV-317`, `CONV-318`).
//!
//! The rows in this file are synthetic. They have the text layout and the cell styles that
//! Claude Code 2.1.355 gives to a reply marker, a tool marker, the blank frame
//! of a blinking tool marker, the row before a dialog and the note below the
//! compaction divider.

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{
    AgentKind, BlockBody, ConversationDocument, IncrementalDocumentBuilder, Node, build_paged_document,
};

const MUTED: &str = "\x1b[38;2;168;168;168m";
const RESET: &str = "\x1b[0m";
const MCP_CALLS: [&str; 2] = [
    include_str!("fixtures/claude-2-1-358-mcp-calls-60-columns.txt"),
    include_str!("fixtures/claude-2-1-358-mcp-calls-100-columns.txt"),
];
const CALL_ARGUMENTS: [&str; 2] = [
    include_str!("fixtures/claude-2-1-358-call-arguments-60-columns.txt"),
    include_str!("fixtures/claude-2-1-358-call-arguments-100-columns.txt"),
];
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
fn a_reply_that_starts_with_a_call_is_a_reply() {
    // Plain words, and the same name as inline code.
    for name in ["build_order()", "\x1b[38;2;177;185;249mbuild_order()\x1b[0m"] {
        let doc = read(&[
            prompt("What changed?"),
            String::new(),
            reply(&format!("{name} now returns the total.")),
            "  It adds tax first (see below)".to_owned(),
            "  and then rounds.".to_owned(),
            String::new(),
            "  Two tests cover it.".to_owned(),
        ]);
        let found = summary(&doc);
        assert!(
            found.len() == 2
                && found[1].starts_with("agent build_order() now returns the total.")
                && found[1].contains("and then rounds.")
                && found[1].contains("Two tests cover it."),
            "{found:#?}"
        );
    }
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
fn a_one_call_example_in_a_reply_is_not_a_tool() {
    // The rows start with spaces that have no paint, and the text has no result.
    for example in [
        vec!["  Text(\"Hello\")"],
        vec!["  Text(\x1b[38;5;1m\"Hello\"\x1b[0m)"],
        vec!["  Text(\"Hello\")", "      .padding(8)"],
    ] {
        let mut rows = vec![
            prompt("Show a view"),
            String::new(),
            reply("Use this view:"),
            String::new(),
        ];
        rows.extend(example.iter().map(|row| (*row).to_owned()));
        rows.extend([String::new(), "  It shows the title in the default font.".to_owned()]);
        let found = summary(&read(&rows));
        assert!(
            found.len() == 2
                && found[1].starts_with("agent Use this view:")
                && found[1].contains("Hello")
                && found[1].contains("It shows the title in the default font."),
            "{example:?}: {found:#?}"
        );
    }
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
fn a_command_keeps_the_rows_after_a_row_that_ends_with_a_bracket() {
    // Claude Code prints each line of a command on its own row, six columns in.
    let doc = read(&[
        prompt("Run the tests"),
        String::new(),
        done_tool("\x1b[1mBash\x1b[0m(cd $(git rev-parse --show-toplevel)"),
        "      cargo test --workspace)".to_owned(),
        format!("  {}  ok", muted("⎿")),
        String::new(),
        reply("All tests pass."),
    ]);
    let found = summary(&doc);
    assert_eq!(
        found[1], "tool Bash cd $(git rev-parse --show-toplevel) cargo test --workspace [\"ok\"]",
        "{found:#?}"
    );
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

#[test]
fn a_painted_tool_call_is_a_tool_with_each_name() {
    for name in ["Bash", "NewTool", "mcp__demo__list_trails"] {
        let label = format!("\x1b[1m{name}\x1b[0m(beds)");
        let markers = [
            done_tool(&label),
            format!("{} {label}", muted("●")),
            format!("● {label}"),
            blank_tool(&label),
        ];
        for row in markers {
            for result in [None, Some(format!("  {}  ok", muted("⎿")))] {
                let mut rows = vec![prompt("List the beds"), String::new(), row.clone()];
                rows.extend(result.clone());
                let found = summary(&read(&rows));
                assert!(
                    found.len() == 2 && found[1].starts_with("tool ") && found[1].contains("beds"),
                    "{row:?} {result:?}: {found:#?}"
                );
            }
        }
    }
}

#[test]
fn recorded_mcp_calls_are_tools_and_their_text_in_a_reply_is_not() {
    let trails = r#"["\u{a0}Pine loop, 4 km", "Lake path, 7 km", "Ridge way, 12 km"]"#;
    let work = "Mark each bench, each bridge and each sign on the way, \
                and write down which of them need paint before the summer.";
    let note = [work; 4].join(" ");
    for screen in MCP_CALLS {
        let doc = build(
            AgentKind::Claude,
            &TerminalLines::from_raw_lines(0, screen.lines()),
            None,
        );
        let found = summary(&doc);
        let tools: Vec<&str> = found.iter().filter_map(|block| block.strip_prefix("tool ")).collect();
        assert_eq!(
            tools,
            [
                format!(r#"demo - list_trails (MCP) region: "north", limit: 3 {trails}"#),
                r#"demo - broken (MCP) region: "north" ["\u{a0}Error: The trail register is closed."]"#.to_owned(),
                format!(r#"demo - save_trail (MCP) region: "north", note: "{note}" {trails}"#),
                format!(
                    r#"demo - list_trails (MCP) region: "north" {trails}, demo - list_trails (MCP) region: "south" {trails}"#
                ),
                format!("demo - list_trails (MCP)  {trails}"),
            ]
        );
        let replies: Vec<&str> = found.iter().filter_map(|block| block.strip_prefix("agent ")).collect();
        assert_eq!(replies.len(), 14, "{found:#?}");
        let call = r#"demo - list_trails (MCP)(region: "north")"#;
        assert_eq!(
            replies[10..12],
            [call.to_owned(), format!("{call} is the call that lists the trails.")]
        );
        assert!(replies[12].starts_with("Use these calls:") && replies[12].contains("That is all."));
        assert!(replies[13].starts_with("The screen shows this:") && replies[13].contains("That is all."));
    }
}

#[test]
fn only_the_marker_of_a_tool_makes_an_mcp_label_a_tool() {
    let label = "\x1b[1mdemo - list_trails (MCP)\x1b[0m(region: \"north\", limit: 3)";
    let page = |row: String, result: Option<String>| {
        let mut rows = vec![
            prompt("List the trails"),
            String::new(),
            reply("I look."),
            String::new(),
            row,
        ];
        rows.extend(result);
        summary(&read(&rows))
    };
    let result = || Some(format!("  {}  ok", muted("⎿")));
    for row in [
        done_tool(label),
        format!("\x1b[38;2;255;107;128m●{RESET} {label}"),
        format!("{} {label}", muted("●")),
        blank_tool(label),
    ] {
        for (result, preview) in [(None, "[]"), (result(), "[\"ok\"]")] {
            let call = format!("tool demo - list_trails (MCP) region: \"north\", limit: 3 {preview}");
            assert_eq!(
                page(row.clone(), result),
                ["person List the trails", "agent I look.", call.as_str()],
                "{row:?}"
            );
        }
    }
    for row in [reply(label), format!("● {label}"), format!("  {label}")] {
        let found = page(row.clone(), None);
        assert!(
            found[1..].iter().all(|block| block.starts_with("agent ")) && found.concat().contains("limit: 3"),
            "{row:?}: {found:#?}"
        );
    }
    // The words in the argument of another call are no label.
    let bash = page(done_tool("\x1b[1mBash\x1b[0m(echo a - b (MCP)(c))"), None);
    assert_eq!(bash[2], "tool Bash echo a - b (MCP)(c) []");
}

#[test]
fn a_painted_example_with_the_name_of_a_tool_is_reply_text() {
    for below in [None, Some("  It shows each bed.")] {
        let mut rows = vec![
            prompt("Show a view"),
            String::new(),
            reply("Use this view:"),
            String::new(),
            "  List(beds)".to_owned(),
        ];
        if let Some(below) = below {
            rows.extend([String::new(), below.to_owned()]);
        }
        let found = summary(&read(&rows));
        assert!(found.len() == 2 && found[1].contains("List(beds)"), "{found:#?}");
    }
}

/// The last block of a page without paint, for example restored text.
fn last_plain_block(rows: &[&str]) -> String {
    let mut page = vec!["❯ Plan the beds", ""];
    page.extend(rows);
    page.extend(["", "❯ Next question"]);
    let doc = build(AgentKind::Claude, &TerminalLines::from_raw_lines(0, page), None);
    let mut found = summary(&doc);
    assert_eq!(found.pop().as_deref(), Some("person Next question"));
    found.pop().unwrap_or_default()
}

#[test]
fn a_call_without_paint_is_a_tool_unless_reply_text_follows() {
    for rows in [
        vec!["● NewTool(beds)"],
        vec!["● NewTool(beds (north) and paths)"],
        vec!["● NewTool(beds (ctrl+o to expand)"],
        vec!["● NewTool(beds) (ctrl+o to expand)"],
        vec!["● NewTool(beds", "      and paths)"],
        vec!["● NewTool(beds) and paths", "  ⎿  ok"],
        vec!["● mcp__demo__list(beds) and paths"],
        vec!["● Bash(cd $(pwd) && ls", "      beds)"],
        vec!["  Bash(ls beds)"],
        vec!["  NewTool(beds)", "  ⎿  ok"],
    ] {
        let found = last_plain_block(&rows);
        assert!(
            found.starts_with("tool ") && found.contains("beds"),
            "{rows:?}: {found}"
        );
    }
    for rows in [
        vec!["● build_order() now returns the total (net)"],
        vec!["● build_order(beds)", "  now returns the total."],
        vec!["● Use this view:", "", "  Text(\"Hello\")", "", "  It shows the title."],
    ] {
        let found = last_plain_block(&rows);
        assert!(found.starts_with("agent "), "{rows:?}: {found}");
    }
}

#[test]
fn only_argument_rows_open_a_closed_call_again() {
    let argument = |rows: &[&str]| {
        let mut page = vec![prompt("Run it"), String::new()];
        page.push(done_tool(&format!("\x1b[1mBash\x1b[0m({}", rows[0])));
        page.extend(rows[1..].iter().map(|row| (*row).to_owned()));
        page.push(format!("  {}  ok", muted("⎿")));
        summary(&read(&page)).pop().unwrap_or_default()
    };
    assert_eq!(
        argument(&["a $(b)", "      c $(d)", "      e)"]),
        "tool Bash a $(b) c $(d) e [\"ok\"]"
    );
    assert_eq!(argument(&["(a", "      b)", "      )"]), "tool Bash (a b) [\"ok\"]");
    // The program keeps the empty lines of a command.
    assert_eq!(argument(&["a $(b)", "", "      c)"]), "tool Bash a $(b) c [\"ok\"]");
    // A wrapped row touches the row above it.
    assert_eq!(
        argument(&["a (b)", "  c (d)", "  e)"]),
        "tool Bash a (b) c (d) e [\"ok\"]"
    );
    assert_eq!(argument(&["a)", "", "  note"]), "tool Bash a [\"ok\"]");
    // The rest of an erased box is five columns in, directly below the call.
    assert_eq!(argument(&["a)", "     note"]), "tool Bash a [\"ok\"]");
    // Without paint, only the indent of a command proves the row.
    assert_eq!(last_plain_block(&["● Bash(a)", "  note"]), "tool Bash a []");
    assert_eq!(
        last_plain_block(&["● Bash(a $(b)", "", "      c)"]),
        "tool Bash a $(b) c []"
    );
}

#[test]
fn a_wrapped_argument_is_complete_in_each_frame_of_the_marker() {
    let label = "\x1b[1mSearch\x1b[0m(pattern: \"(north)";
    for row in [done_tool(label), format!("{} {label}", muted("●")), blank_tool(label)] {
        for result in [None, Some(format!("  {}  Running…", muted("⎿")))] {
            let mut rows = vec![prompt("Find it"), String::new(), row.clone()];
            rows.extend(["  (south)".to_owned(), "  (east)\")".to_owned()]);
            rows.extend(result);
            let found = summary(&read(&rows));
            assert!(
                found.len() == 2 && found[1].starts_with("tool Search pattern: \"(north) (south) (east)\" ["),
                "{row:?}: {found:#?}"
            );
        }
    }
}

#[test]
fn recorded_arguments_are_complete_and_a_bold_call_in_a_reply_is_text() {
    let note = "Mark each bench (see the map of the north side for this) and each bridge on the way (see the list) and";
    let calls = [
        "cat > notes.txt <<'EOF' Pine loop (north) Lake path, 7 km Ridge way (south) EOF ls notes.txt".to_owned(),
        format!(
            "python3 - <<'PY' for name in ('pine', 'lake'): print(name) if name == 'pine': print('first (north)') \
             print('{note} each sign') PY echo $(date +%Y)"
        ),
        format!(
            r#"region: "north", note: "{note} write down which of them need paint (red or blue) before the summer""#
        ),
        format!(r#"pattern: "{note} write down which of them need paint", path: "/home/demo/garden""#),
        r#"url: "https://trails.invalid/a/long/path/to/the/map(north)/and/each/bridge(south)/and/each/sign/of/the/summer",
           prompt: "List each bench (see the map of the north side for this) and each bridge on the way (see the list)""#
            .to_owned(),
    ];
    // The width decides where the program breaks a long word.
    let without_spaces = |text: &str| text.split_whitespace().collect::<String>();
    for screen in CALL_ARGUMENTS {
        let doc = build(
            AgentKind::Claude,
            &TerminalLines::from_raw_lines(0, screen.lines()),
            None,
        );
        let arguments: Vec<String> = doc
            .blocks
            .iter()
            .filter_map(|block| match &block.body {
                BlockBody::ToolRun(calls) => Some(calls),
                _ => None,
            })
            .flatten()
            .map(|call| without_spaces(&call.argument))
            .collect();
        assert_eq!(arguments, calls.each_ref().map(|call| without_spaces(call)));
        let found = summary(&doc);
        let replies: Vec<&str> = found.iter().filter_map(|block| block.strip_prefix("agent ")).collect();
        assert_eq!(
            replies[10..],
            [
                "build_order(beds) now returns the total. / The rest is the same.",
                "build_order(beds) / The rest is the same.",
                "build_order(items) now returns the total.",
            ]
        );
    }
}

#[test]
fn the_color_of_the_marker_decides_before_the_bold_name() {
    let label = "\x1b[1mbuild_order\x1b[0m(beds)";
    let kind = |row: String| {
        let rows = [prompt("What changed?"), String::new(), row];
        let found = summary(&read(&rows)).pop().unwrap_or_default();
        found.split(' ').next().map(str::to_owned)
    };
    // The reply color of the dark, the light and the two ANSI themes.
    for color in ["38;2;255;255;255", "38;2;0;0;0", "97", "30"] {
        let row = format!("\x1b[{color}m●{RESET} {label}");
        assert_eq!(kind(row).as_deref(), Some("agent"), "{color}");
    }
    // Without a color, the bold name still proves a tool.
    for row in [
        done_tool(label),
        format!("{} {label}", muted("●")),
        format!("● {label}"),
        blank_tool(label),
    ] {
        assert_eq!(kind(row.clone()).as_deref(), Some("tool"), "{row:?}");
    }
}

#[test]
fn calls_and_replies_are_equal_in_each_build() {
    let painted = [
        prompt("Plan the beds"),
        String::new(),
        reply("build_order() now returns the total."),
        "  It adds tax first.".to_owned(),
        String::new(),
        "  Text(\"Hello\")".to_owned(),
        String::new(),
        "  It shows the title.".to_owned(),
        String::new(),
        done_tool("\x1b[1mBash\x1b[0m(cd $(pwd)"),
        "      ls beds)".to_owned(),
        format!("  {}  ok", muted("⎿")),
        String::new(),
        done_tool("\x1b[1mNewTool\x1b[0m(beds)"),
        format!("  {}  ok", muted("⎿")),
        String::new(),
        done_tool("\x1b[1mdemo - list_trails (MCP)\x1b[0m(region: \"north\","),
        "  limit: 3)".to_owned(),
        format!("  {}  Pine loop", muted("⎿")),
        String::new(),
        done_tool("\x1b[1mdemo - save_trail (MCP)\x1b[0m(note: \"Mark each"),
        "  bench (see the map)".to_owned(),
        "  and each bridge (see the list)".to_owned(),
        "  and each sign\")".to_owned(),
        format!("  {}  Pine loop", muted("⎿")),
        String::new(),
        done_tool("\x1b[1mBash\x1b[0m(cat > notes.txt <<'EOF'"),
        "      Pine loop (north)".to_owned(),
        String::new(),
        "      Ridge way (south)".to_owned(),
        "      EOF)".to_owned(),
        format!("  {}  ok", muted("⎿")),
        String::new(),
        reply("\x1b[1mbuild_order\x1b[0m(beds) is ready."),
        String::new(),
    ];
    let plain = painted.iter().map(|row| {
        let line = horizon_conversation::reader::TerminalLine::from_raw(row);
        line.text.trim_end().to_owned()
    });
    let note = "save_trail (MCP) note: \"Mark each bench (see the map) and each bridge (see the list) and each sign\"";
    for (turn, notes) in [(painted.to_vec(), 4), (plain.collect(), 0)] {
        let rows: Vec<String> = std::iter::repeat_n(turn, 4).flatten().collect();
        let full = TerminalLines::from_raw_lines_cols(0, 120, &rows);
        let one_shot = build(AgentKind::Claude, &full, None);
        let found = summary(&one_shot);
        for text in [
            "Bash cd $(pwd) ls beds [\"ok\"]",
            "Bash cat > notes.txt <<'EOF' Pine loop (north) Ridge way (south) EOF [\"ok\"]",
            "NewTool beds [\"ok\"]",
            "agent build_order() now returns the total.",
            "agent build_order(beds) is ready.",
        ] {
            let count = found.iter().filter(|block| block.contains(text)).count();
            assert_eq!(count, 4, "{text}: {found:#?}");
        }
        assert_eq!(
            found.iter().filter(|block| block.contains(note)).count(),
            notes,
            "{found:#?}"
        );

        let mut builder = IncrementalDocumentBuilder::new(AgentKind::Claude);
        let mut before = None;
        for end in 1..=rows.len() {
            let part = TerminalLines::from_raw_lines_cols(0, 120, &rows[..end]);
            let whole = build(AgentKind::Claude, &part, before.as_ref());
            assert_eq!(builder.build(&part), &whole, "{end} rows");
            before = Some(whole);
        }
        for size in 9..=48 {
            let paged = build_paged_document(AgentKind::Claude, &full, size).to_document();
            assert_eq!(paged.blocks, one_shot.blocks, "{size} rows in a page");
        }
    }
}
