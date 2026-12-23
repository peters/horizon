//! Lists in a reply of Agy 1.6.2: each deeper level adds four columns, and a
//! wrapped row stands in the column of the marker.

mod outline;

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, Node};
use outline::outline;

const PROMPT: &str = "> Lag en liste.\n\n";

fn read(reply: &str) -> ConversationDocument {
    let screen = format!("{PROMPT}{reply}");
    let doc = build(AgentKind::Agy, &TerminalLines::from_raw_lines(0, screen.lines()), None);
    assert_eq!(doc.validate(), Ok(()));
    doc
}

#[test]
fn a_wrapped_row_stays_in_its_nested_item() {
    let doc = read(
        "  Fire deler av huset er klare for arbeid i\n  mars:\n\n  • Bed og kasser\n      • Varm del\n          \
         • Tomater og chili og paprika med\n          støttebånd helt opp\n          • Smale kasser med urter\n      \
         • Sval del\n",
    );
    assert_eq!(
        outline(&doc),
        [
            "text:Fire deler av huset er klare for arbeid i mars:",
            "text:Bed og kasser",
            "text:Varm del",
            "text:Tomater og chili og paprika med støttebånd helt opp",
            "text:Smale kasser med urter",
            "text:Sval del",
        ]
    );
}

/// The reader joins the wrapped cells of the table. The joined row is wider
/// than the panel and does not show where the program wrapped the list.
#[test]
fn a_table_does_not_change_the_rows_of_a_list() {
    let doc = read(
        "  Klar for arbeid når våren kommer til kysten:\n\n  • Tomater og chili og paprika med\n  støttebånd helt \
         opp\n  • Smale kasser med urter\n\n   Vekst    │ Vann        │ Merknad\n  ──────────┼─────────────┼──────────────\n   \
         Tomat    │ Jevnt og    │ Trenger mye\n            │ dypt        │ lys og varme\n   Vårløk   │ Moderat     │ \
         Tåler kulde\n",
    );
    assert_eq!(
        outline(&doc),
        [
            "text:Klar for arbeid når våren kommer til kysten:",
            "text:Tomater og chili og paprika med støttebånd helt opp",
            "text:Smale kasser med urter",
            "table",
        ]
    );
}

/// Prose reaches column 49 here, and the nested item ends two columns earlier.
#[test]
fn an_item_wraps_before_the_edge_that_prose_reaches() {
    let doc = read(
        "  Alle kasser står klare når våren kommer til oss\n\n  • Kasser\n      • Planter langs espalier av trevirke\n      \
         gran\n      • Bed\n",
    );
    assert_eq!(
        outline(&doc)[1..],
        [
            "text:Kasser",
            "text:Planter langs espalier av trevirke gran",
            "text:Bed"
        ]
    );
}

/// A short item with a sentence of its own below it keeps the two apart.
#[test]
fn a_sentence_below_a_short_item_is_its_own_paragraph() {
    let doc = read(
        "  Alle kasser står klare når våren kommer hitt.\n\n  1. Regn ut vannet.\n  vannet telles sju ganger i uken.\n",
    );
    assert_eq!(
        outline(&doc)[1..],
        ["text:Regn ut vannet.", "text:vannet telles sju ganger i uken."]
    );
}

/// Agy paints a heading without its marker (CONV-179).
#[test]
fn a_painted_heading_keeps_its_level() {
    let doc = read(
        "  \u{1b}[1m Spring plan for the beds \u{1b}[0m\n\n  \u{1b}[1;4m1. Planlegging og oppsett\u{1b}[0m\n\n  Start med \
         \u{1b}[1mjorda\u{1b}[0m.\n\n  \u{1b}[1mVann og næring\u{1b}[0m\n\n  \u{1b}[1mViktig:\u{1b}[0m Sjekk ventilen.\n\n  \
         1. \u{1b}[1mRens\u{1b}[0m\n",
    );
    let BlockBody::Agent(nodes) = &doc.blocks[1].body else {
        panic!("a reply: {:?}", doc.blocks[1]);
    };
    let levels: Vec<_> = nodes
        .iter()
        .map(|node| match node {
            Node::Heading { level, .. } => Some(*level),
            _ => None,
        })
        .collect();
    assert_eq!(levels, [Some(1), Some(2), None, Some(3), None, None]);
    assert_eq!(
        outline(&doc)[1..4],
        [
            "text:1. Planlegging og oppsett",
            "text:Start med jorda.",
            "text:Vann og næring"
        ]
    );
}

/// Agy paints a task without a bullet (CONV-179).
#[test]
fn painted_tasks_are_a_task_list() {
    let doc = read(
        "  Arbeid i drivhuset:\n\n  [✓] Rens rennene\n  [ ] Test ventilen i det lange bedet ved\n  østveggen\n  [ ] Vann urtene\n",
    );
    let BlockBody::Agent(nodes) = &doc.blocks[1].body else {
        panic!("a reply: {:?}", doc.blocks[1]);
    };
    let Some(Node::List { items, .. }) = nodes.get(1) else {
        panic!("a task list: {nodes:?}");
    };
    let tasks: Vec<_> = items.iter().map(|item| item.task).collect();
    assert_eq!(tasks, [Some(true), Some(false), Some(false)]);
}

/// The depth and the text of each paragraph in the lists of `nodes`.
fn levels(nodes: &[Node], depth: usize, out: &mut Vec<(usize, String)>) {
    for node in nodes {
        match node {
            Node::List { items, .. } => items.iter().for_each(|item| levels(&item.nodes, depth + 1, out)),
            Node::Paragraph(spans) => out.push((depth, spans.iter().map(|span| span.text.as_str()).collect())),
            _ => {}
        }
    }
}

fn reply_levels(reply: &str) -> Vec<(usize, String)> {
    let doc = read(reply);
    let BlockBody::Agent(nodes) = &doc.blocks[1].body else {
        panic!("a reply: {:?}", doc.blocks[1]);
    };
    let mut out = Vec::new();
    levels(nodes, 0, &mut out);
    out
}

#[test]
fn a_row_left_of_a_nested_item_is_not_a_part_of_it() {
    let found = reply_levels(
        "  1. Høsting\n      • Plukk modne tomater\n      • Noter avling og vær i dagboken hver dag\n  Regelmessig \
         høsting stimulerer plantene.\n",
    );
    let expected = [
        (1, "Høsting"),
        (2, "Plukk modne tomater"),
        (2, "Noter avling og vær i dagboken hver dag"),
        (0, "Regelmessig høsting stimulerer plantene."),
    ];
    assert_eq!(found, expected.map(|(depth, text)| (depth, text.to_string())));
}

#[test]
fn a_nested_item_stays_nested_below_a_long_item() {
    let found = reply_levels(
        "  1. Vask huset grundig og gjør alle benkene klare. Derfor\n  kombinerer vi rengjøring med forsiktig\n  \
         oppvarming, slik at de første spirene får det godt.\n      • Legg dobbel duk klar over kasser med spinat,\n      \
         løk og tidlig reddik.\n  2. Utplanting og oppbinding av plantene når\n  jordtemperaturen i bedene holder seg \
         stabilt over ti\n  grader, er det tid for å flytte plantene over i sine\n  faste voksesteder. God avstand \
         forebygger\n  både gråskimmel og meldugg senere på sommeren.\n      • Bland inn moden kompost og litt kull i de\n      \
         øverste tjue centimeterne av bedet.\n      • Sett plantene dypt\n",
    );
    let depths = found.iter().map(|(depth, _)| *depth).collect::<Vec<_>>();
    assert_eq!(depths, [1, 2, 1, 2, 2], "{found:?}");
    assert_eq!(
        found[3].1,
        "Bland inn moden kompost og litt kull i de øverste tjue centimeterne av bedet."
    );
}

#[test]
fn a_rule_below_a_table_is_not_text() {
    let doc = read(
        "  Vekster:\n\n   Vekst    │ Vann\n  ──────────┼─────────\n   Tomat    │ Jevnt\n   Vårløk   │ Moderat\n  \
         ──────\n  Neste del handler om vann.\n",
    );
    assert_eq!(
        outline(&doc),
        ["text:Vekster:", "table", "text:Neste del handler om vann."]
    );
}

/// A long path does not fit after its bullet, and Agy starts it on the next row.
#[test]
fn a_bullet_alone_on_its_row_starts_an_item() {
    let doc = read(
        "  Se på disse filene i mappen for drivhuset:\n\n  • Varm del\n      •\n      \
         drivhus/varm-del/tomater/plan-for-mars.md\n      • Urter\n  •\n  drivhus/sval-del/salat/plan-for-april-og-mai.md\n  \
         • Bed\n",
    );
    assert_eq!(
        outline(&doc)[1..],
        [
            "text:Varm del",
            "text:drivhus/varm-del/tomater/plan-for-mars.md",
            "text:Urter",
            "text:drivhus/sval-del/salat/plan-for-april-og-mai.md",
            "text:Bed",
        ]
    );
    let BlockBody::Agent(nodes) = &doc.blocks[1].body else {
        panic!("a reply: {:?}", doc.blocks[1]);
    };
    let Some(Node::List { items, .. }) = nodes.last() else {
        panic!("a list: {nodes:?}");
    };
    assert_eq!(items.len(), 3, "{items:?}");
}

/// Code directly below an item stands deeper than the rows of the item.
#[test]
fn code_directly_below_an_item_is_code() {
    let doc = read(
        "  • Start pumpen:\n    pumpe --start\n      --vis\n  • Åpne luken\n      • Kjør:\n        luke --opp\n      \
         Se etter vinden.\n      • Vent\n  • Ferdig\n",
    );
    assert_eq!(
        outline(&doc),
        [
            "text:Start pumpen:",
            "code:pumpe --start\n  --vis",
            "text:Åpne luken",
            "text:Kjør:",
            "code:luke --opp",
            "text:Se etter vinden.",
            "text:Vent",
            "text:Ferdig",
        ]
    );
}

/// Agy draws the first digit of `10.` one step before the rest.
#[test]
fn the_first_digit_of_the_next_number_is_an_item() {
    let above: Vec<String> = (1..=9).map(|number| format!("  {number}. bed {number}")).collect();
    let above = format!("  The beds:\n\n{}\n      • north", above.join("\n"));
    let nodes = |last: &str| {
        let doc = read(&format!("{above}\n  {last}\n"));
        let BlockBody::Agent(nodes) = &doc.blocks[1].body else {
            panic!("a reply: {:?}", doc.blocks[1]);
        };
        nodes.clone()
    };
    for last in ["1", "10", "10."] {
        let nodes = nodes(last);
        let Some(Node::List { items, .. }) = nodes.last() else {
            panic!("{last:?} is not in the list: {nodes:?}");
        };
        assert_eq!(items.len(), 10, "{last:?}: {items:?}");
    }
    for last in ["2", "11", "100"] {
        let nodes = nodes(last);
        assert!(matches!(nodes.last(), Some(Node::Paragraph(_))), "{last:?}: {nodes:?}");
    }
}
