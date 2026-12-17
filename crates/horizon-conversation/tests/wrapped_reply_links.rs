//! The terminal can repeat one OSC 8 target on both sides of a row break.

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, IncrementalDocumentBuilder, Node, build_paged_history};

const TARGET: &str = "https://example.invalid:8443/entry/archive/tide-facts/june-2026#plan";
const HEAD: &str = "https://example.invalid:8443/entry/archive/tide-facts";
const TAIL: &str = "/june-2026#plan";

fn link(text: &str, target: &str) -> String {
    format!("\x1b]8;;{target}\x1b\\{text}\x1b]8;;\x1b\\")
}

fn reply(kind: AgentKind, left: &str, right: &str) -> String {
    let (person, agent) = if kind == AgentKind::Claude {
        ("❯ Read.", "⏺ See")
    } else {
        ("› Read.", "• See")
    };
    let first = format!("{agent} {left}");
    let second = format!("  {right}");
    let rows = [person, "", &first, &second];
    let input = TerminalLines::from_raw_lines(103, rows);
    let mut live = IncrementalDocumentBuilder::new(kind);
    let before = live.build(&TerminalLines::from_raw_lines(103, &rows[..3]));
    let full = build(kind, &input, Some(before));
    assert_eq!(live.build(&input), &full);
    assert_eq!(build_paged_history(kind, &input, 2).blocks, full.blocks);
    assert_eq!(full.validate(), Ok(()));
    assert!(full.permission_prompt.is_none());
    assert_eq!(full.agent_sent_files, []);
    let BlockBody::Agent(nodes) = &full.blocks[1].body else {
        panic!("missing reply");
    };
    let [Node::Paragraph(runs)] = nodes.as_slice() else {
        panic!("expected a paragraph");
    };
    let text: String = runs.iter().map(|run| run.text.as_str()).collect();
    if text == format!("See {TARGET}") {
        let label: String = runs
            .iter()
            .filter(|run| run.link.as_deref() == Some(TARGET))
            .map(|run| run.text.as_str())
            .collect();
        assert_eq!(label, TARGET);
    }
    text
}

#[test]
fn a_wrapped_address_matches_the_explicit_destination() {
    for kind in [AgentKind::Claude, AgentKind::Codex] {
        let start = link(HEAD, TARGET);
        let end = link(TAIL, TARGET);
        assert_eq!(reply(kind, &start, &end), format!("See {TARGET}"));
        let bold = link(&format!("\x1b[1m{HEAD}\x1b[0m"), TARGET);
        assert_eq!(reply(kind, &bold, &end), format!("See {TARGET}"));
    }
}

#[test]
fn two_labels_or_different_targets_keep_their_space() {
    for kind in [AgentKind::Claude, AgentKind::Codex] {
        for (start, end) in [
            (HEAD.to_owned(), TAIL.to_owned()),
            (link(HEAD, TARGET), TAIL.to_owned()),
            (link(HEAD, HEAD), link(TAIL, TARGET)),
            (link(HEAD, HEAD), link(TAIL, HEAD)),
        ] {
            assert_eq!(reply(kind, &start, &end), format!("See {HEAD} {TAIL}"));
        }
        let label = "the detailed view of all southern tide charts and recent forecasts";
        assert_eq!(
            reply(kind, &link(label, TARGET), &link("here", TARGET)),
            format!("See {label} here")
        );
    }
}

#[test]
fn explicit_code_keeps_its_rows() {
    for (kind, person, agent) in [
        (AgentKind::Claude, "❯ Read.", "⏺ ~~~text"),
        (AgentKind::Codex, "› Read.", "• ~~~text"),
    ] {
        let start = format!("  {}", link(HEAD, TARGET));
        let end = format!("  {}", link(TAIL, TARGET));
        let input = TerminalLines::from_raw_lines(103, [person, "", agent, &start, &end, "  ~~~"]);
        let full = build(kind, &input, None);
        let BlockBody::Agent(nodes) = &full.blocks[1].body else {
            panic!("missing reply");
        };
        let [Node::Code { text, .. }] = nodes.as_slice() else {
            panic!("expected code");
        };
        assert_eq!(text, &format!("{HEAD}\n{TAIL}"));
    }
}
