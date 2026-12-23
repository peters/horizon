//! Text with inline code and code that looks like a list (CONV-152).
//!
//! The fixtures are replies of Codex 0.179.0 and Claude Code 2.1.355 to
//! synthetic requests.

use horizon_conversation::document::{IncrementalDocumentBuilder, build, build_paged_document};
use horizon_conversation::model::{AgentKind, BlockBody, ConversationDocument, Node};
use horizon_conversation::reader::TerminalLines;
use outline::outline;

mod outline;

const CODEX_TEXT: &str = include_str!("fixtures/codex-0-179-0-text-and-code.txt");
const CODEX_LIST: &str = include_str!("fixtures/codex-0-179-0-list-like-code.txt");
const CLAUDE_LIST: &str = include_str!("fixtures/claude-2-1-355-list-like-code.txt");

/// The reply between its request and the input field of the program.
fn screen<'a>(kind: AgentKind, reply: &[&'a str]) -> Vec<&'a str> {
    let rule = "\x1b[0;38;2;136;136;136m────────────────────────────────────────────────────────────────────────────────\x1b[0m";
    let (request, field) = if kind == AgentKind::Codex {
        (
            "\x1b[1;2m› \x1b[0mShow the plan",
            vec!["", "\x1b[1m›\x1b[0m \x1b[2mAsk Codex to do anything\x1b[0m"],
        )
    } else {
        (
            "\x1b[0;38;2;168;168;168;48;2;50;50;50m❯ \x1b[0;38;2;255;255;255;48;2;50;50;50mShow the plan\x1b[0m",
            vec![
                "",
                rule,
                "❯\u{a0}\x1b[0;7m \x1b[0m",
                rule,
                "  \x1b[0;38;2;168;168;168m⏸ manual mode on · ? for shortcuts\x1b[0m",
            ],
        )
    };
    [request, ""]
        .into_iter()
        .chain(reply.iter().copied())
        .chain(field)
        .collect()
}

fn document(kind: AgentKind, reply: &str) -> ConversationDocument {
    let rows = screen(kind, &reply.lines().collect::<Vec<_>>());
    build(kind, &TerminalLines::from_raw_lines(1, rows), None)
}

fn code(kind: AgentKind, reply: &str) -> Vec<String> {
    let entries = outline(&document(kind, reply)).into_iter();
    entries
        .filter_map(|entry| entry.strip_prefix("code:").map(str::to_owned))
        .collect()
}

#[test]
fn codex_text_with_inline_code_stays_text_beside_code() {
    assert_eq!(
        code(AgentKind::Codex, CODEX_TEXT),
        [
            "if (pump->isReady(water::Bed::kNorth)) {\n    pump->open(water::Bed::kNorth);\n    cout << \"The north bed gets water.\";\n}",
            "curl https://garden.example/beds.txt\necho Water the north bed now.",
            "beds:\n  - north\n  - south",
        ]
    );
    let entries = outline(&document(AgentKind::Codex, CODEX_TEXT));
    for start in [
        "text:openNorthBedWithTheLongHose reports whether",
        "text:garden.py (/work/garden/garden.py) Types: NorthBed, SouthBed",
        "text:beds id TEXT PK, garden_id",
        "text:Checks: npm run lint:garden and npx garden-check",
        "text:garden.example Beds: https://api.garden.example/v1/north/bed",
    ] {
        assert!(
            entries.iter().any(|entry| entry.starts_with(start)),
            "{start}: {entries:#?}"
        );
    }
}

#[test]
fn code_that_looks_like_a_list_is_one_code_block() {
    for (kind, reply) in [(AgentKind::Codex, CODEX_LIST), (AgentKind::Claude, CLAUDE_LIST)] {
        let entries = outline(&document(kind, reply));
        assert_eq!(
            entries,
            [
                "text:The plan for the beds:",
                "code:beds:\n  - name: north\n    water: true\n    litres: 12\n    tools:\n      - rake\n      - \"long hose\"\n  \
                 - name: south\n    ports: [8080, 9090]\n\nsteps:\n- uses: garden/water@v2\n- run: npm test",
                "text:Change the rows:",
                "code:- old bed\n+ new bed",
                "text:north stays open",
                "text:See the plan (https://garden.example/plan) and beds.txt",
                "text:Rest for a day",
                "code:- north\n- south",
                "text:Then rest.",
            ],
            "{kind:?}"
        );
    }
}

/// The colors of a theme can leave the default text of the code uncolored.
/// Then the rows give no proof, and the general rule decides.
#[test]
fn codex_code_with_uncolored_text_is_one_code_block() {
    let reply = "\x1b[0;2m• \x1b[0mRun the pump:\n\n  \
        \x1b[0;34mfor\x1b[0m bed \x1b[0;34min\x1b[0m beds:\n      \
        \x1b[0;36mwater\x1b[0m(bed)\n  \
        \x1b[0;36mrest\x1b[0m(\x1b[0;33m10\x1b[0m)";
    assert_eq!(
        code(AgentKind::Codex, reply),
        ["for bed in beds:\n    water(bed)\nrest(10)"]
    );
}

/// Claude Code paints a block without a language like inline code.
#[test]
fn claude_block_in_the_accent_color_stays_code() {
    let accent = "\x1b[0;38;2;177;185;249m";
    let reply = format!(
        "\x1b[0;38;2;255;255;255m● \x1b[0mRun this:\n\n  {accent}cd garden\x1b[0m\n  {accent}water beds\x1b[0m"
    );
    assert_eq!(code(AgentKind::Claude, &reply), ["cd garden\nwater beds"]);

    let reply = format!(
        "\x1b[0;38;2;255;255;255m● \x1b[0mThe names are here:\n\n  \
         Types: {accent}NorthBed\x1b[0m, {accent}SouthBed\x1b[0m, {accent}Rake\x1b[0m\n  \
         Tools: {accent}hose\x1b[0m, {accent}spade\x1b[0m"
    );
    assert_eq!(code(AgentKind::Claude, &reply), Vec::<String>::new());
}

/// A paragraph of a list item is indented, as code is. Its strong text is
/// beside plain text, and Codex never draws code in that way.
#[test]
fn a_codex_paragraph_with_strong_text_in_a_list_item_stays_text() {
    let accent = "\x1b[0;38;2;166;227;161m";
    let strong = "\x1b[0;1;38;2;243;139;168m";
    let reply = format!(
        "\x1b[0;2m• \x1b[0mThe beds:\n\n  1. {strong}Water:\x1b[0m the pump runs, see pump.rs:9 \
         ({accent}/work/garden/pump.rs:9\x1b[0m)\n\n     \
         {strong}Limits:\x1b[0m the hose is new. {accent}hose.rs:4\x1b[0m ({accent}/work/garden/hose.rs:4\x1b[0m)\n     \
         {strong}Note:\x1b[0m {accent}parts.rs:12\x1b[0m ({accent}/work/garden/parts.rs:12\x1b[0m)\n\n  \
         2. {strong}Rest:\x1b[0m nothing to do."
    );
    assert_eq!(code(AgentKind::Codex, &reply), Vec::<String>::new());
}

/// Codex writes the path of a linked file in brackets after its title.
#[test]
fn a_codex_paragraph_that_ends_with_a_file_link_stays_text() {
    let accent = "\x1b[0;38;2;166;227;161m";
    let reply = format!(
        "\x1b[0;2m• \x1b[0mThe beds:\n\n  The pump and the hose now work in all beds, and the old list has {accent}h12\x1b[0m,\n  \
         {accent}p4\x1b[0m or {accent}rake\x1b[0m for each bed that needs water in the summer. The north bed has \
         carrots,\n  and the south bed rests for a year. Beds list ({accent}/work/garden/beds-\x1b[0m\n  \
         {accent}list.md\x1b[0m) · Pump ({accent}/work/garden/pump.rs:9\x1b[0m)"
    );
    assert_eq!(code(AgentKind::Codex, &reply), Vec::<String>::new());
}

/// A call with a path has no space before its bracket.
#[test]
fn a_block_that_ends_with_a_path_in_a_call_stays_code() {
    let accent = "\x1b[0;38;2;166;227;161m";
    let reply = format!(
        "\x1b[0;2m• \x1b[0mThe script:\n\n  water the beds and move the hose to the north side when {accent}'dry'\x1b[0m is set\n  \
         then store all rows of the list in load({accent}'garden/beds.txt'\x1b[0m)"
    );
    assert_eq!(code(AgentKind::Codex, &reply).len(), 1);
}

/// Codex breaks an inline name after a slash. The next row then has only the
/// color of the name, until the text after the name arrives.
#[test]
fn a_streamed_codex_sentence_with_a_name_on_two_rows_stays_text() {
    let accent = "\x1b[0;38;2;166;227;161m";
    let request =
        "\x1b[1;2m› \x1b[0mWalk to the shed and count all the tools, then tell me which beds need water today";
    for (reply, blocks) in [
        (
            format!(
                "  Checks: {accent}npm run lint:garden\x1b[0m and {accent}npx garden-check --config --verbose beds/\x1b[0m\n  \
                 {accent}north.garden.ts/garden/test/northBedWaterRestSoil/\x1b[0m"
            ),
            0,
        ),
        (
            format!(
                "  Checks: {accent}npm run lint:garden\x1b[0m and {accent}npx garden-check --config --verbose beds/\x1b[0m\n  \
                 {accent}north.garden.ts/garden/test/northBedWaterRestSoil/\x1b[0m both pass; {accent}npm test\x1b[0m"
            ),
            0,
        ),
        (
            format!(
                "  Checks: {accent}npm run lint:garden\x1b[0m and {accent}npx garden-check --config --verbose beds/\x1b[0m\n  \
                 {accent}north.garden.ts/garden/test/northBedWaterRestSoil/\x1b[0m both pass;"
            ),
            0,
        ),
        // A command is not a sentence, also when only its text has a color.
        (
            format!(
                "  gh pr create --title {accent}'Water the north bed and the south bed before the\x1b[0m\n  \
                 {accent}sun is over the shed and the soil is dry'\x1b[0m"
            ),
            1,
        ),
    ] {
        let reply = format!("\x1b[0;2m• \x1b[0mThe pump is ready.\n\n{reply}");
        let mut rows = screen(AgentKind::Codex, &reply.lines().collect::<Vec<_>>());
        rows[0] = request;
        let document = build(AgentKind::Codex, &TerminalLines::from_raw_lines(1, rows), None);
        let entries = outline(&document);
        let found = entries.iter().filter(|entry| entry.starts_with("code:")).count();
        assert_eq!(found, blocks, "{entries:#?}");
    }
}

const PAINTED_TASKS: &str = "\x1b[0;2m• \x1b[0mThe beds:\n  \
    \x1b[0;38;2;148;226;213m☑ \x1b[0mRake the soil\n  \
    \x1b[0;38;2;148;226;213m☐ \x1b[0mWater the \x1b[0;38;2;166;227;161mnorth\x1b[0m bed\n\n  \
    ———\n\n  \
    \x1b[0;38;2;148;226;213m☑ \x1b[0mdone\n  \
    \x1b[0;38;2;148;226;213m☐ \x1b[0mopen";

/// Codex draws a task as a painted box without a bullet.
#[test]
fn painted_codex_tasks_are_a_task_list() {
    let document = document(AgentKind::Codex, PAINTED_TASKS);
    let lists: Vec<Vec<Option<bool>>> = document
        .blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::Agent(nodes) => Some(nodes),
            _ => None,
        })
        .flatten()
        .filter_map(|node| match node {
            Node::List { items, .. } => Some(items.iter().map(|item| item.task).collect()),
            _ => None,
        })
        .collect();
    assert_eq!(lists, vec![vec![Some(true), Some(false)]; 2]);
    assert_eq!(
        outline(&document),
        [
            "text:The beds:",
            "text:Rake the soil",
            "text:Water the north bed",
            "text:———",
            "text:done",
            "text:open"
        ]
    );
}

/// The programs draw the marker of an item one step before its text.
#[test]
fn a_list_marker_without_text_is_an_item() {
    for (kind, marker, row) in [
        (
            AgentKind::Codex,
            "\x1b[0;2m• \x1b[0m",
            "\x1b[0;38;2;148;226;213m•\x1b[0m",
        ),
        (AgentKind::Codex, "\x1b[0;2m• \x1b[0m", "\x1b[0;38;5;12m2.\x1b[0m"),
        (AgentKind::Claude, "\x1b[0;38;2;255;255;255m● \x1b[0m", "-"),
    ] {
        for above in ["The beds:", "The beds:\n\n  - north"] {
            let reply = format!("{marker}{above}\n\n  {row}");
            let document = document(kind, &reply);
            let Some(BlockBody::Agent(nodes)) = document.blocks.last().map(|block| &block.body) else {
                panic!("{document:#?}");
            };
            assert!(matches!(nodes.last(), Some(Node::List { .. })), "{kind:?}: {nodes:#?}");
        }
    }
    let answer = document(
        AgentKind::Claude,
        "\x1b[0;38;2;255;255;255m● \x1b[0mThe number of beds:\n\n  42.",
    );
    assert_eq!(outline(&answer), ["text:The number of beds:", "text:42."]);
}

/// A program can draw the first digit of `10.` one step before the rest. Digits
/// directly below the words of an item can also be more words of that item.
#[test]
fn the_first_digits_of_the_next_number_are_not_a_paragraph_below_the_list() {
    let above: Vec<String> = (1..=9).map(|number| format!("  {number}. bed {number}")).collect();
    for (kind, marker) in [
        (AgentKind::Claude, "\x1b[0;38;2;255;255;255m● \x1b[0m"),
        (AgentKind::Codex, "\x1b[0;2m• \x1b[0m"),
    ] {
        for last in ["1", "10", "10."] {
            let text = format!("{marker}The beds:\n\n{}\n  {last}", above.join("\n"));
            let document = document(kind, &text);
            let Some(BlockBody::Agent(nodes)) = document.blocks.last().map(|block| &block.body) else {
                panic!("{kind:?}: {document:#?}");
            };
            assert!(
                matches!(nodes.as_slice(), [Node::Paragraph(_), Node::List { .. }]),
                "{kind:?} {last:?}: {nodes:#?}"
            );
        }
    }
}

#[test]
fn pages_and_streamed_steps_agree_with_the_full_document() {
    for (kind, reply) in [
        (AgentKind::Codex, CODEX_TEXT),
        (AgentKind::Codex, CODEX_LIST),
        (AgentKind::Codex, PAINTED_TASKS),
        (AgentKind::Claude, CLAUDE_LIST),
    ] {
        let reply: Vec<&str> = reply.lines().collect();
        let mut incremental = IncrementalDocumentBuilder::new(kind);
        for end in 1..=reply.len() {
            let input = TerminalLines::from_raw_lines(1, screen(kind, &reply[..end]));
            let full = build(kind, &input, None);
            assert_eq!(incremental.build(&input).blocks, full.blocks, "{kind:?} row {end}");
            let paged = build_paged_document(kind, &input, 4).to_document();
            assert_eq!(paged.blocks, full.blocks, "{kind:?} row {end}");
        }
    }
}
