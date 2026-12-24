//! Codex draws a table that is too wide for the screen as records.

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{
    AgentKind, BlockBody, IncrementalDocumentBuilder, Inline, InlineStyle, Node, build_paged_history,
};

const LABEL: &str = "\x1b[1;38;2;249;226;175m";
const RULE: &str = "  \x1b[38;2;56;61;70m───────────────────────────────────────────────────────\x1b[0m";

fn label(text: &str) -> String {
    format!("   {LABEL}{text}\x1b[0m")
}

fn beside(name: &str, value: &str) -> String {
    let space = " ".repeat("Next step".len() + 2 - name.len());
    format!("{}{space}{value}", label(name))
}

/// Read a reply. Each length must give the same document in one step, in many
/// steps and in pages.
fn read(body: &[String]) -> Vec<Node> {
    let mut rows = vec![
        "› Show the beds.".to_owned(),
        String::new(),
        "• The beds:".to_owned(),
        String::new(),
    ];
    rows.extend_from_slice(body);
    read_rows(&rows)
}

fn read_rows(rows: &[String]) -> Vec<Node> {
    let mut live = IncrementalDocumentBuilder::new(AgentKind::Codex);
    let mut previous = None;
    for end in 1..=rows.len() {
        let input = TerminalLines::from_raw_lines(40, &rows[..end]);
        let full = build(AgentKind::Codex, &input, previous.as_ref());
        assert_eq!(live.build(&input), &full, "step {end}");
        assert_eq!(full.validate(), Ok(()));
        for page in [2, 5, 9] {
            let paged = build_paged_history(AgentKind::Codex, &input, page);
            assert_eq!(paged.blocks, full.blocks, "step {end}, page {page}");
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

fn text(cell: &[Inline]) -> String {
    cell.iter().map(|run| run.text.as_str()).collect()
}

fn table(node: &Node) -> Vec<Vec<String>> {
    let Node::Table { head, rows } = node else {
        panic!("expected a table: {node:?}");
    };
    std::iter::once(head)
        .chain(rows)
        .map(|row| row.iter().map(|cell| text(cell)).collect())
        .collect()
}

fn aligned() -> Vec<String> {
    vec![
        beside("Bed", "North"),
        beside("Crop", "Carrots and beans together, because the soil is"),
        "              deep there".to_owned(),
        beside("Next step", "Sow \x1b[38;2;166;227;161mh12\x1b[0m again"),
        RULE.to_owned(),
        beside("Bed", "South"),
        beside("Crop", ""),
        beside("Next step", "Rest"),
    ]
}

#[test]
fn values_beside_their_labels_are_one_table() {
    let mut body = aligned();
    body.extend([String::new(), "  Done.".to_owned()]);
    let nodes = read(&body);
    let [Node::Paragraph(_), records, Node::Paragraph(_)] = nodes.as_slice() else {
        panic!("expected exactly one table: {nodes:?}");
    };
    assert_eq!(
        table(records),
        [
            ["Bed", "Crop", "Next step"],
            [
                "North",
                "Carrots and beans together, because the soil is deep there",
                "Sow h12 again"
            ],
            ["South", "", "Rest"],
        ]
    );
}

#[test]
fn values_below_their_labels_are_one_table() {
    let nodes = read(&[
        label("Bed"),
        "    North".to_owned(),
        label("Water, hose and pump that"),
        label("the gardener needs"),
        "    Pump p4 runs before the sun".to_owned(),
        "    comes up".to_owned(),
        RULE.to_owned(),
        label("Bed"),
        String::new(),
        label("Water, hose and pump that"),
        label("the gardener needs"),
        "    None".to_owned(),
        String::new(),
        "  Done.".to_owned(),
    ]);
    let [Node::Paragraph(_), records, Node::Paragraph(_)] = nodes.as_slice() else {
        panic!("expected exactly one table: {nodes:?}");
    };
    assert_eq!(
        table(records),
        [
            ["Bed", "Water, hose and pump that the gardener needs"],
            ["North", "Pump p4 runs before the sun comes up"],
            ["", "None"],
        ]
    );
}

#[test]
fn a_reply_can_start_with_the_table() {
    for (body, columns) in [(aligned(), 3), (grid(), 2)] {
        let mut rows = vec!["› Show the beds.".to_owned(), String::new()];
        rows.extend(body);
        rows[2] = rows[2].replacen("  ", "• ", 1);
        let nodes = read_rows(&rows);
        let [node] = nodes.as_slice() else {
            panic!("expected exactly one table: {nodes:?}");
        };
        let table = table(node);
        assert_eq!((table.len(), table[0].len()), (3, columns), "{table:?}");
    }
}

#[test]
fn a_table_below_a_heading_does_not_take_the_heading() {
    let mut body = vec!["  \x1b[1m## Beds\x1b[0m".to_owned(), String::new()];
    body.extend(aligned());
    let nodes = read(&body);
    let [Node::Paragraph(_), Node::Heading { .. }, records] = nodes.as_slice() else {
        panic!("expected a heading and a table: {nodes:?}");
    };
    assert_eq!(table(records)[0], ["Bed", "Crop", "Next step"]);
}

#[test]
fn two_bold_rows_are_not_a_table() {
    for (first, second) in [("## Beds", "### Summary"), ("Status of each bed:", "Ready:")] {
        let nodes = read(&[
            format!("  \x1b[1m{first}\x1b[0m"),
            String::new(),
            format!("  \x1b[1m{second}\x1b[0m"),
            String::new(),
            "  - The north bed has water.".to_owned(),
        ]);
        assert!(
            !nodes.iter().any(|node| matches!(node, Node::Table { .. })),
            "{first}: {nodes:?}"
        );
    }
}

fn grid() -> Vec<String> {
    vec![
        format!("   {LABEL}Bed     Crop\x1b[0m"),
        "  ━━━━━━  ━━━━━━━━".to_owned(),
        "   North   Carrots".to_owned(),
        "  ──────  ────────".to_owned(),
        "   South   Beans".to_owned(),
    ]
}

#[test]
fn a_table_with_a_heading_rule_stays_a_grid() {
    let nodes = read(&grid());
    let [Node::Paragraph(_), node] = nodes.as_slice() else {
        panic!("expected exactly one table: {nodes:?}");
    };
    assert_eq!(table(node), [["Bed", "Crop"], ["North", "Carrots"], ["South", "Beans"]]);
}

#[test]
fn a_cell_keeps_code_and_bold_text_in_a_grid_and_in_a_record() {
    const CODE: &str = "\x1b[38;2;166;227;161m";
    let grid = [
        format!("  {LABEL}Bed\x1b[0m     {LABEL}State\x1b[0m"),
        "  \x1b[38;2;56;61;70m━━━━━━━ ━━━━━━━━━━━━━━━━\x1b[0m".to_owned(),
        format!("  {CODE}north\x1b[0m   \x1b[1mdry\x1b[0m and warm"),
        "  \x1b[38;2;56;61;70m─────── ────────────────\x1b[0m".to_owned(),
        "  south   wet".to_owned(),
    ];
    let mut record = aligned();
    record.remove(2);
    record[0] = beside("Bed", &format!("{CODE}north\x1b[0m"));
    record[1] = beside("Crop", "\x1b[1mdry\x1b[0m and warm");
    for rows in [grid.to_vec(), record] {
        let nodes = read(&rows);
        let Some(Node::Table { head, rows, .. }) = nodes.last() else {
            panic!("expected a table: {nodes:?}");
        };
        let styles = |cell: &[Inline]| cell.iter().map(|run| (run.text.clone(), run.style)).collect::<Vec<_>>();
        assert!(
            head.iter().flatten().all(|run| run.style == InlineStyle::NONE),
            "{head:?}"
        );
        assert_eq!(styles(&rows[0][0]), [("north".to_owned(), InlineStyle::CODE)]);
        assert_eq!(
            styles(&rows[0][1]),
            [
                ("dry".to_owned(), InlineStyle::BOLD),
                (" and warm".to_owned(), InlineStyle::NONE)
            ]
        );
        assert!(
            rows[1].iter().flatten().all(|run| run.style == InlineStyle::NONE),
            "{rows:?}"
        );
    }
}

#[test]
fn a_table_in_one_color_has_no_code() {
    // The program draws all text of the table in a color of its own. Dim text
    // is not code.
    const TEXT: &str = "\x1b[38;2;205;214;244m";
    let nodes = read(&[
        format!("  {TEXT}Bed     State\x1b[0m"),
        format!("  {TEXT}━━━━━━━ ━━━━━━━━━━━━━━━━\x1b[0m"),
        format!("  {TEXT}north   dry and warm\x1b[0m"),
        format!("  {TEXT}─────── ────────────────\x1b[0m"),
        format!("  {TEXT}south   \x1b[38;2;110;110;110mwet\x1b[0m"),
    ]);
    let Some(Node::Table { rows, .. }) = nodes.last() else {
        panic!("expected a table: {nodes:?}");
    };
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .flatten()
            .flatten()
            .all(|run| run.style == InlineStyle::NONE),
        "{rows:?}"
    );
}
