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
