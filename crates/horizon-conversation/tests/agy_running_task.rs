//! Agy draws a running command twice: as a tool row whose dot blinks between
//! `●` and `○`, and in a task strip below the composer. Both stay out of the
//! agent's prose (CONV-143).

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, IncrementalDocumentBuilder, Node};

const RUNNING: &str = include_str!("fixtures/agy-running-task.txt");
const RAN: &str = include_str!("fixtures/agy-ran-task.txt");
const SOLID_DOT: &str = "\x1b[33m●\x1b[39m \x1b[1m\x1b[33mRunning";
const BLINK_DOT: &str = "\x1b[33m○\x1b[39m \x1b[1m\x1b[33mRunning";
const TASK_DOT: &str = "\x1b[39m  \x1b[33m●\x1b[39m [18:07:26]";

fn lines(screen: &str) -> TerminalLines {
    TerminalLines::from_raw_lines(0, screen.lines())
}

fn read(screen: &str) -> ConversationDocument {
    build(AgentKind::Agy, &lines(screen), None)
}

fn node_text(nodes: &[Node]) -> String {
    let mut out = String::new();
    for node in nodes {
        match node {
            Node::Paragraph(inlines) | Node::Heading { text: inlines, .. } => {
                out.extend(inlines.iter().map(|inline| inline.text.as_str()));
                out.push('\n');
            }
            Node::Code { text, .. } => {
                out.push_str(text);
                out.push('\n');
            }
            Node::Quote(children) => out.push_str(&node_text(children)),
            Node::List { items, .. } => {
                for item in items {
                    out.push_str(&node_text(&item.nodes));
                }
            }
            Node::Table { .. } | Node::Embed(_) => {}
        }
    }
    out
}

fn agent_text(doc: &ConversationDocument) -> String {
    doc.blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::Agent(nodes) => Some(node_text(nodes)),
            _ => None,
        })
        .collect()
}

fn tool_names(doc: &ConversationDocument) -> Vec<String> {
    doc.blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::ToolRun(calls) => Some(calls.iter().map(|call| call.name.clone())),
            _ => None,
        })
        .flatten()
        .collect()
}

#[test]
fn agy_running_command_is_one_tool_and_the_task_strip_is_cut() {
    assert!(RUNNING.contains(SOLID_DOT) && RUNNING.contains(TASK_DOT));
    let doc = read(RUNNING);
    assert_eq!(doc.validate(), Ok(()));
    assert_eq!(tool_names(&doc), ["Running"], "{doc:?}");
    let prose = agent_text(&doc);
    assert!(prose.contains("The command is running"), "{prose:?}");
    assert!(
        !prose.contains("[18:07:26]") && !prose.contains("for i in"),
        "{prose:?}"
    );
}

#[test]
fn agy_blink_frame_and_task_variants_read_the_same() {
    let doc = read(RUNNING);
    for screen in [
        RUNNING.replace(SOLID_DOT, BLINK_DOT),
        RUNNING.replace(TASK_DOT, "\x1b[39m  \x1b[33m○\x1b[39m [18:07:26]"),
        RUNNING.replace(TASK_DOT, "\x1b[39m  [18:07:26]"),
        RUNNING.replace(" \x1b[33mrunning\x1b[39m", ""),
    ] {
        assert_eq!(read(&screen).blocks, doc.blocks);
    }
}

#[test]
fn agy_finished_command_has_no_task_strip() {
    assert!(!RAN.contains("[18:07:26]"));
    let doc = read(RAN);
    assert_eq!(doc.validate(), Ok(()));
    assert_eq!(tool_names(&doc), ["Ran"], "{doc:?}");
    assert!(agent_text(&doc).contains("done"));
}

#[test]
fn agy_rows_like_a_task_stay_when_they_are_not_a_task() {
    for (from, to) in [
        ("[18:07:26]", "[18:07]"),
        ("[18:07:26]", "[18:7:26]"),
        ("[18:07:26]", "[18:07:2x]"),
        (TASK_DOT, "\x1b[39m      \x1b[33m●\x1b[39m [18:07:26]"),
    ] {
        let doc = read(&RUNNING.replace(from, to));
        assert!(agent_text(&doc).contains("for i in"), "{to:?} must stay text: {doc:?}");
    }
}

#[test]
fn agy_blink_frame_without_a_tool_is_not_a_reply() {
    let screen = RUNNING.replace(SOLID_DOT, "\x1b[33m○\x1b[39m \x1b[1m\x1b[33mPlanning the next step");
    let doc = read(&screen);
    assert!(tool_names(&doc).is_empty(), "{doc:?}");
}

#[test]
fn agy_running_task_incremental_matches_full_build() {
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Agy);
    let mut previous = None;
    for screen in [
        RUNNING.to_owned(),
        RUNNING.replace(SOLID_DOT, BLINK_DOT),
        RAN.to_owned(),
    ] {
        let input = lines(&screen);
        let full = build(AgentKind::Agy, &input, previous.as_ref());
        assert_eq!(builder.build(&input), &full);
        assert!(!agent_text(&full).contains("[18:07:26]"));
        previous = Some(full);
    }
}

#[test]
fn agy_subagent_and_task_strips_with_more_row_keep_conversation_open() {
    let rule = "─".repeat(120);
    let mid_turn_rows = [
        "● Messaged 1 subagent",
        "● Ran 2 commands (python3 - <<'PY' imp... ×2)",
        "… 11 more actions (1 read, 3 commands, 7 tools) …",
        "● Called 2 MCP tools (greenhouse-monitor/read_beds ×2)",
        "● Ran 2 commands (ls -la /work/greenhouse · mkdir -p -m 700 /work/out) (ctrl+o to expand)",
        "⠿ 2/6 steps · Working...",
        "  └ ✓ Inspect bed schedule and run moisture join",
        "    ✓ Run baseline valve check and hits",
        "    ● Run read-only scan on bed sensors",
        "    ● Run weather station label check",
        "    ● Run irrigation log and tank check",
        "    ○ Verify new readings locally and update counts",
        "",
        &rule,
        "> ",
        &rule,
        "  ● Agent(self: Bed Sensor Shard 3) · Gemini Carbon  Editing files · 16m58s",
        "  ● Agent(self: Bed Sensor Shard 2) · Gemini Carbon  Thresholds validated with strict bounds... ·",
        "  ● Agent(self: Weather Label Reader) · Gemini Carbon  Waiting for 1 background task · 18m16s",
        "  ↓ 1 more",
        &rule,
        "esc to cancel             Gemini Carbon · high · 4 subagents · /agents · AI Credits",
    ]
    .join("\n");
    for screen in [
        mid_turn_rows.clone(),
        format!("> Check greenhouse sensors across beds\n\n{mid_turn_rows}"),
    ] {
        let input = lines(&screen);
        let doc = build(AgentKind::Agy, &input, None);
        assert_eq!(doc.validate(), Ok(()));
        assert!(doc.has_conversation_form);
        assert_eq!(doc.permission_prompt, None);
        assert_eq!(
            doc.status.as_ref().map(|s| s.text.as_str()),
            Some("2/6 steps · Working..."),
            "{doc:#?}"
        );
        assert_eq!(tool_names(&doc), ["Messaged", "Ran", "Called", "Ran"], "{doc:?}");
        assert!(agent_text(&doc).is_empty(), "{:?}", agent_text(&doc));
        assert_eq!(
            horizon_conversation::extract_agent_input_field(AgentKind::Agy, &input),
            horizon_conversation::AgentInputField::Empty
        );
    }

    // Combined task and subagent strips (in one strip or separated by a rule) also cut cleanly.
    for combined_strip in [
        "  ● [18:07:26] cargo test running\n  ↓ 2 more\n  ○ Agent(research) · Gemini Carbon  Reading · 12s\n  ↓ 1 more"
            .to_owned(),
        format!(
            "  ● [18:07:26] cargo test running\n{rule}\n  ● Agent(image-generator: Cover) · Gemini Carbon  Running · 4s"
        ),
    ] {
        let with_both = format!(
            "> Check build\n● Ran (cargo check)\n⡿ Working...\n{rule}\n>\n{rule}\n{combined_strip}\n{rule}\nesc to cancel"
        );
        let both_doc = read(&with_both);
        assert_eq!(both_doc.permission_prompt, None, "{combined_strip}");
        assert_eq!(both_doc.status.as_ref().map(|s| s.text.as_str()), Some("Working..."));
        assert!(agent_text(&both_doc).is_empty(), "{:?}", agent_text(&both_doc));
    }

    // Counterexamples: a lone `↓ 1 more` row, six leading spaces, or more than four subagent rows fail closed.
    for bad_strip in [
        "  ↓ 1 more".to_owned(),
        "      ● Agent(self: Worker) · Gemini Carbon  Editing · 1s".to_owned(),
        (1..=5)
            .map(|n| format!("  ● Agent(self: Worker {n}) · Gemini Carbon  Editing · {n}s"))
            .collect::<Vec<_>>()
            .join("\n"),
    ] {
        let bad = format!("> Check build\n● Ran (cargo check)\n{rule}\n>\n{rule}\n{bad_strip}\n{rule}\nesc to cancel");
        assert!(
            read(&bad).permission_prompt.is_some(),
            "unproved strip must stay guarded: {bad_strip}"
        );
    }
}
