//! Printed numbers in reply lists (CONV-123).

use horizon_conversation::document::{IncrementalDocumentBuilder, build, build_paged_document};
use horizon_conversation::model::{AgentKind, AssetRef, BlockBody, DocumentLimits, Node};
use horizon_conversation::reader::TerminalLines;

use super::{READERS, outline, reply};

// The document and the wire both use one start number for a run of items.
pub(super) fn numbered_runs(nodes: &[Node]) -> Vec<(u64, usize)> {
    nodes
        .iter()
        .filter_map(|node| match node {
            Node::List {
                ordered: true,
                start,
                items,
            } => Some((*start, items.len())),
            _ => None,
        })
        .collect()
}

#[test]
fn numbered_items_keep_printed_years_and_body_digits() {
    for reader in READERS {
        let nodes = reply(reader, &["  2024. Alpha 87", "  2026. Beta 76", "  2027. Gamma 65"]);
        assert_eq!(numbered_runs(&nodes), [(2024, 1), (2026, 2)]);
        assert_eq!(outline(&nodes), [(0, "Alpha 87"), (0, "Beta 76"), (0, "Gamma 65")]);
    }
}

#[test]
fn numbered_items_keep_zero_repeats_and_restarts() {
    for reader in READERS {
        let nodes = reply(
            reader,
            &["  0. Start", "  1. Once", "  1. Again", "  7. A", "  7. B", "  0. End"],
        );
        assert_eq!(numbered_runs(&nodes), [(0, 2), (1, 1), (7, 1), (7, 1), (0, 1)]);
    }
}

#[test]
fn numbered_items_keep_zero_as_a_list_start() {
    for reader in READERS {
        let nodes = reply(reader, &["  999999999. Max", "  0. Zero", "  1. One", "  2. Two"]);
        assert_eq!(numbered_runs(&nodes), [(999_999_999, 1), (0, 3)]);
    }
}

#[test]
fn numbered_items_keep_independent_sequences_at_each_level() {
    for reader in READERS {
        let nodes = reply(
            reader,
            &[
                "  7. Basket",
                "    7. Pear",
                "    9. Plum",
                "    10. Fig",
                "  8. Bread",
                "  3. Milk",
            ],
        );
        assert_eq!(numbered_runs(&nodes), [(7, 2), (3, 1)]);
        let Node::List { items, .. } = &nodes[1] else {
            panic!("expected Basket");
        };
        assert_eq!(numbered_runs(&items[0].nodes), [(7, 1), (9, 2)]);
        assert_eq!(
            outline(&nodes),
            [
                (0, "Basket"),
                (1, "Pear"),
                (1, "Plum"),
                (1, "Fig"),
                (0, "Bread"),
                (0, "Milk")
            ]
        );
    }
}

#[test]
fn numbered_items_keep_a_gap_across_blank_lines() {
    for reader in READERS {
        for gap in ["", "    - Child"] {
            let rows = ["  7. First", gap, "", "  9. Later", "", "  10. Last"];
            assert_eq!(numbered_runs(&reply(reader, &rows)), [(7, 1), (9, 2)]);
        }
    }
}

#[test]
fn numbered_items_keep_padded_and_oversized_markers_as_text() {
    for reader in READERS {
        let rows = ["  007. Tag", "  1234567890. Reference", "  18446744073709551616. Large"];
        let nodes = reply(reader, &rows);
        assert!(numbered_runs(&nodes).is_empty(), "{nodes:?}");
        let text: String = nodes
            .iter()
            .flat_map(|node| {
                let Node::Paragraph(runs) = node else {
                    panic!("unexpected node {node:?}");
                };
                runs.iter().map(|run| run.text.as_str())
            })
            .collect();
        for row in rows {
            assert!(text.contains(row.trim()), "{text:?}");
        }
    }
}

#[test]
fn numbered_items_keep_a_gap_in_the_middle_of_a_live_reply() {
    for (kind, question, answer) in READERS {
        let mut builder = IncrementalDocumentBuilder::new(kind);
        let mut previous = None;
        for (middle, expected) in [("  8. B", 1), ("  9. B", 3), ("  8. B", 1)] {
            let input = TerminalLines::from_raw_lines(0, [question, "", answer, "", "  7. A", middle, "  9. C"]);
            let doc = build(kind, &input, previous.as_ref());
            assert_eq!(builder.build(&input), &doc);
            let count: usize = doc
                .blocks
                .iter()
                .filter_map(|block| match &block.body {
                    BlockBody::Agent(nodes) => Some(numbered_runs(nodes).len()),
                    _ => None,
                })
                .sum();
            assert_eq!(count, expected);
            previous = Some(doc);
        }
    }
}

#[test]
fn numbered_items_in_quotes_keep_gaps_across_paragraphs() {
    let nodes = reply(READERS[1], &["  > 7. A", "", "  > 9. B"]);
    let [Node::Paragraph(_), Node::Quote(inner)] = &nodes[..] else {
        panic!("expected a quote, got {nodes:?}");
    };
    assert_eq!(numbered_runs(inner), [(7, 1), (9, 1)]);
}

#[test]
fn numbered_items_only_use_printed_numbers_in_rendered_replies() {
    let md = "7. Left 7\n9. Right 9";
    let common = horizon_conversation::markdown::to_nodes(md, &DocumentLimits);
    assert_eq!(numbered_runs(&common), [(7, 2)]);

    for (kind, question, answer) in READERS {
        let prompt = question.replace("Check", "7. Left 7");
        let input = TerminalLines::from_raw_lines(
            0,
            [
                &prompt,
                "  9. Right 9",
                "",
                answer,
                "",
                "  ~~~text",
                "  7. Left 7",
                "  9. Right 9",
                "  ~~~",
            ],
        );
        let doc = build(kind, &input, None);
        let mut person = false;
        let mut code = false;
        for block in doc.blocks {
            match block.body {
                BlockBody::Person(nodes) => {
                    let [Node::Paragraph(runs)] = nodes.as_slice() else {
                        panic!("expected prompt text, got {nodes:?}");
                    };
                    let text: String = runs.iter().map(|run| run.text.as_str()).collect();
                    person = text.contains("7. Left 7") && text.contains("9. Right 9");
                }
                BlockBody::Agent(nodes) => {
                    code = nodes
                        .iter()
                        .any(|node| matches!(node, Node::Code { text, .. } if text.contains(md)));
                }
                _ => {}
            }
        }
        assert!(person && code, "{kind:?}: person={person}, code={code}");
    }
}

#[test]
fn padded_and_large_markers_keep_existing_file_eligibility() {
    for (kind, question, answer) in READERS {
        let input = TerminalLines::from_raw_lines(
            0,
            [
                question,
                "",
                answer,
                "",
                "  007. › [file] ~/sample/padded.pdf (3 bytes)",
                "  1234567890. › [file] ~/sample/large.pdf (3 bytes)",
                "  18446744073709551616. › [file] ~/sample/prose.pdf (3 bytes)",
            ],
        );
        let doc = build(kind, &input, None);
        let assets: Vec<_> = doc.agent_sent_files.iter().map(AssetRef::as_str).collect();
        assert_eq!(assets, ["~/sample/prose.pdf"]);
    }
}

#[test]
fn repeated_starts_keep_the_bounded_prefix_and_the_last_items() {
    const LIMIT: usize = DocumentLimits::MAX_NODES_PER_CONTAINER;
    for (kind, question, intro, next, done) in [
        (AgentKind::Claude, "❯ First", "⏺ Intro", "❯ Another", "⏺ Done."),
        (AgentKind::Codex, "› First", "• Intro", "› Another", "• Done."),
    ] {
        let rows: Vec<_> = (0..=LIMIT).map(|i| format!("  1. Entry {i}")).collect();
        let mut lines = vec![question, "", intro, ""];
        lines.extend(rows.iter().map(String::as_str));
        let mut builder = IncrementalDocumentBuilder::new(kind);
        for count in [LIMIT - 1, LIMIT, LIMIT + 1, LIMIT - 1, LIMIT + 1] {
            let input = TerminalLines::from_raw_lines_cols(0, 120, lines[..4 + count].iter().copied());
            let doc = builder.build(&input);
            assert_eq!(doc.validate(), Ok(()));
            assert_eq!(doc.blocks.len(), 2);
            let BlockBody::Agent(nodes) = &doc.blocks[1].body else {
                panic!("expected the original reply");
            };
            assert_eq!(nodes.len(), LIMIT);
            let kept = if count < LIMIT { count } else { LIMIT - 2 };
            let runs = numbered_runs(nodes);
            assert_eq!(runs.len(), kept);
            assert!(runs.iter().all(|run| *run == (1, 1)));
            let items = outline(nodes);
            assert_eq!(items.len(), kept);
            for (i, (level, body)) in items.into_iter().enumerate() {
                assert_eq!(level, 0);
                assert_eq!(body, format!("Entry {i}"));
            }
            if kept < count {
                let Node::Paragraph(tail) = &nodes[kept + 1] else {
                    panic!("expected a literal tail");
                };
                assert_eq!(tail.len(), 1);
                assert!(tail[0].link.is_none() && tail[0].style.is_empty());
                let expected: Vec<_> = rows[kept..count].iter().map(|row| row.trim()).collect();
                assert_eq!(tail[0].text, expected.join("\n"));
            }
        }
        lines.extend(["", "  Landing.", "", next, "", done, ""]);
        let input = TerminalLines::from_raw_lines_cols(0, 120, lines);
        let doc = build(kind, &input, None);
        assert_eq!(doc.blocks.len(), 4);
        assert_eq!(doc.blocks[1].id.line(), 2);
        assert_eq!(doc.blocks[2].id.line(), (LIMIT + 8) as u64);
        let BlockBody::Agent(nodes) = &doc.blocks[1].body else {
            panic!("expected the original reply");
        };
        let Some(Node::Paragraph(runs)) = nodes.last() else {
            panic!("expected the literal ending");
        };
        let expected: Vec<_> = rows[LIMIT - 2..].iter().map(|row| row.trim()).collect();
        assert_eq!(runs[0].text, format!("{}\n\nLanding.", expected.join("\n")));
        assert_eq!(builder.build(&input).blocks, doc.blocks);
        assert_eq!(build_paged_document(kind, &input, 512).to_document().blocks, doc.blocks);
    }
}

#[test]
fn a_numbered_tail_uses_only_free_space_and_keeps_file_markers_literal() {
    const LIMIT: usize = DocumentLimits::MAX_NODES_PER_CONTAINER;
    let repeated = vec!["  0. Twin"; LIMIT - 2];
    for (kind, question, answer) in READERS {
        let mut lines = vec![question, "", answer, "", "  › [file] ~/sample/before.pdf (3 bytes)"];
        lines.extend_from_slice(&repeated);
        lines.extend(["  0. Twin", "  999999999. › [file] ~/sample/later.pdf (3 bytes)"]);
        let doc = build(kind, &TerminalLines::from_raw_lines_cols(0, 120, lines), None);
        assert_eq!(doc.validate(), Ok(()));
        assert_eq!(
            doc.agent_sent_files.iter().map(AssetRef::as_str).collect::<Vec<_>>(),
            ["~/sample/before.pdf"]
        );
        let BlockBody::Agent(nodes) = &doc.blocks[1].body else {
            panic!("expected the original reply");
        };
        assert_eq!(nodes.len(), LIMIT);
        let Some(Node::Paragraph(runs)) = nodes.last() else {
            panic!("expected numbered text");
        };
        assert_eq!(
            runs[0].text,
            "0. Twin\n0. Twin\n999999999. › [file] ~/sample/later.pdf (3 bytes)"
        );
        assert!(runs[0].link.is_none());
    }
}

#[test]
fn a_full_list_continues_at_the_printed_value_across_a_blank_line() {
    let count = DocumentLimits::MAX_NODES_PER_CONTAINER;
    let mut rows: Vec<_> = (0..count + 3).map(|i| format!("  {i}. Entry {i}")).collect();
    rows.insert(count / 2, String::new());
    let rows: Vec<_> = rows.iter().map(String::as_str).collect();
    for reader in READERS {
        let nodes = reply(reader, &rows);
        assert_eq!(numbered_runs(&nodes), [(0, count), (count as u64, 3)]);
    }
}
