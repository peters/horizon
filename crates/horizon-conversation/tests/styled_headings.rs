//! Terminal headings are evidence about presentation in reply prose only.

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{
    AgentKind, BlockBody, ConversationDocument, IncrementalDocumentBuilder, Inline, InlineStyle, Node,
};

fn read(screen: &str) -> ConversationDocument {
    let rows = TerminalLines::from_raw_lines(30, screen.lines());
    let doc = build(AgentKind::Codex, &rows, None);
    assert_eq!(doc.validate(), Ok(()));
    assert!(doc.permission_prompt.is_none());
    assert_eq!(doc.agent_sent_files, Vec::<horizon_conversation::AssetRef>::new());
    assert_eq!(IncrementalDocumentBuilder::new(AgentKind::Codex).build(&rows), &doc);
    doc
}

fn reply(doc: &ConversationDocument) -> impl Iterator<Item = &Node> {
    doc.blocks.iter().flat_map(|block| match &block.body {
        BlockBody::Agent(nodes) => nodes.as_slice(),
        _ => &[],
    })
}

fn text(inlines: &[Inline]) -> String {
    inlines.iter().map(|r| r.text.as_str()).collect()
}

#[test]
fn styled_headings_keep_their_level_and_neighbouring_lists() {
    for level in 1u8..=6 {
        let marker = "#".repeat(usize::from(level));
        let doc = read(&format!(
            "• \x1b[1m{marker} Garden walk\x1b[0m\n\n  - Signs\n  - Paths\n\n  \x1b[1m### Picnic\x1b[0m\n\n  - Apples\n  - Pears"
        ));
        let nodes: Vec<_> = reply(&doc).collect();
        let [
            Node::Heading { level: first, text: a },
            Node::List { .. },
            Node::Heading { level: 3, text: b },
            Node::List { .. },
        ] = nodes.as_slice()
        else {
            panic!("unexpected body {nodes:?}");
        };
        assert_eq!(
            (*first, text(a), text(b)),
            (level, "Garden walk".to_owned(), "Picnic".to_owned())
        );
    }
}

/// Codex draws inline code in a title in its own color, without bold.
#[test]
fn a_title_with_inline_code_is_a_heading() {
    let title = "\x1b[1;38;2;243;139;168m";
    let code = "\x1b[0;38;2;166;227;161m";
    for (row, words) in [
        (
            format!("{title}## Fill the {code}tide.toml{title} table"),
            "Fill the tide.toml table",
        ),
        (
            format!("{title}## Garden walk ({code}walk.md{title})"),
            "Garden walk (walk.md)",
        ),
        (format!("{title}## {code}walk.md"), "walk.md"),
    ] {
        let doc = read(&format!("• Start\n\n  {row}\x1b[0m\n\n  Finish"));
        let nodes: Vec<_> = reply(&doc).collect();
        let [
            Node::Paragraph(_),
            Node::Heading {
                level: 2,
                text: inlines,
            },
            Node::Paragraph(_),
        ] = nodes.as_slice()
        else {
            panic!("unexpected body {nodes:?}");
        };
        assert_eq!(text(inlines), words);
        assert!(inlines.iter().any(|run| run.style.contains(InlineStyle::CODE)));
    }
}

#[test]
fn styled_headings_require_an_unlinked_marker_and_a_complete_title() {
    for row in [
        "### Garden",
        "\x1b[1m###\x1b[0m Garden",
        "### \x1b[1mGarden\x1b[0m",
        "\x1b[1m### Garden\x1b[0m example",
        "\x1b[1m#\x1b[0m## \x1b[1mGarden\x1b[0m",
        "### **Garden**",
        "\x1b[1m### Garden\x1b[0m \x1b[38;2;166;227;161mwalk.md\x1b[0m example",
        "\x1b[1m### Garden\x1b[0m\n  This is the next line.",
        "\x1b[1m####### Garden\x1b[0m",
        "\x1b[1m###Garden\x1b[0m",
        "\x1b[1m### ###\x1b[0m",
        "\x1b[1mSee ### Garden\x1b[0m",
        "\x1b[1m\x1b]8;;https://example.org\x07###\x1b]8;;\x07 Garden\x1b[0m",
    ] {
        let doc = read(&format!("• Start\n\n  {row}\n\n  Finish"));
        assert!(
            !reply(&doc).any(|n| matches!(n, Node::Heading { .. })),
            "{row:?} {doc:?}"
        );
        assert!(
            reply(&doc).any(|n| matches!(n, Node::Paragraph(v) if text(v).contains("###"))),
            "{row} {doc:?}"
        );
    }
}

#[test]
fn styled_headings_leave_literals_in_person_turns_and_fences() {
    let label = "\x1b[1m### Garden\x1b[0m";
    let doc = read(&format!(
        "• First answer.\n\n› ### Garden\n\n• Here is a sample.\n\n  ▎ {label}\n\n  ~~~text\n  {label}\n  ~~~"
    ));
    let has_literal = |nodes: &[Node]| {
        nodes
            .iter()
            .any(|node| matches!(node, Node::Paragraph(inlines) if text(inlines) == "### Garden"))
    };
    assert!(
        doc.blocks
            .iter()
            .any(|b| matches!(&b.body, BlockBody::Person(v) if has_literal(v))),
        "{doc:?}"
    );
    assert!(
        reply(&doc).any(|n| matches!(n, Node::Quote(v) if has_literal(v))),
        "{doc:?}"
    );
    assert!(reply(&doc).any(|n| matches!(n, Node::Code { text, .. } if text.contains("### Garden"))));
    assert!(!reply(&doc).any(|n| matches!(n, Node::Heading { .. })));
}

#[test]
fn styled_headings_keep_visible_words_and_only_supported_links() {
    for (url, expected) in [
        ("https://example.org/day", Some("https://example.org/day")),
        ("file:///note", None),
    ] {
        let doc = read(&format!("• \x1b[1m### Plan \x1b]8;;{url}\x07A & B\x1b]8;;\x07\x1b[0m"));
        let Some(Node::Heading { level: 3, text: body }) = reply(&doc).next() else {
            panic!("unexpected {doc:?}");
        };
        assert_eq!(text(body), "Plan A & B");
        assert_eq!(body.iter().find_map(|r| r.link.as_deref()), expected);
    }
}

#[test]
fn styled_headings_keep_escaped_punctuation_and_unicode() {
    for s in [
        "Måne og sjø 🌊",
        "Week #42",
        "A | B <tag> **C**",
        "[route](https://example.org/day)",
        "Go ###",
    ] {
        let doc = read(&format!("• \x1b[1m### {s}\x1b[0m"));
        let nodes: Vec<_> = reply(&doc).collect();
        let [Node::Heading { level: 3, text: body }] = nodes.as_slice() else {
            panic!("unexpected {nodes:?}")
        };
        assert_eq!(text(body), s);
        assert!(body.iter().all(|r| r.link.is_none()));
    }
}

fn check_opening_heading(kind: AgentKind, person: &str, agent: &str) {
    for width in [40, 84, 120] {
        for level in 1..=6 {
            let hashes = "#".repeat(usize::from(level));
            let screen = format!(
                "\x1b[1;2m{person} \x1b[0mCheck the route.\n\n\
                 {agent} \x1b[1m{hashes} Brygge 2026\x1b[0m\n  Første stopp.\n\n  2024. Vår\n  2026. Høst\n\n  Siste stopp."
            );
            let mut reader = IncrementalDocumentBuilder::new(kind);
            let mut previous = None;
            let count = screen.lines().count();
            for n in 3..=count {
                let rows = TerminalLines::from_raw_lines_cols(0, width, screen.lines().take(n));
                let doc = build(kind, &rows, previous.as_ref());
                assert_eq!(doc.validate(), Ok(()));
                let actual = reader.build(&rows);
                assert_eq!(actual, &doc);
                assert!(doc.permission_prompt.is_none() && doc.agent_sent_files.is_empty());
                let mut answer = reply(actual);
                let Some(Node::Heading {
                    level: depth,
                    text: title,
                }) = answer.next()
                else {
                    panic!("expected opening heading at {width} columns, {n} rows: {doc:?}");
                };
                assert_eq!((*depth, text(title)), (level, "Brygge 2026".to_owned()));
                if n >= 4 {
                    assert!(matches!(answer.next(), Some(Node::Paragraph(body)) if text(body) == "Første stopp."));
                }
                if n == count {
                    for marker in [2024, 2026] {
                        assert!(matches!(answer.next(), Some(Node::List { start, .. }) if *start == marker));
                    }
                    assert!(matches!(answer.next(), Some(Node::Paragraph(end)) if text(end) == "Siste stopp."));
                    assert_eq!(answer.next(), None);
                }
                previous = Some(doc);
            }
        }
    }
}

#[test]
fn opening_heading_survives_the_next_line_of_history() {
    check_opening_heading(AgentKind::Claude, "❯", "⏺");
}

#[test]
fn opening_heading_survives_the_next_line_in_a_line_reply() {
    check_opening_heading(AgentKind::Codex, "›", "•");
}

const OPENERS: [(AgentKind, &str, &str); 2] = [(AgentKind::Claude, "❯ Check", "⏺"), (AgentKind::Codex, "› Check", "•")];

#[test]
fn keep_wrapped_partial_and_literal_examples_in_prose() {
    for (kind, person, marker) in OPENERS {
        for row in [
            "### Garden\n  Check the map.",
            "\x1b[1m###\x1b[0m Garden\n  Check the map.",
            "\x1b[1m### Garden\x1b[0m example\n  Check the map.",
            "\x1b[1m### Garden\x1b[0m\n  \x1b[3mCheck the map.\x1b[0m",
            "\x1b[1m### Garden\x1b[0m\n  [Map](https://example.test/)",
            "\x1b[1m### Garden\x1b[0m\n  \x60Check the map.\x60",
            "\x1b[1m### Garden\x1b[0m\n  1. Check the map.",
            "\x1b[1m### \x1b]8;;file:///note\x07Garden\x1b]8;;\x07\x1b[0m\n  Check the map.",
            "\x1b[1m### Garden path by the eastern gate\x1b[0m\n  continues here.",
            "Intro.\n\n  \x1b[1m### Garden\x1b[0m\n  Check the map.",
        ] {
            let screen = format!("{person}\n\n{marker} {row}");
            let rows = TerminalLines::from_raw_lines_cols(0, 40, screen.lines());
            let doc = build(kind, &rows, None);
            assert!(doc.agent_sent_files.is_empty() && doc.permission_prompt.is_none());
            assert!(
                !reply(&doc).any(|n| matches!(n, Node::Heading { .. })),
                "{screen:?} {doc:?}"
            );
            assert!(reply(&doc).any(|n| matches!(n, Node::Paragraph(v) if text(v).contains("###"))));
        }
    }
}

#[test]
fn an_opening_heading_leaves_later_content_unchanged() {
    let title = "\x1b[1m### Sjøløve 🌊\x1b[0m";
    let rest = "  Øya er her.\n\n  \x1b]8;;https://example.test/\x07Map\x1b]8;;\x07\n\n  ~~~text\n  ### Example\n  ~~~";
    for (kind, person, marker) in OPENERS {
        let read = |gap| {
            let screen = format!("{person}\n\n{marker} {title}\n{gap}{rest}");
            let doc = build(kind, &TerminalLines::from_raw_lines(0, screen.lines()), None);
            assert_eq!(doc.validate(), Ok(()));
            assert!(doc.agent_sent_files.is_empty() && doc.permission_prompt.is_none());
            doc
        };
        let expected = read("\n");
        let actual = read("");
        assert_eq!(actual, expected);
        let mut answer = reply(&actual);
        assert!(matches!(answer.next(), Some(Node::Heading { level: 3, text: t }) if text(t) == "Sjøløve 🌊"));
        assert!(matches!(answer.next(), Some(Node::Paragraph(body)) if text(body) == "Øya er her."));
        assert!(
            matches!(answer.next(), Some(Node::Paragraph(link)) if link[0].link.as_deref() == Some("https://example.test/"))
        );
        assert!(matches!(answer.next(), Some(Node::Code { text, .. }) if text == "### Example"));
    }
}

#[test]
fn a_heading_never_takes_the_last_list_item_slot() {
    const LIMIT: usize = horizon_conversation::DocumentLimits::MAX_NODES_PER_CONTAINER;
    for (kind, person, marker) in OPENERS {
        let top = format!("{marker} \x1b[1m### Garden\x1b[0m");
        let mut rows = vec![person, "", &top, "  Here are the paths.", ""];
        rows.extend(std::iter::repeat_n("  1. Path", LIMIT - 3));
        for full in [false, true] {
            if full {
                rows.push("  1. Path");
            }
            rows.push("  1. Last");
            let input = TerminalLines::from_raw_lines(0, &rows);
            let doc = build(kind, &input, None);
            assert_eq!(doc.validate(), Ok(()));
            let nodes: Vec<_> = reply(&doc).collect();
            assert_eq!(nodes.len(), LIMIT);
            if full {
                assert!(matches!(nodes[0], Node::Paragraph(v) if text(v) == "### Garden Here are the paths."));
            } else {
                assert!(matches!(nodes[0], Node::Heading { level: 3, text: t } if text(t) == "Garden"));
                assert!(matches!(nodes[1], Node::Paragraph(v) if text(v) == "Here are the paths."));
            }
            let Node::List { items, .. } = nodes[LIMIT - 1] else {
                panic!("last item lost")
            };
            assert!(matches!(&items[0].nodes[..], [Node::Paragraph(v)] if text(v) == "Last"));
            rows.pop();
        }
    }
}

#[test]
fn same_words_on_one_or_two_rows_follow_the_actual_boundary() {
    for (kind, person, marker) in OPENERS {
        let mut reader = IncrementalDocumentBuilder::new(kind);
        let mut previous = None;
        for split in [true, false, true] {
            let gap = if split { "\n  " } else { " " };
            let screen = format!("{person}\n\n{marker} \x1b[1m### Gate\x1b[0m{gap}Meet here.");
            let rows = TerminalLines::from_raw_lines(0, screen.lines());
            let doc = build(kind, &rows, previous.as_ref());
            assert_eq!(reader.build(&rows), &doc);
            assert_eq!(matches!(reply(&doc).next(), Some(Node::Heading { .. })), split);
            if let Some(last) = previous {
                assert_ne!(last.revision, doc.revision);
            }
            previous = Some(doc);
        }
    }
}

#[test]
fn a_new_heading_cannot_promote_a_later_marker() {
    for (kind, person, marker) in OPENERS {
        let title = format!("{marker} \x1b[1m### Route\x1b[0m");
        let body = "  Read this example.";
        let sample = "  › [file] ~/sample/plan.pdf (3 bytes)";
        for rows in [
            [person, "", &title, body, "", "  ~~~text", sample, "  ~~~"],
            [person, "", &title, body, "", "  - Map", sample, ""],
        ] {
            let actual = build(kind, &TerminalLines::from_raw_lines(0, rows), None);
            let mut plain = rows;
            let plain_title = format!("{marker} ### Route");
            plain[2] = &plain_title;
            let expected = build(kind, &TerminalLines::from_raw_lines(0, plain), None);
            assert!(matches!(reply(&actual).next(), Some(Node::Heading { .. })));
            assert_eq!(actual.agent_sent_files, expected.agent_sent_files);
            assert!(reply(&actual).skip(2).eq(reply(&expected).skip(1)));
        }
    }
}
