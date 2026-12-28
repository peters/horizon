//! Reader tests for `show` lines on the screens of Claude Code and Codex.

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{
    AgentKind, BlockBody, ConversationDocument, Node, QuietRow, derive_lane_summary, parse_lane_line, parse_show_line,
    quiet_row_at,
};

const COLUMNS: usize = 120;

fn agent_nodes(doc: &ConversationDocument) -> &[Node] {
    doc.blocks
        .iter()
        .rev()
        .find_map(|block| match &block.body {
            BlockBody::Agent(nodes) => Some(nodes.as_slice()),
            _ => None,
        })
        .expect("agent block")
}

fn turn(kind: AgentKind, rows: &[&str]) -> ConversationDocument {
    let (person, agent) = match kind {
        AgentKind::Claude => ("❯ ", "● "),
        AgentKind::Codex => ("› ", "• "),
        other => panic!("unexpected kind {other:?}"),
    };
    let mut lines = vec![format!("{person}Check the tide table")];
    lines.extend(rows.iter().enumerate().map(|(idx, row)| match (idx, *row) {
        (0, row) => format!("{agent}{row}"),
        (_, "") => String::new(),
        (_, row) => format!("  {row}"),
    }));
    build(kind, &TerminalLines::from_raw_lines_cols(0, COLUMNS, &lines), None)
}

fn quiet_rows(doc: &ConversationDocument) -> Vec<QuietRow> {
    let nodes = agent_nodes(doc);
    (0..nodes.len()).filter_map(|idx| quiet_row_at(nodes, idx)).collect()
}

#[test]
fn a_show_line_directly_above_the_lane_line_keeps_both_lines() {
    let short = "[show tide] Faster search | number: 140 -> 28 ms";
    let long =
        "[show tide] Faster search in the seasonal tide table | number: 140 -> 28 ms | says: The list opens at once.";
    let lane = "[lane tide] working | title: Tide table | 1 done";
    for kind in [AgentKind::Claude, AgentKind::Codex] {
        for show in [short, long] {
            for rows in [vec!["Done.", "", show, lane], vec!["Done.", "", show, "", lane]] {
                let doc = turn(kind, &rows);
                let expected = vec![
                    QuietRow::Show(parse_show_line(show).expect("show")),
                    QuietRow::Lane(parse_lane_line(lane).expect("lane")),
                ];
                assert_eq!(quiet_rows(&doc), expected, "{kind:?} {rows:?}");
                let summary = derive_lane_summary(&doc).expect("the lane of the session");
                assert_eq!(summary.slug, "tide", "{kind:?} {rows:?}");
            }
        }
    }
}

#[test]
fn a_show_line_that_wraps_before_a_field_stays_one_line() {
    let rows = [
        "[show tide] Faster search in the seasonal tide table of the harbour | number: 140 -> 28 ms",
        "| says: The list opens at once on a slow connection. | step: 2",
    ];
    let expected = parse_show_line(&rows.join(" ")).expect("show");
    for kind in [AgentKind::Claude, AgentKind::Codex] {
        let doc = turn(kind, &rows);
        assert_eq!(quiet_rows(&doc), vec![QuietRow::Show(expected.clone())], "{kind:?}");
    }
}
