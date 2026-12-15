//! List continuations in one reply (CONV-123).

use horizon_conversation::document::{IncrementalDocumentBuilder, build, build_paged_document};
use horizon_conversation::model::{AgentKind, AssetRef, BlockBody, DocumentLimits, Node};
use horizon_conversation::reader::TerminalLines;

use super::{READERS, numbers::numbered_runs, outline, reply};

const LIMIT: usize = DocumentLimits::MAX_NODES_PER_CONTAINER;

#[test]
fn a_long_numbered_reply_reaches_the_last_item_before_the_next_turn() {
    let rows: Vec<_> = (1..=LIMIT + 1).map(|i| format!("  {i}. station{i:04}")).collect();
    for (kind, question, intro, next, done) in [
        (AgentKind::Claude, "❯ First", "⏺ Intro", "❯ Another", "⏺ Done."),
        (AgentKind::Codex, "› First", "• Intro", "› Another", "• Done."),
    ] {
        let mut lines = vec![question, "", intro, ""];
        lines.extend(rows.iter().map(String::as_str));
        let mut builder = IncrementalDocumentBuilder::new(kind);
        for count in [LIMIT - 1, LIMIT, LIMIT + 1] {
            let input = TerminalLines::from_raw_lines_cols(0, 120, lines[..4 + count].iter().copied());
            let doc = builder.build(&input);
            assert_eq!(doc.validate(), Ok(()));
            assert_eq!(doc.blocks.len(), 2);
            let BlockBody::Agent(nodes) = &doc.blocks[1].body else {
                panic!("expected one reply");
            };
            let mut runs = vec![(1, count.min(LIMIT))];
            if count > LIMIT {
                runs.push(((LIMIT + 1) as u64, 1));
            }
            assert_eq!(numbered_runs(nodes), runs);
            let list = outline(nodes);
            assert_eq!(list.len(), count);
            for (index, (depth, text)) in list.iter().enumerate() {
                assert_eq!(*depth, 0);
                assert_eq!(*text, format!("station{:04}", index + 1));
            }
        }
        lines.extend(["", next, "", done, ""]);
        let input = TerminalLines::from_raw_lines_cols(0, 120, lines);
        let doc = build(kind, &input, None);
        assert_eq!(doc.validate(), Ok(()));
        assert_eq!(doc.blocks.len(), 4);
        let BlockBody::Agent(nodes) = &doc.blocks[1].body else {
            panic!("expected the original reply");
        };
        assert_eq!(outline(nodes).last(), Some(&(0, "station1025")));
        assert_eq!(doc.blocks[1].id.line(), 2);
        assert_eq!(doc.blocks[2].id.line(), (LIMIT + 6) as u64);
        assert_eq!(builder.build(&input).blocks, doc.blocks);
        assert_eq!(build_paged_document(kind, &input, 512).to_document().blocks, doc.blocks);
    }
}

#[test]
fn a_child_of_the_last_item_and_a_number_restart_keep_their_parent() {
    let mut rows: Vec<_> = (1..=LIMIT).map(|i| format!("  {i}. Row {i}")).collect();
    rows.extend(["    7. Child", "      - [x] Leaf", "  0. Next"].map(String::from));
    let rows: Vec<_> = rows.iter().map(String::as_str).collect();
    for reader in READERS {
        let nodes = reply(reader, &rows);
        assert_eq!(numbered_runs(&nodes), [(1, LIMIT), (0, 1)]);
        assert_eq!(&outline(&nodes)[LIMIT..], &[(1, "Child"), (2, "Leaf"), (0, "Next")]);
    }
}

#[test]
fn a_full_child_list_continues_under_its_parent() {
    let mut rows = vec![String::from("  1. Parent")];
    rows.extend((1..=LIMIT + 1).map(|i| format!("    {i}. Row {i}")));
    rows.push(String::from("  2. Next"));
    let rows: Vec<_> = rows.iter().map(String::as_str).collect();
    for reader in READERS {
        let nodes = reply(reader, &rows);
        let Node::List { items, .. } = &nodes[1] else {
            panic!("expected a parent list");
        };
        assert_eq!(numbered_runs(&items[0].nodes), [(1, LIMIT), (1025, 1)]);
        let list = outline(&nodes);
        assert_eq!(list.len(), LIMIT + 3);
        assert_eq!(&list[LIMIT..], &[(1, "Row 1024"), (1, "Row 1025"), (0, "Next")]);
    }
}

#[test]
fn the_next_item_keeps_a_checkbox_and_cannot_grant_a_file() {
    let mut rows: Vec<_> = (1..=LIMIT).map(|i| format!("  - [ ] Row {i}")).collect();
    rows.push(String::from("  - [x] › [file] ~/sample/hidden.pdf (3 bytes)"));
    for (kind, question, answer) in READERS {
        let mut lines = vec![question, "", answer, "", "  › [file] ~/sample/original.pdf (3 bytes)"];
        lines.extend(rows.iter().map(String::as_str));
        let input = TerminalLines::from_raw_lines_cols(0, 120, lines);
        let doc = build(kind, &input, None);
        assert_eq!(doc.validate(), Ok(()));
        assert_eq!(
            doc.agent_sent_files.iter().map(AssetRef::as_str).collect::<Vec<_>>(),
            ["~/sample/original.pdf"]
        );
        let BlockBody::Agent(nodes) = &doc.blocks[1].body else {
            panic!("expected agent reply");
        };
        let Some(Node::List {
            ordered: false, items, ..
        }) = nodes.last()
        else {
            panic!("expected continuation");
        };
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].task, Some(true));
        assert!(
            outline(nodes)
                .last()
                .is_some_and(|(_, text)| text.contains("hidden.pdf"))
        );
    }
}
