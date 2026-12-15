//! List structure in terminal replies (CONV-123).

#[path = "list_depth/continuation.rs"]
mod continuation;
#[path = "list_depth/numbers.rs"]
mod numbers;

use horizon_conversation::document::{IncrementalDocumentBuilder, build};
use horizon_conversation::model::{AgentKind, BlockBody, DocumentLimits, ListItem, Node};
use horizon_conversation::reader::TerminalLines;

const READERS: [(AgentKind, &str, &str); 2] = [
    (AgentKind::Claude, "❯ Check", "● Notes"),
    (AgentKind::Codex, "› Check", "• Notes"),
];

fn reply(reader: (AgentKind, &str, &str), rows: &[&str]) -> Vec<Node> {
    let (kind, question, answer) = reader;
    let mut lines = vec![question, "", answer, ""];
    lines.extend_from_slice(rows);
    let doc = build(kind, &TerminalLines::from_raw_lines(0, lines), None);
    assert_eq!(doc.validate(), Ok(()));
    doc.blocks
        .into_iter()
        .filter_map(|block| match block.body {
            BlockBody::Agent(nodes) => Some(nodes),
            _ => None,
        })
        .flatten()
        .collect()
}

fn items(nodes: &[Node], ordered: bool) -> &[ListItem] {
    let [
        Node::List {
            ordered: number,
            start: 1,
            items,
        },
    ] = nodes
    else {
        panic!("expected one list, got {nodes:?}");
    };
    assert_eq!(*number, ordered);
    items
}

fn check_tree(nodes: &[Node], mixed: bool) {
    let [Node::Paragraph(_), rest @ ..] = nodes else {
        panic!("expected notes followed by a list, got {nodes:?}");
    };
    let root = items(rest, mixed);
    assert_eq!(root.len(), 2, "{nodes:?}");
    let children = items(&root[0].nodes[1..], false);
    assert_eq!(children.len(), 1);
    let leaf = items(&children[0].nodes[1..], false);
    assert_eq!(leaf.len(), 1);
    assert_eq!(leaf[0].task, mixed.then_some(true));
    for (item, expected) in [
        (&root[0], "Fruit"),
        (&children[0], "Apples"),
        (&leaf[0], "Pears"),
        (&root[1], "Bread"),
    ] {
        let Node::Paragraph(text) = &item.nodes[0] else {
            panic!("missing {expected}")
        };
        assert_eq!(text[0].text, expected);
    }
}

#[test]
fn nested_bullets_return_to_the_first_column() {
    check_tree(
        &reply(READERS[0], &["  - Fruit", "    - Apples", "      - Pears", "  - Bread"]),
        false,
    );
    check_tree(
        &reply(
            READERS[1],
            &["  • Fruit", "      • Apples", "          • Pears", "  • Bread"],
        ),
        false,
    );
}

#[test]
fn numbered_items_can_contain_bullets_and_tasks() {
    for reader in READERS {
        check_tree(
            &reply(
                reader,
                &["  1. Fruit", "    - Apples", "      - [x] Pears", "  2. Bread"],
            ),
            true,
        );
    }
}

fn collect_items<'a>(nodes: &'a [Node], level: usize, out: &mut Vec<(usize, &'a str)>) {
    for node in nodes {
        if let Node::List { items, .. } = node {
            for item in items {
                let [Node::Paragraph(body), children @ ..] = &item.nodes[..] else {
                    panic!("expected an item body");
                };
                out.push((level, &body[0].text));
                collect_items(children, level + 1, out);
            }
        }
    }
}

fn outline(nodes: &[Node]) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    collect_items(nodes, 0, &mut out);
    out
}

#[test]
fn first_deep_marker_partial_dedent_and_single_space_drift_make_progress() {
    // The first marker is the root. Six cells on the way back from eight
    // returns to the four-cell level, even when six repeats.
    let rows = [
        "          - A",
        "  - B",
        "      - C",
        "          - D",
        "        - E",
        "        - F",
        "      - G",
        "       - H",
        "  - I",
    ];
    let expected = [
        (0, "A"),
        (0, "B"),
        (1, "C"),
        (2, "D"),
        (1, "E"),
        (1, "F"),
        (1, "G"),
        (1, "H"),
        (0, "I"),
    ];
    for reader in READERS {
        assert_eq!(outline(&reply(reader, &rows)), expected);
    }
}

#[test]
fn overdeep_rows_keep_their_text_and_the_following_paragraph() {
    let max = DocumentLimits::MAX_NESTING_DEPTH;
    let labels: Vec<_> = (0..max + 5).map(|i| format!("item{i}")).collect();
    let mut rows: Vec<_> = labels
        .iter()
        .enumerate()
        .map(|(i, name)| format!("  {}- {name}", "   ".repeat(i)))
        .collect();
    rows.extend(["  - Back".to_owned(), String::new(), "  End.".to_owned()]);
    let rows: Vec<_> = rows.iter().map(String::as_str).collect();
    for reader in READERS {
        let nodes = reply(reader, &rows);
        let mut expected: Vec<_> = labels
            .iter()
            .enumerate()
            .map(|(i, name)| (i.min(max - 1), name.as_str()))
            .collect();
        expected.push((0, "Back"));
        assert_eq!(outline(&nodes), expected);
        assert!(matches!(nodes.last(), Some(Node::Paragraph(text)) if text[0].text == "End."));
    }
}

#[test]
fn rapid_indent_changes_keep_items_in_order_across_the_limit() {
    let max = DocumentLimits::MAX_NODES_PER_CONTAINER;
    let rows: Vec<_> = (0..=max)
        .map(|i| format!("  {}- row{i}", " ".repeat([23, 0, 9, 3, 6, 0][i % 6])))
        .collect();
    let rows: Vec<_> = rows.iter().map(String::as_str).collect();
    for reader in READERS {
        let tree = reply(reader, &rows);
        let flat = outline(&tree);
        assert_eq!(flat.len(), max + 1);
        for (i, (_, text)) in flat.iter().enumerate() {
            assert_eq!(*text, format!("row{i}"));
        }
    }
}

#[test]
fn nested_numbering_and_link_offsets_survive_an_indented_task() {
    let rows = [
        "  - Fruit",
        "    - [x] Review",
        "        7. \x1b]8;;https://example.com/pear\x07Pear\x1b]8;;\x07",
        "        8. Plum",
        "  - Bread",
    ];
    for reader in READERS {
        let nodes = reply(reader, &rows);
        assert_eq!(
            outline(&nodes),
            [(0, "Fruit"), (1, "Review"), (2, "Pear"), (2, "Plum"), (0, "Bread")]
        );
        let root = items(&nodes[1..], false);
        let task = &items(&root[0].nodes[1..], false)[0];
        assert_eq!(task.task, Some(true));
        let Node::List {
            ordered: true,
            start: 7,
            items: numbered,
        } = &task.nodes[1]
        else {
            panic!("expected numbering from seven")
        };
        assert_eq!(numbered.len(), 2);
        let Node::Paragraph(link) = &numbered[0].nodes[0] else {
            panic!("expected a linked item")
        };
        assert_eq!(link[0].link.as_deref(), Some("https://example.com/pear"));
    }
}

#[test]
fn hanging_text_and_marker_shaped_wraps_stay_in_the_item() {
    let first = "  - A long sentence near the right edge of the current window";
    for reader in READERS {
        for rest in ["continues on its next row", "- including a literal dash"] {
            let continuation = format!("    {rest}");
            let joined = format!("{first} {rest}");
            assert_eq!(
                reply(reader, &[first, &continuation, "  - End"]),
                reply(reader, &[&joined, "  - End"])
            );
        }
    }
}

#[test]
fn overdeep_numbered_items_keep_their_own_starts() {
    let count = DocumentLimits::MAX_NESTING_DEPTH - 1;
    let mut rows: Vec<_> = (0..count).map(|i| format!("  {}- item{i}", "   ".repeat(i))).collect();
    for (i, start) in [7, 3, 5].into_iter().enumerate() {
        rows.push(format!("  {}{start}. entry{i}", "    ".repeat(count + i)));
    }
    let rows: Vec<_> = rows.iter().map(String::as_str).collect();
    for reader in READERS {
        let tree = reply(reader, &rows);
        let mut children = &tree[1..];
        for _ in 0..count {
            children = &items(children, false)[0].nodes[1..];
        }
        let numbers: Vec<_> = children
            .iter()
            .flat_map(|node| {
                let Node::List {
                    ordered: true,
                    start,
                    items,
                } = node
                else {
                    panic!("expected ordered items")
                };
                *start..*start + items.len() as u64
            })
            .collect();
        assert_eq!(numbers, [7, 3, 5]);
    }
}

#[test]
fn marker_columns_change_during_a_reply_even_when_the_words_stay_the_same() {
    for (kind, question, answer) in READERS {
        let mut builder = IncrementalDocumentBuilder::new(kind);
        let mut previous = None;
        for child in ["  - Pears", "    - Pears", "  - Pears"] {
            let input = TerminalLines::from_raw_lines(0, [question, "", answer, "", "  - Fruit", child, "  - Bread"]);
            let expected = build(kind, &input, previous.as_ref());
            assert_eq!(builder.build(&input), &expected);
            if let Some(last) = previous {
                assert_ne!(expected.blocks, last.blocks);
            }
            previous = Some(expected);
        }
    }
}

#[test]
fn an_indented_marker_inside_code_stays_literal() {
    for reader in READERS {
        let nodes = reply(
            reader,
            &[
                "  - Fruit",
                "    - Pears",
                "",
                "  ```text",
                "  - Sample",
                "    - Literal",
                "  ```",
            ],
        );
        assert_eq!(outline(&nodes), [(0, "Fruit"), (1, "Pears")]);
        assert!(matches!(nodes.last(), Some(Node::Code { text, .. }) if text == "- Sample\n  - Literal"));
    }
}

#[test]
fn a_truncated_duplicate_cannot_indent_the_last_complete_item() {
    // Leave no room for another separator. The next row has the same body
    // as the last complete item, but its marker is farther to the right.
    let mut remaining = DocumentLimits::MAX_TEXT_BYTES - 1 - "- End".len();
    let mut rows = Vec::new();
    while remaining > 0 {
        let bytes = remaining.min(2048);
        rows.push(format!("  - {}", "x".repeat(bytes - 3)));
        remaining -= bytes;
    }
    let mut rows: Vec<_> = rows.iter().map(String::as_str).collect();
    rows.extend(["  - End", "    - End"]);
    for reader in READERS {
        let nodes = reply(reader, &rows);
        let all = outline(&nodes);
        assert_eq!(all.last(), Some(&(0, "End")));
        assert_eq!(all.len(), rows.len() - 1);
    }
}

#[test]
fn blank_rows_in_a_loose_list_keep_the_siblings_of_a_nested_item_together() {
    for reader in READERS {
        let nodes = reply(
            reader,
            &[
                "  • Fruit",
                "      • Apples",
                "          • Pears",
                "",
                "      • Lemons",
                "      • Oranges",
                "",
                "  • Bread",
            ],
        );
        assert_eq!(
            outline(&nodes),
            [
                (0, "Fruit"),
                (1, "Apples"),
                (2, "Pears"),
                (1, "Lemons"),
                (1, "Oranges"),
                (0, "Bread")
            ]
        );
    }
}

#[test]
fn painted_task_boxes_under_a_number_keep_their_checked_state() {
    for reader in READERS {
        let nodes = reply(
            reader,
            &[
                "  1. Pack the basket",
                "      ☑ Verify the order",
                "      ☐ Sign the receipt",
                "",
                "  2. Bring a bag",
            ],
        );
        let root = items(&nodes[1..], true);
        let tasks = items(&root[0].nodes[1..], false);
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[0].task, Some(true));
        assert_eq!(tasks[1].task, Some(false));
        assert_eq!(
            outline(&nodes),
            [
                (0, "Pack the basket"),
                (1, "Verify the order"),
                (1, "Sign the receipt"),
                (0, "Bring a bag")
            ]
        );
    }
}

#[test]
fn a_status_box_outside_a_list_stays_text_and_a_wrapped_marker_stays_in_its_task() {
    for reader in READERS {
        let plain = reply(reader, &["  Status", "", "    ☑ Saved"]);
        assert!(outline(&plain).is_empty());
        assert!(matches!(plain.last(), Some(Node::Paragraph(text)) if text[0].text.contains("☑ Saved")));

        let start = "      ☑ Verify the order that fills the remaining width of this window";
        let joined = format!("{start} - continues");
        assert_eq!(
            reply(reader, &["  1. Pack", start, "        - continues", "  2. Bring"]),
            reply(reader, &["  1. Pack", &joined, "  2. Bring"])
        );
    }
}

#[test]
fn headings_and_dedented_prose_end_a_list_before_an_indented_group() {
    for reader in READERS {
        for heading in ["## Next", " ## Next", "  ## Next", "     ## Next"] {
            let rows = [
                "  1. Pack",
                heading,
                "      • Fruit",
                "        • Apples",
                "      • Bread",
            ];
            assert_eq!(
                outline(&reply(reader, &rows)),
                [(0, "Pack ## Next"), (0, "Fruit"), (1, "Apples"), (0, "Bread")],
                "{heading:?}"
            );
        }
        let rows = [
            "  - Stock",
            "    - Count",
            "    Another group.",
            "",
            "      - Flour",
            "        - Rye",
            "      - Milk",
        ];
        assert_eq!(
            outline(&reply(reader, &rows)),
            [
                (0, "Stock"),
                (1, "Count Another group."),
                (0, "Flour"),
                (1, "Rye"),
                (0, "Milk")
            ]
        );
    }
}

#[test]
fn a_hanging_continuation_keeps_the_parent_for_its_child_items() {
    for reader in READERS {
        let rows = [
            "  1. Pack",
            "     Verify these supplies:",
            "      • Apples",
            "      • Pears",
            "  2. Bring",
        ];
        assert_eq!(
            outline(&reply(reader, &rows)),
            [
                (0, "Pack Verify these supplies:"),
                (1, "Apples"),
                (1, "Pears"),
                (0, "Bring")
            ]
        );
    }
}
