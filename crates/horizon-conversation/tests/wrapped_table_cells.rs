//! Space-aligned tables can wrap the heading and individual cells.

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, IncrementalDocumentBuilder, Inline, Node, build_paged_history};

const HEADER: &str = "  ━━━━━━━━━ ━━━━━━━━━━━━━━━ ━━━━━━━━━━━━━";
const RULE: &str = "  ───────── ─────────────── ─────────────";

fn reply(kind: AgentKind, body: &[&str]) -> Vec<Node> {
    let (person, agent) = if kind == AgentKind::Claude {
        ("❯ Read.", "● Routes")
    } else {
        ("› Read.", "• Routes")
    };
    let mut rows = vec![person, "", agent, ""];
    rows.extend_from_slice(body);
    let mut live = IncrementalDocumentBuilder::new(kind);
    let mut previous = None;
    for end in 1..=rows.len() {
        let input = TerminalLines::from_raw_lines(103, &rows[..end]);
        let full = build(kind, &input, previous.as_ref());
        assert_eq!(live.build(&input), &full, "{kind:?} step {end}");
        assert_eq!(full.validate(), Ok(()));
        assert!(full.permission_prompt.is_none());
        previous = Some(full);
    }
    let full = previous.expect("message");
    let input = TerminalLines::from_raw_lines(103, &rows);
    assert_eq!(build_paged_history(kind, &input, 2).blocks, full.blocks);
    assert_eq!(full.blocks.len(), 2);
    let BlockBody::Agent(nodes) = &full.blocks[1].body else {
        panic!("missing reply");
    };
    nodes.clone()
}

fn cells(row: &[Vec<Inline>]) -> Vec<String> {
    row.iter()
        .map(|cell| cell.iter().map(|run| run.text.as_str()).collect())
        .collect()
}

#[test]
fn keep_the_heading_and_join_continuations_in_their_own_column() {
    let body = [
        "   Route     Shade           Score",
        "                             range",
        HEADER,
        "   North     Red             Between",
        "             and green       two and",
        "             together        five",
        "             in one wave",
        RULE,
        "   South     Yellow          Between",
        "             and green       six and",
        "             together        nine",
        "             in one wave",
        "",
        "  Done.",
    ];
    for kind in [AgentKind::Claude, AgentKind::Codex] {
        let nodes = reply(kind, &body);
        let [Node::Paragraph(_), Node::Table { head, rows }, Node::Paragraph(_)] = nodes.as_slice() else {
            panic!("expected exactly one table: {nodes:?}");
        };
        assert_eq!(cells(head), ["Route", "Shade", "Score range"]);
        assert_eq!(rows.len(), 2);
        assert_eq!(
            cells(&rows[0]),
            ["North", "Red and green together in one wave", "Between two and five"]
        );
        assert_eq!(
            cells(&rows[1]),
            ["South", "Yellow and green together in one wave", "Between six and nine"]
        );
    }
}

#[test]
fn a_new_heading_starts_a_separate_table() {
    let body = [
        "   Route     Shade           Score",
        HEADER,
        "   North     Red             Low",
        RULE,
        "   South     Yellow          High",
        "",
        "   Pier      Boat            Level",
        HEADER,
        "   East      Small           Low",
        RULE,
        "   West      Large           High",
    ];
    for kind in [AgentKind::Claude, AgentKind::Codex] {
        let nodes = reply(kind, &body);
        let heads = nodes
            .iter()
            .filter_map(|node| match node {
                Node::Table { head, .. } => Some(cells(head)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(heads, [["Route", "Shade", "Score"], ["Pier", "Boat", "Level"]]);
    }
}

#[test]
fn different_column_boundaries_give_no_evidence_for_merging_cells() {
    let body = [
        "   Route     Shade           Score",
        HEADER,
        "   North     Red             Low",
        "             and green       water",
        "  ─────── ───────────────── ─────────────",
        "   South     Yellow          High",
    ];
    for kind in [AgentKind::Claude, AgentKind::Codex] {
        let nodes = reply(kind, &body);
        let separate_cells = nodes.iter().filter_map(|node| match node {
            Node::Table { rows, .. } => Some(rows),
            _ => None,
        });
        let fields = separate_cells.flatten().flat_map(|row| cells(row)).collect::<Vec<_>>();
        assert!(fields.iter().any(|text| text == "Red"));
        assert!(!fields.iter().any(|text| text == "Red and green"));
    }
}

#[test]
fn the_link_on_a_short_continuation_stays_in_its_original_cell() {
    let body = [
        "   Route     Shade           Score",
        HEADER,
        "   North     Red             Low",
        "             \x1b]8;;https://example.invalid/green\x07and green\x1b]8;;\x07",
        RULE,
        "   South     Yellow          High",
        "  This paragraph stays below the table.",
    ];
    for kind in [AgentKind::Claude, AgentKind::Codex] {
        let nodes = reply(kind, &body);
        let [Node::Paragraph(_), Node::Table { rows, .. }, Node::Paragraph(_)] = nodes.as_slice() else {
            panic!("expected exactly one table followed by text: {nodes:?}");
        };
        assert_eq!(rows.len(), 2, "{kind:?}: {nodes:?}");
        let targets = rows[0][1]
            .iter()
            .filter_map(|run| run.link.as_deref())
            .collect::<Vec<_>>();
        assert_eq!(targets, ["https://example.invalid/green"]);
        assert_eq!(cells(&rows[0]), ["North", "Red and green", "Low"]);
    }
}

#[test]
fn the_final_record_is_not_a_footer_and_a_real_draft_stays_hidden() {
    for draft in [false, true] {
        let mut body = vec![
            "   Route     Shade           Score",
            HEADER,
            "   North     Red             Low",
            RULE,
            "   South     Yellow          High",
            RULE,
            "   East      Green           Mid",
        ];
        if draft {
            body.extend(["", "────────────────────", "❯ unsent text", "────────────────────"]);
        }
        let nodes = reply(AgentKind::Claude, &body);
        let [Node::Paragraph(_), Node::Table { rows, .. }] = nodes.as_slice() else {
            panic!("expected one table without draft text: {nodes:?}");
        };
        assert_eq!(rows.len(), 3);
        assert_eq!(cells(&rows[2]), ["East", "Green", "Mid"]);
    }
}
