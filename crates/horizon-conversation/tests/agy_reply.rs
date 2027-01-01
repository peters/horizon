//! The reply of Agy 1.6.2: code stands from column four, a wrap can break a
//! word, a table has one rule, and status rows are not text.

mod outline;

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, Inline, InlineStyle, Node};
use outline::outline;

const MUTED: &str = "\u{1b}[38;5;7m";
const RESET: &str = "\u{1b}[0m";

fn read(screen: &str) -> ConversationDocument {
    let doc = build(AgentKind::Agy, &TerminalLines::from_raw_lines(0, screen.lines()), None);
    assert_eq!(doc.validate(), Ok(()));
    doc
}

fn reply(rows: &str) -> Vec<String> {
    outline(&read(&format!("> Hvordan går det med drivhuset?\n\n{rows}")))
}

fn persons(doc: &ConversationDocument) -> usize {
    let is_person = |body: &BlockBody| matches!(body, BlockBody::Person(_));
    doc.blocks.iter().filter(|block| is_person(&block.body)).count()
}

/// The cells of the tables, one entry for each row.
fn table_rows(rows: &str) -> Vec<String> {
    let doc = read(&format!("> Vis en tabell.\n\n{rows}"));
    let joined = |cell: &Vec<Inline>| cell.iter().map(|span| span.text.as_str()).collect::<String>();
    let mut found = Vec::new();
    for block in &doc.blocks {
        let BlockBody::Agent(nodes) = &block.body else { continue };
        for node in nodes {
            if let Node::Table { head, rows } = node {
                for row in std::iter::once(head).chain(rows) {
                    found.push(row.iter().map(joined).collect::<Vec<_>>().join(" | "));
                }
            }
        }
    }
    found
}

#[test]
fn rows_from_the_code_column_are_one_code_block() {
    assert_eq!(
        reply(
            "  Slik regner du ut vannet:\n\n    WATER = 3\n\n    def litres(count: int) -> int:\n        return count \
             * WATER\n\n  Kall den med et heltall.\n",
        ),
        [
            "text:Slik regner du ut vannet:",
            "code:WATER = 3\n\ndef litres(count: int) -> int:\n    return count * WATER",
            "text:Kall den med et heltall.",
        ]
    );
}

#[test]
fn a_nested_item_and_its_text_are_not_code() {
    assert_eq!(
        reply("  • Bed\n      • Tomater ved veggen\n          • Chili\n\n  Resten er tomt.\n"),
        [
            "text:Bed",
            "text:Tomater ved veggen",
            "text:Chili",
            "text:Resten er tomt."
        ]
    );
}

#[test]
fn a_word_that_a_wrap_broke_is_one_word() {
    assert_eq!(
        reply(
            "  Appen leser luftfuktighet i hvert bed med et eget sanntids-\n  basert bibliotek, og alt ligger nå i filen \
             drivhus/sensor.\n  py på maskinen.\n",
        ),
        [
            "text:Appen leser luftfuktighet i hvert bed med et eget sanntids-basert bibliotek, og alt ligger nå i filen \
          drivhus/sensor.py på maskinen."
        ]
    );
}

#[test]
fn the_last_row_of_a_thought_is_not_a_reply() {
    let screen = format!(
        "{MUTED}▸ Thought for 6s, 406 tokens{RESET}\n{MUTED}  Planning the greenhouse answer with care...{RESET}\n\n  \
         Alt er i orden.\n"
    );
    assert_eq!(reply(&screen), ["text:Alt er i orden."]);
}

#[test]
fn a_reply_below_a_thought_stays() {
    let screen = format!("{MUTED}▸ Thought for 6s, 406 tokens{RESET}\n\n  Alt er i orden.\n");
    assert_eq!(reply(&screen), ["text:Alt er i orden."]);
}

#[test]
fn counts_and_compaction_rows_are_not_text() {
    let doc = read(&with_composer(
        "> Rydd i huset.\n\n● Ran (ls drivhus)\n  ⎿  tomat\n… 3 more actions (2 reads, 1 command) …\n● Ran (ls web)\n\n  \
         Ferdig.\n                              1 artifact · /artifact to review\n\n──────────── Conversation \
         compacted ────────────\n        20 steps summarized · context 21.0k → 4.1k\n",
    ));
    assert_eq!(outline(&doc), ["text:Ferdig."]);
    let last = doc.blocks.last().map(|block| &block.body);
    assert_eq!(last, Some(&BlockBody::Divider("Conversation compacted".to_owned())));
}

#[test]
fn a_compaction_title_in_a_prompt_or_a_reply_is_text() {
    let doc = read(
        "> Hva er dette?\n  ── Conversation compacted ──\n\n  ── Conversation compacted ──\n  er en linje fra Agy.\n",
    );
    let is_divider = |body: &BlockBody| matches!(body, BlockBody::Divider(_));
    assert!(
        !doc.blocks.iter().any(|block| is_divider(&block.body)),
        "{:?}",
        doc.blocks
    );
}

#[test]
fn a_closed_screen_is_not_a_prompt() {
    let doc = read("> Hei\n\n  Hei du.\n\n> /model\n  ⎿  Exited /model command\n\n> Takk\n\n  Bare hyggelig.\n");
    assert_eq!(persons(&doc), 2);
    assert_eq!(outline(&doc), ["text:Hei du.", "text:Bare hyggelig."]);
}

#[test]
fn a_stop_notice_below_a_thought_is_not_text() {
    let screen = format!(
        "{MUTED}▸ Thought for 3s, 90 tokens{RESET}\n\n  ⎿  Interrupted · What should Antigravity CLI do instead?\n"
    );
    assert_eq!(reply(&screen), [""; 0]);
}

#[test]
fn a_prompt_goes_on_after_a_sentence_end() {
    let doc = read("> Mal huset rødt.\n  Bruk to strøk.\n\n  Det er gjort.\n");
    let BlockBody::Person(nodes) = &doc.blocks[0].body else {
        panic!("a prompt: {:?}", doc.blocks[0]);
    };
    assert!(format!("{nodes:?}").contains("Bruk to strøk."), "{nodes:?}");
    assert_eq!(outline(&doc), ["text:Det er gjort."]);
}

/// Agy 1.6.2 draws a sent prompt bold and blue. The cursor of its menus is
/// bright blue and not bold.
#[test]
fn a_prompt_that_is_a_numbered_list_is_a_person_turn() {
    let prompt = "\u{1b}[1;34m> 1. Fix the tests\u{1b}[m\n\u{1b}[1;34m  2. Update the docs\u{1b}[m\n";
    let doc = read(&format!("{prompt}\n  Done.\n"));
    assert_eq!(persons(&doc), 1, "{:?}", doc.blocks);
    let person = format!("{:?}", doc.blocks[0].body);
    assert!(
        person.contains("Fix the tests") && person.contains("Update the docs"),
        "{person}"
    );
    assert_eq!(outline(&doc), ["text:Done."]);
}

#[test]
fn an_answered_menu_is_not_a_person_turn() {
    let menu = "\u{1b}[94m> 1. Yes, run command\u{1b}[39m\n  2. No\n";
    let doc = read(&format!("> Kjør den.\n\n{menu}\n  Ferdig.\n"));
    assert_eq!(persons(&doc), 1, "{:?}", doc.blocks);
    assert_eq!(outline(&doc), ["text:Ferdig."]);
}

/// The composer and the footer of Agy below `rows`.
fn with_composer(rows: &str) -> String {
    let rule = "─".repeat(60);
    format!("{rows}\n{rule}\n>\n{rule}\n? for shortcuts\n")
}

#[test]
fn a_numbered_prompt_without_a_reply_is_a_person_turn() {
    let prompt = "\u{1b}[1;34m> 1. Fix the tests\u{1b}[m\n\u{1b}[1;34m  2. Update the docs\u{1b}[m\n";
    let doc = read(&with_composer(prompt));
    assert_eq!(persons(&doc), 1, "{:?}", doc.blocks);
    assert!(doc.permission_prompt.is_none(), "{:?}", doc.permission_prompt);
}

#[test]
fn a_numbered_list_above_a_key_hint_stays_in_the_reply() {
    let person = "\u{1b}[1;34m> How do I change the model?\u{1b}[m\n\n";
    let rows = "  1. Open the menu.\n  2. Pick a model.\n\n  Then press Enter to confirm.\n\n  More text.\n";
    let all = [
        "text:Open the menu.",
        "text:Pick a model.",
        "text:Then press Enter to confirm.",
        "text:More text.",
    ];
    assert_eq!(outline(&read(&format!("{person}{rows}"))), all);
}

/// The key hint below the options is in the menu, and the cursor proves it.
#[test]
fn an_answered_menu_with_a_key_hint_is_not_text() {
    let menu = "\u{1b}[94m> 1. Yes, run command\u{1b}[39m\n  2. No\n\n  enter to select · esc to cancel\n";
    let doc = read(&format!("\u{1b}[1;34m> Kjør den.\u{1b}[m\n\n{menu}\n  Ferdig.\n"));
    assert_eq!(persons(&doc), 1, "{:?}", doc.blocks);
    assert_eq!(outline(&doc), ["text:Ferdig."]);
}

/// Without any style on the screen, the key hint is the only evidence.
#[test]
fn an_unstyled_list_above_a_key_hint_is_a_menu() {
    let rows = "  1. Yes\n  2. No\n\n  Press Enter to confirm.\n\n  Ferdig.\n";
    assert_eq!(reply(rows), ["text:Ferdig."]);
}

#[test]
fn a_wrapped_cell_continues_its_record() {
    assert_eq!(
        table_rows(
            "   Vekst        │ Råd\n  ──────────────┼──────────────────────\n   Tomat        │ Vann jevnt og fjern\n        \
             \u{20}       │ sideskudd\n   Vårløk       │ Så tett\n",
        ),
        [
            "Vekst | Råd",
            "Tomat | Vann jevnt og fjern sideskudd",
            "Vårløk | Så tett"
        ]
    );
}

#[test]
fn short_records_stay_apart() {
    assert_eq!(
        table_rows("   Vekst  │ Mai\n  ────────┼───────\n   Tomat  │ Ja\n   Agurk  │ Nei\n"),
        ["Vekst | Mai", "Tomat | Ja", "Agurk | Nei"]
    );
}

fn code_texts(spans: &[Inline]) -> Vec<&str> {
    let is_code = |span: &&Inline| span.style.contains(InlineStyle::CODE);
    spans.iter().filter(is_code).map(|span| span.text.as_str()).collect()
}

/// Asserts the inline code of the first paragraph of the reply.
fn assert_code(rows: &str, expected: &[&str]) {
    let doc = read(&format!("> Hvordan vanner jeg?\n\n{rows}"));
    let nodes = doc.blocks.iter().find_map(|block| match &block.body {
        BlockBody::Agent(nodes) => Some(nodes),
        _ => None,
    });
    let Some([Node::Paragraph(spans), ..]) = nodes.map(Vec::as_slice) else {
        panic!("a paragraph: {:?}", doc.blocks);
    };
    assert_eq!(code_texts(spans), expected);
}

#[test]
fn inline_code_across_a_wrap_is_one_code_span() {
    let rows = "  Kjør kommandoen \u{1b}[0;94mvann.py --bed\u{1b}[0m\n  \u{1b}[0;94mtomat --liter 3\u{1b}[0m i kveld, og se etter bladlus.\n";
    assert_code(rows, &["vann.py --bed tomat --liter 3"]);
}

#[test]
fn a_wrap_in_a_word_of_inline_code_adds_no_space() {
    for (above, below) in [
        ("vann.py --", "liter 3"),
        ("drivhus.sensor.", "enabled = true"),
        ("src/{jord.rs,vann.rs,", "lys/*}"),
    ] {
        let rows = format!(
            "  Gå ut i drivhuset og kjør kommandoen \u{1b}[0;94m{above}\u{1b}[0m\n  \u{1b}[0;94m{below}\u{1b}[0m i kveld, og se etter bladlus.\n"
        );
        assert_code(&rows, &[&format!("{above}{below}")]);
    }
}

#[test]
fn two_code_spans_on_one_row_stay_apart() {
    let rows = "  Det er \u{1b}[0;94m26\u{1b}[0m \u{1b}[0;94mtomater\u{1b}[0m i bedet, og alle har det godt.\n";
    assert_code(rows, &["26", "tomater"]);
}

#[test]
fn inline_code_that_wraps_in_a_cell_is_one_code_span() {
    let code = |text: &str| format!("\u{1b}[0;94m{text}\u{1b}[0m");
    let doc = read(&format!(
        "> Vis bedene.\n\n   Bed     │ Plante\n  ─────────┼──────────\n   Nord    │ {}\n           │ {}\n",
        code("Tomat"),
        code("rød 40"),
    ));
    let table = doc.blocks.iter().find_map(|block| match &block.body {
        BlockBody::Agent(nodes) => nodes.iter().find_map(|node| match node {
            Node::Table { rows, .. } => Some(rows),
            _ => None,
        }),
        _ => None,
    });
    let cells: Vec<_> = table.expect("a table")[0].iter().map(|cell| code_texts(cell)).collect();
    assert_eq!(cells, [vec![], vec!["Tomat rød 40"]]);
}
