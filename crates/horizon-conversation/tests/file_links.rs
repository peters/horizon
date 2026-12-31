//! Links to local files and local addresses in a reply (CONV-21, CONV-345).

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, InlineStyle, Node};

const PATH: &str = "/tmp/garden/Bed plan.png";
const TARGET: &str = "file:///tmp/garden/Bed%20plan.png";

fn link(text: &str, target: &str) -> String {
    format!("\x1b]8;;{target}\x1b\\{text}\x1b]8;;\x1b\\")
}

fn first_node(kind: AgentKind, rows: &str) -> Node {
    let doc = build(kind, &TerminalLines::from_raw_lines(0, rows.lines()), None);
    assert_eq!(doc.validate(), Ok(()));
    let mut replies = doc.blocks.into_iter().filter_map(|block| match block.body {
        BlockBody::Agent(nodes) => nodes.into_iter().next(),
        _ => None,
    });
    replies.next().expect("a reply")
}

/// The text of the paragraph, with inline code in backticks. No part is a link.
fn reply(kind: AgentKind, rows: &str) -> String {
    let Node::Paragraph(runs) = first_node(kind, rows) else {
        panic!("a paragraph");
    };
    runs.iter()
        .map(|run| {
            assert_eq!(run.link, None);
            if run.style.contains(InlineStyle::CODE) {
                format!("`{}`", run.text)
            } else {
                run.text.clone()
            }
        })
        .collect()
}

#[test]
fn a_label_that_is_not_the_path_stays_as_it_is() {
    for (kind, start) in [
        (AgentKind::Codex, "› Draw it.\n\n• See "),
        (AgentKind::Claude, "❯ Draw it.\n\n● See "),
        (AgentKind::Agy, "> Draw it.\n\n  See "),
    ] {
        for (label, target) in [
            ("plan.png", TARGET),
            ("the plan", TARGET),
            (PATH, "file://other-desk/tmp/garden/Bed%20plan.png"),
            ("plan.png", "javascript:alert(1)"),
        ] {
            let rows = format!("{start}{} now.\n", link(label, target));
            assert_eq!(reply(kind, &rows), format!("See {label} now."), "{kind:?}");
        }
    }
}

#[test]
fn a_label_that_is_the_path_has_the_look_of_a_path() {
    let home = "file:///home/demo/garden/Bed%20plan.md#L92";
    for (label, target) in [
        (PATH, TARGET),
        ("~/garden/Bed plan.md", home),
        ("~/garden/Bed plan.md:92", home),
    ] {
        let rows = format!("> Draw it.\n\n  See \x1b[0;4;34m{}\x1b[0m now.\n", link(label, target));
        assert_eq!(reply(AgentKind::Agy, &rows), format!("See `{label}` now."));
    }
}

#[test]
fn a_path_that_wraps_stays_one_path() {
    let target = "file:///home/demo/garden/beds/Plan%20of%20the%20north%20bed.md";
    for (above, below) in [
        ("~/garden/beds/Plan of the", "north bed.md"),
        ("~/garden/beds/Plan of the nor", "th bed.md"),
    ] {
        let space = if below.starts_with("north") { " " } else { "" };
        let rows = format!(
            "> Draw it.\n\n  The text is in {}\n  {} now.\n",
            link(above, target),
            link(below, target)
        );
        assert_eq!(
            reply(AgentKind::Agy, &rows),
            format!("The text is in `{above}{space}{below}` now.")
        );
    }
}

#[test]
fn a_name_that_wraps_gives_its_destination_one_time() {
    let page = "http://demo-hub:8846/#plan";
    let start = "The text about the garden and the beds in the north is in";
    for (kind, mark) in [
        (AgentKind::Codex, "› Draw it.\n\n• "),
        (AgentKind::Claude, "❯ Draw it.\n\n● "),
        (AgentKind::Agy, "> Draw it.\n\n  "),
    ] {
        for above in ["the plan of", "\x1b[1mthe plan of\x1b[22m"] {
            let (above, below) = (link(above, page), link("the beds", page));
            let rows = format!("{mark}{start} {above}\n  {below} now.\n");
            assert_eq!(
                reply(kind, &rows),
                format!("{start} the plan of the beds ({page}) now."),
                "{kind:?}"
            );
        }
    }
}

#[test]
fn a_table_cell_shows_the_destination_of_a_named_link() {
    let page = "http://demo-hub:8846/#plan";
    let rows = format!(
        "> List them.\n\n   Bed    │ Plan\n  ────────┼────────\n   North  │ {}\n   South  │ {}\n",
        link("page", page),
        link(PATH, TARGET)
    );
    let Node::Table { rows, .. } = first_node(AgentKind::Agy, &rows) else {
        panic!("a table");
    };
    let cell = |row: usize| rows[row][1].iter().map(|run| run.text.as_str()).collect::<String>();
    assert_eq!(cell(0), format!("page ({page})"));
    assert_eq!(cell(1), PATH);
    assert!(rows[1][1].iter().all(|run| run.style.contains(InlineStyle::CODE)));
}

/// The parts of the paragraph that are links. Each one shows its target.
fn links(kind: AgentKind, rows: &str) -> Vec<String> {
    let Node::Paragraph(runs) = first_node(kind, rows) else {
        panic!("a paragraph");
    };
    let links = runs.into_iter().filter_map(|run| run.link.map(|link| (run.text, link)));
    links
        .map(|(text, link)| {
            assert_eq!(text, link);
            link
        })
        .collect()
}

const STARTS: [(AgentKind, &str); 3] = [
    (AgentKind::Codex, "› Draw it.\n\n• "),
    (AgentKind::Claude, "❯ Draw it.\n\n● "),
    (AgentKind::Agy, "> Draw it.\n\n  "),
];

#[test]
fn a_plain_address_in_a_reply_is_a_link_for_each_agent() {
    let (help, map) = ("https://example.org/help?a=1#beds", "https://example.org/map");
    for (kind, start) in STARTS {
        let rows = format!("{start}See {help}, then ({map}). Ready.\n");
        assert_eq!(links(kind, &rows), [help, map], "{kind:?}");
        let rows = format!("{start}See \x1b[1mthe map {map}\x1b[22m now.\n");
        assert_eq!(links(kind, &rows), [map], "{kind:?}");
    }
}

#[test]
fn an_address_in_a_reply_that_is_not_complete_is_text() {
    let start = "The text about the garden and the beds in the north is in";
    for (kind, mark) in STARTS {
        for rows in [
            format!("{mark}{start} https://example.org/garden/be\n  ds/north now.\n"),
            format!("{mark}{start} https://example.org/garden/index.\n  html now.\n"),
            format!("{mark}{start} https://example.org/garden/\n  now and then.\n"),
            format!("{mark}See https://example.org/garden… now.\n"),
            format!("{mark}See \x1b[1mhttps://example.org\x1b[22m/garden now.\n"),
            format!("{mark}See http://demo-hub:8846/#plan now.\n"),
        ] {
            assert!(links(kind, &rows).is_empty(), "{kind:?} {rows}");
        }
    }
}

#[test]
fn a_plain_address_in_a_cell_is_a_link() {
    let map = "https://example.org/map";
    let rows = format!("> List them.\n\n   Bed    │ Plan\n  ────────┼────────\n   North  │ See {map}\n");
    let Node::Table { rows, .. } = first_node(AgentKind::Agy, &rows) else {
        panic!("a table");
    };
    let links: Vec<_> = rows[0][1].iter().filter_map(|run| run.link.as_deref()).collect();
    assert_eq!(links, [map]);
}
