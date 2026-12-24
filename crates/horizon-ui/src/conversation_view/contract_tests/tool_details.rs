use super::*;

fn details_doc() -> ConversationDocument {
    doc_with_blocks(vec![Block {
        id: BlockId::new(1),
        body: BlockBody::ToolRun(vec![
            ToolCall {
                name: "mcp__demo__list_visible_trails".to_owned(),
                argument: "show-stock".to_owned(),
                preview: vec!["first X7".to_owned()],
            },
            ToolCall {
                name: "Run".to_owned(),
                argument: "show-tide".to_owned(),
                preview: Vec::new(),
            },
        ]),
    }])
}

#[test]
fn summary_marks_shortened_names_and_open_calls_fit_the_column_after_resize() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(107);
    let doc = details_doc();
    for (width, zoom, compact) in [(320.0, 2.0, true), (1100.0, 1.0, false), (320.0, 2.0, true)] {
        let options = ConversationViewOptions {
            zoom,
            expand_tool_runs_by_default: true,
            ..ConversationViewOptions::default()
        };
        let frame = run_borderless(&ctx, Vec2::new(width, 1200.0), &mut view, &doc, options);
        let column = view.last_layout().column_rect.expect("reading column");
        assert!(column.width() <= text_layout(width, zoom).column_width + 1.0);
        let text_rect = |text: &str| {
            let (shape, clip) = frame
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text() == text => Some((t, s.clip_rect)),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {text}"));
            let rect = Rect::from_min_size(shape.pos, shape.galley.size());
            assert!(!shape.galley.elided, "shortened detail {text}");
            assert!(
                column.intersect(clip).expand(1.0).contains_rect(rect),
                "{text}: {rect:?} in {column:?}"
            );
            rect
        };
        let long_name = text_rect("mcp__demo__list_visible_trails");
        let first = text_rect("show-stock");
        let output = text_rect("first X7");
        let short_name = text_rect("Run");
        let second = text_rect("show-tide");
        assert!(output.top() >= first.bottom() && output.bottom() <= short_name.top());
        for (name, arg) in [(long_name, first), (short_name, second)] {
            if compact {
                assert!(arg.top() >= name.bottom() && (arg.left() - name.left()).abs() < 1.0);
            } else {
                assert!(arg.left() > name.right() && arg.top() < name.bottom());
            }
        }
        assert_eq!(painted_elided_ellipsis(&frame.shapes), compact);
    }
}

#[test]
fn short_names_fit_beside_the_count_at_large_text_size() {
    let _guard = with_theme(ResolvedTheme::Light);
    let ctx = test_ctx();
    let options = ConversationViewOptions {
        zoom: 2.0,
        ..ConversationViewOptions::default()
    };
    for name in ["Ran", "Bash"] {
        let doc = doc_with_blocks(vec![Block {
            id: BlockId::new(1),
            body: BlockBody::ToolRun(vec![ToolCall {
                name: name.to_owned(),
                argument: "show-stock".to_owned(),
                preview: Vec::new(),
            }]),
        }]);
        let mut view = ConversationView::new(108);
        let frame = run_frame_with_events(&ctx, Vec2::new(320.0, 800.0), vec![], &mut view, &doc, options);
        assert!(frame.shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t)
            if t.galley.text() == name && !t.galley.elided
                && s.clip_rect.expand(0.5).contains_rect(Rect::from_min_size(t.pos, t.galley.size())))));
    }
}

#[test]
fn a_long_result_of_a_notice_row_ends_with_an_ellipsis() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let long = "failed because the tide gauge at the north pier did not answer in thirty seconds";
    let label = "Check tide pool sensor readings";
    for (width, label, result, shortened) in [
        (936.0, label, long, false),
        (380.0, label, long, true),
        (380.0, label, "completed (exit code 0)", false),
        // A short label gives the rest of its place to the result.
        (380.0, "Sync", "failed because the gauge did not answer", false),
    ] {
        let doc = doc_with_blocks(vec![Block {
            id: BlockId::new(1),
            body: BlockBody::ToolRun(vec![ToolCall {
                name: horizon_conversation::BACKGROUND_NOTICE_TOOL_NAME.to_owned(),
                argument: label.to_owned(),
                preview: vec![result.to_owned()],
            }]),
        }]);
        let mut view = ConversationView::new(142);
        let options = ConversationViewOptions::default();
        let frame = run_frame_with_events(&test_ctx(), Vec2::new(width, 400.0), vec![], &mut view, &doc, options);
        let painted = |wanted: &str| {
            frame
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    Shape::Text(text) if text.galley.text() == wanted => Some((clipped.clip_rect, text)),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {wanted}"))
        };
        let (clip, text) = painted(result);
        let right = text.pos.x + text.galley.size().x;
        assert_eq!(text.galley.elided, shortened, "{width}: {label}: {result}");
        assert!(right <= clip.max.x + 0.5, "{width}: the text ends at {right}, {clip:?}");
        let (_, label) = painted(label);
        assert!(
            label.pos.x + label.galley.size().x < text.pos.x,
            "the label is before the result"
        );
        assert!(label.galley.size().x > 20.0, "the label stays readable");
    }
}
