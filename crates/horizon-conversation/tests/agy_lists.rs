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
