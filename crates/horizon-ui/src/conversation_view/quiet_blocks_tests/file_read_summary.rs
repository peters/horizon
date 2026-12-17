use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, IncrementalDocumentBuilder, build_paged_history};

use super::*;

fn summary_doc(row: &str) -> ConversationDocument {
    let source = TerminalLines::from_raw_lines(4, ["❯ Check the tide.", "", row, "", "● Done."]);
    let doc = build(AgentKind::Claude, &source, None);
    assert_eq!(IncrementalDocumentBuilder::new(AgentKind::Claude).build(&source), &doc);
    assert_eq!(build_paged_history(AgentKind::Claude, &source, 4).blocks, doc.blocks);
    doc
}

fn summary_fields(doc: &ConversationDocument) -> (BlockId, &ToolCall) {
    let mut groups = doc.blocks.iter().filter_map(|block| match &block.body {
        BlockBody::ToolRun(calls) => Some((block.id, calls.as_slice())),
        _ => None,
    });
    let (id, [call]) = groups.next().expect("tool group") else {
        panic!("one summary row");
    };
    assert!(groups.next().is_none());
    (id, call)
}

fn labels(frame: &egui::FullOutput) -> Vec<&str> {
    let mut shapes = Vec::new();
    collect_shapes(&frame.shapes, &mut shapes);
    shapes
        .into_iter()
        .filter_map(|shape| match shape {
            Shape::Text(text) => Some(text.galley.job.text.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn file_read_summary_keeps_the_count_and_opens_one_detail() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(725);
    let options = ConversationViewOptions::default();
    let size = Vec2::new(560.0, 480.0);
    for (revision, name, argument) in [(1, "Read", "3 files"), (2, "Reading", "1 file…"), (3, "Read", "1 file")] {
        let mut doc = summary_doc(&format!("  {name} {argument} (ctrl+o to expand)"));
        doc.revision = revision;
        let (id, call) = summary_fields(&doc);
        assert_eq!((call.name.as_str(), call.argument.as_str()), (name, argument));
        assert_eq!(call.preview, [] as [String; 0]);
        let (frame, _) = run_view_frame(&ctx, size, Vec::new(), &mut view, &doc, options);
        let closed = labels(&frame);
        assert!(closed.contains(&name) && closed.contains(&argument), "{closed:?}");
        assert!(
            !closed
                .iter()
                .any(|label| label.contains("tool call") || label.contains("ctrl+o"))
        );
        let mut shapes = Vec::new();
        collect_shapes(&frame.shapes, &mut shapes);
        let point = painted_text_rect(&shapes, argument).center();
        let _ = run_view_frame(&ctx, size, Vec::new(), &mut view, &doc, options);
        view.reset_layout_stats();
        let _ = run_view_frame(
            &ctx,
            size,
            vec![egui::Event::PointerMoved(point)],
            &mut view,
            &doc,
            options,
        );
        assert_eq!(view.last_frame_shaped_galleys(), 0);
        assert_eq!(view.layout_stats().misses, 0);
        for expanded in [true, false] {
            let actions = click_point(&ctx, size, point, &mut view, &doc, options);
            assert_eq!(actions, [ConversationAction::ToolRunToggled { block_id: id, expanded }]);
            let (after, _) = run_view_frame(&ctx, size, Vec::new(), &mut view, &doc, options);
            let visible = labels(&after);
            for text in [name, argument] {
                assert_eq!(
                    visible.iter().filter(|item| **item == text).count(),
                    1 + usize::from(expanded),
                    "{visible:?}"
                );
            }
        }
    }
}

#[test]
fn file_read_summary_preserves_ordinary_tool_labels() {
    let _guard = with_theme(ResolvedTheme::Light);
    let ctx = test_ctx();
    let mut view = ConversationView::new(726);
    let options = ConversationViewOptions::default();
    let size = Vec2::new(470.0, 480.0);
    let id = BlockId::new(8);
    let mut doc = tool_run_test_doc(id);
    for (name, argument, preview) in [
        ("Read", "1 file, listed 1 directory", None),
        ("Read", "3 files in notes", None),
        ("Read", "3 files", Some("Literal result")),
        ("Read", "3 files (ctrl+o to expand)", None),
        ("Read", "3 files\nnew line", None),
        ("Read", "3 files.rs", None),
        ("Read", "0 files", None),
        ("Read", "01 file", None),
        ("Read", "+3 files", None),
        ("Read", "1 files", None),
        ("Read", "2 file", None),
        ("Read", "3 filer", None),
        ("Reading", "3 files", None),
        ("Reading", "1 file…", Some("  ")),
        ("Reading 1 file… (ctrl+o to expand)", "", None),
        ("Reading 1 file… (ctrl+o to expand)", "note", Some("src/dock.txt")),
        ("Reading 1 file… (other hint)", "", Some("src/dock.txt")),
        ("Read", "18446744073709551616 files", None),
        ("Other", "3 files", None),
        ("Les", "3 filer", None),
        ("Bash", "echo 'Read 3 files (ctrl+o to expand)'", None),
    ] {
        doc.revision += 1;
        doc.blocks[0].body = BlockBody::ToolRun(vec![ToolCall {
            name: name.into(),
            argument: argument.into(),
            preview: preview.into_iter().map(str::to_owned).collect(),
        }]);
        let (frame, _) = run_view_frame(&ctx, size, Vec::new(), &mut view, &doc, options);
        let closed = labels(&frame);
        assert!(
            closed.contains(&"1 tool call") && closed.contains(&name),
            "{argument:?}: {closed:?}"
        );
    }
    doc.revision += 1;
    doc.blocks[0].body = BlockBody::ToolRun(vec![
        ToolCall {
            name: "Read".into(),
            argument: "3 files".into(),
            preview: Vec::new(),
        },
        ToolCall {
            name: "Edit".into(),
            argument: "field.rs".into(),
            preview: Vec::new(),
        },
    ]);
    let (frame, _) = run_view_frame(&ctx, size, Vec::new(), &mut view, &doc, options);
    let mixed = labels(&frame);
    assert!(
        mixed.contains(&"2 tool calls") && mixed.contains(&"Read · Edit"),
        "{mixed:?}"
    );
}

#[test]
fn file_read_summary_keeps_the_file_in_the_open_list() {
    let _guard = with_theme(ResolvedTheme::Light);
    let ctx = test_ctx();
    let mut view = ConversationView::new(727);
    let options = ConversationViewOptions::default();
    let size = Vec2::new(375.0, 480.0);
    for (revision, marker, count, path) in [
        (1, "  ", "1 file…", "src/dock.txt"),
        (2, "  ", "2 files…", "src/routes.txt"),
        (3, "● ", "1 file…", "src/dock.txt"),
        (4, "⏺ ", "2 files…", "src/routes.txt"),
    ] {
        let header = format!("{marker}Reading {count} (ctrl+o to expand)");
        let file = format!("  ⎿  {path}");
        let source = TerminalLines::from_raw_lines(4, ["❯ Check the tide.", "", &header, &file]);
        let mut doc = build(AgentKind::Claude, &source, None);
        doc.revision = revision;
        let (id, call) = summary_fields(&doc);
        assert_eq!(call.preview, [path], "{call:?}");
        let (frame, _) = run_view_frame(&ctx, size, Vec::new(), &mut view, &doc, options);
        let closed = labels(&frame);
        assert!(
            closed.contains(&"Reading") && closed.contains(&count),
            "{closed:?} {call:?}"
        );
        assert!(!closed.contains(&path));
        let mut shapes = Vec::new();
        collect_shapes(&frame.shapes, &mut shapes);
        let point = painted_text_rect(&shapes, count).center();
        for expanded in [true, false] {
            let actions = click_point(&ctx, size, point, &mut view, &doc, options);
            assert_eq!(actions, [ConversationAction::ToolRunToggled { block_id: id, expanded }]);
            let (after, _) = run_view_frame(&ctx, size, Vec::new(), &mut view, &doc, options);
            let visible = labels(&after);
            assert_eq!(visible.contains(&path), expanded, "{visible:?}");
            if expanded && marker != "  " {
                assert!(visible.contains(&call.name.as_str()), "{visible:?}");
            }
        }
    }
}

#[test]
fn file_read_summary_leaves_literal_text_in_prompts_replies_and_code() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(728);
    let options = ConversationViewOptions::default();
    let prompt = "Read 3 files (ctrl+o to expand)";
    let reply = "Reading 2 files… (ctrl+o to expand)";
    let code = "printf 'Read 1 file (ctrl+o to expand)'";
    let doc = ConversationDocument::from_parts(
        true,
        vec![
            Block {
                id: BlockId::new(1),
                body: BlockBody::Person(vec![Node::Paragraph(vec![plain(prompt)])]),
            },
            Block {
                id: BlockId::new(2),
                body: BlockBody::Agent(vec![
                    Node::Paragraph(vec![plain(reply)]),
                    Node::Paragraph(vec![Inline {
                        style: InlineStyle::CODE,
                        ..plain(code)
                    }]),
                ]),
            },
        ],
        None,
        1,
        Vec::new(),
    );
    let (frame, _) = run_view_frame(&ctx, Vec2::new(900.0, 480.0), Vec::new(), &mut view, &doc, options);
    let visible = labels(&frame);
    for text in [prompt, reply, code] {
        assert!(visible.iter().any(|label| label.contains(text)), "{visible:?}");
    }
}
