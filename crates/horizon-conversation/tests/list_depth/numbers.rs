//! Printed numbers in reply lists (CONV-123).

use horizon_conversation::document::{IncrementalDocumentBuilder, build};
use horizon_conversation::model::{AssetRef, BlockBody, DocumentLimits, Node};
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
fn repeated_starts_keep_the_bounded_prefix() {
    let count = DocumentLimits::MAX_NODES_PER_CONTAINER;
    let rows: Vec<_> = (0..=count).map(|i| format!("  1. Entry {i}")).collect();
    let rows: Vec<_> = rows.iter().map(String::as_str).collect();
    for reader in READERS {
        let nodes = reply(reader, &rows);
        // Each repeated number needs a separate list. The introduction uses one root slot.
        assert_eq!(nodes.len(), count);
        assert_eq!(numbered_runs(&nodes), vec![(1, 1); count - 1]);
        let items = outline(&nodes);
        assert_eq!(items.len(), count - 1);
        for (i, (_, text)) in items.iter().enumerate() {
            assert_eq!(*text, format!("Entry {i}"));
        }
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
