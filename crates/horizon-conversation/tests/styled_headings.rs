//! Terminal headings are evidence about presentation in reply prose only.

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, IncrementalDocumentBuilder, Inline, Node};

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

#[test]
fn styled_headings_require_an_unlinked_marker_and_a_complete_title() {
    for row in [
        "### Garden",
        "\x1b[1m###\x1b[0m Garden",
        "### \x1b[1mGarden\x1b[0m",
        "\x1b[1m### Garden\x1b[0m example",
        "\x1b[1m#\x1b[0m## \x1b[1mGarden\x1b[0m",
        "### **Garden**",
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
