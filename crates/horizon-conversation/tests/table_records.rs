//! A row of a table that wraps is one record (CONV-156).

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, IncrementalDocumentBuilder, Inline, Node, build_paged_history};

const HEAVY: &str = "  ━━━━━━━━━━━━━━━━━━  ━━━━━━━━  ━━━━━━━━━━━━━━━━━━━━";
const LIGHT: &str = "  ──────────────────  ────────  ────────────────────";

/// Read a reply. Each length must give the same document in one step, in many
/// steps and in pages.
fn reply(kind: AgentKind, body: &[&str]) -> Vec<Node> {
    let mut rows = match kind {
        AgentKind::Claude => vec!["❯ Show the beds.", "", "● The beds:", ""],
        _ => vec!["› Show the beds.", "", "• The beds:", ""],
    };
    rows.extend_from_slice(body);
    let mut live = IncrementalDocumentBuilder::new(kind);
    let mut previous = None;
    for end in 1..=rows.len() {
        let input = TerminalLines::from_raw_lines(40, &rows[..end]);
        let full = build(kind, &input, previous.as_ref());
        assert_eq!(live.build(&input), &full, "{kind:?} step {end}");
        assert_eq!(full.validate(), Ok(()));
        for page in [2, 5, 9] {
            let paged = build_paged_history(kind, &input, page);
            assert_eq!(paged.blocks, full.blocks, "{kind:?} step {end}, page {page}");
        }
        previous = Some(full);
    }
    let full = previous.expect("document");
    let [_, reply] = full.blocks.as_slice() else {
        panic!("expected a prompt and a reply: {:?}", full.blocks);
    };
    let BlockBody::Agent(nodes) = &reply.body else {
        panic!("missing reply: {reply:?}");
    };
    nodes.clone()
}

fn tables(nodes: &[Node]) -> Vec<Vec<Vec<String>>> {
    let text = |cell: &Vec<Inline>| cell.iter().map(|run| run.text.as_str()).collect::<String>();
    nodes
        .iter()
        .filter_map(|node| match node {
            Node::Table { head, rows } => Some(
                std::iter::once(head)
                    .chain(rows)
                    .map(|row| row.iter().map(text).collect())
                    .collect(),
            ),
            _ => None,
        })
        .collect()
}

const NORTH: [&str; 3] = [
    "   1 North bed near   Carrots   Water it each day",
    "   the old shed                 until the rain",
    "   wall                         comes back.",
];
const SOUTH: [&str; 2] = [
    "   2 South bed        Beans     Leave it to rest",
    "   behind the gate              for the winter.",
];

#[test]
fn a_codex_record_can_continue_in_its_first_column() {
    let mut body = vec!["   Bed                Crop      Next step", HEAVY];
    body.extend(NORTH);
    body.push(LIGHT);
    body.extend(SOUTH);
    body.extend([LIGHT, "   3 Pond             None      Nothing", "", "  Done."]);
    let nodes = reply(AgentKind::Codex, &body);
    assert_eq!(
        tables(&nodes),
        [[
            ["Bed", "Crop", "Next step"],
            [
                "1 North bed near the old shed wall",
                "Carrots",
                "Water it each day until the rain comes back."
            ],
            [
                "2 South bed behind the gate",
                "Beans",
                "Leave it to rest for the winter."
            ],
            ["3 Pond", "None", "Nothing"],
        ]]
    );
    assert!(matches!(nodes.last(), Some(Node::Paragraph(_))), "{nodes:?}");
}

#[test]
fn a_codex_table_is_complete_from_its_first_rule() {
    let head = [
        "   Bed in the north   Crop      Next step for the",
        "   garden                       spring",
        HEAVY,
    ];
    let header = ["Bed in the north garden", "Crop", "Next step for the spring"];
    assert_eq!(tables(&reply(AgentKind::Codex, &head)), [[header]]);

    let record = [
        "1 North bed near the old shed wall",
        "Carrots",
        "Water it each day until the rain comes back.",
    ];
    let one: Vec<_> = head.into_iter().chain(NORTH).collect();
    assert_eq!(tables(&reply(AgentKind::Codex, &one)), [[header, record]]);
    let ruled: Vec<_> = one.iter().copied().chain([LIGHT]).collect();
    assert_eq!(tables(&reply(AgentKind::Codex, &ruled)), [[header, record]]);
    let ended: Vec<_> = one.iter().copied().chain(["", "  Done."]).collect();
    let nodes = reply(AgentKind::Codex, &ended);
    assert_eq!(tables(&nodes), [[header, record]]);
    assert!(matches!(nodes.last(), Some(Node::Paragraph(_))), "{nodes:?}");
}

#[test]
fn wide_characters_do_not_move_the_columns_of_a_codex_table() {
    let body = [
        "   Bed                Crop      Next step",
        HEAVY,
        "   ✅✅ North bed     ✅ yes    Water it each day",
        "   near the shed                until the rain",
        LIGHT,
        "   ❌ South bed       ❌ no     Rest",
    ];
    assert_eq!(
        tables(&reply(AgentKind::Codex, &body)),
        [[
            ["Bed", "Crop", "Next step"],
            [
                "✅✅ North bed near the shed",
                "✅ yes",
                "Water it each day until the rain"
            ],
            ["❌ South bed", "❌ no", "Rest"],
        ]]
    );
}

#[test]
fn a_claude_box_with_one_wrapped_record_has_one_row() {
    let body = [
        "  ┌──────────────┬──────────────────────┐",
        "  │     Bed      │  What to do next in  │",
        "  │              │      the spring      │",
        "  ├──────────────┼──────────────────────┤",
        "  │              │ Water it each day    │",
        "  │ North bed    │ until the rain comes │",
        "  │              │ back.                │",
        "  └──────────────┴──────────────────────┘",
    ];
    let expected = [[
        ["Bed", "What to do next in the spring"],
        ["North bed", "Water it each day until the rain comes back."],
    ]];
    assert_eq!(tables(&reply(AgentKind::Claude, &body)), expected);
}

#[test]
fn separate_rows_below_one_rule_stay_separate() {
    // The header is at the left, so a person or a tool drew this box.
    let drawn = [
        "  ┌───────────┬─────────┐",
        "  │ Bed       │ Crop    │",
        "  ├───────────┼─────────┤",
        "  │ north bed │ carrots │",
        "  │ south bed │ beans   │",
        "  └───────────┴─────────┘",
    ];
    // The header is in the center, but the second row had space in the first.
    let centered = [
        "  ┌───────────┬─────────┐",
        "  │    Bed    │  Crop   │",
        "  ├───────────┼─────────┤",
        "  │ north     │ beans   │",
        "  │ south bed │ carrots │",
        "  └───────────┴─────────┘",
    ];
    for body in [drawn, centered] {
        let found = tables(&reply(AgentKind::Claude, &body));
        assert_eq!(found[0].len(), 3, "{found:?}");
    }
}

/// A joined record has more columns than the terminal, but the rows below the
/// table must keep the width of the terminal as their limit.
#[test]
fn a_joined_record_does_not_hide_the_width_of_the_terminal() {
    let mut body = vec!["   Bed                Crop      Next step", HEAVY];
    body.extend(NORTH);
    body.push(LIGHT);
    body.extend(SOUTH);
    body.extend([
        "",
        "  Read the plan in /srv/garden/north-side/beds/",
        "  water-plan.md before you start.",
    ]);
    let nodes = reply(AgentKind::Codex, &body);
    let Some(Node::Paragraph(text)) = nodes.last() else {
        panic!("missing paragraph: {nodes:?}");
    };
    let text: String = text.iter().map(|run| run.text.as_str()).collect();
    assert_eq!(
        text,
        "Read the plan in /srv/garden/north-side/beds/water-plan.md before you start."
    );
}
