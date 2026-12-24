//! Focused regression tests for quiet conversation blocks: muted text,
//! inline code, right-aligned natural-width bubbles, frameless tables,
//! quiet tool-run rows, code block headers, upright comments, and zero-layout idle/hover frames.

use egui::{Color32, Context, CursorIcon, Pos2, RawInput, Rect, Shape, Stroke, Vec2, pos2};
use horizon_conversation::{
    Block, BlockBody, BlockId, CodeToken, ConversationDocument, Inline, InlineStyle, ListItem, Node, TokenClass,
    ToolCall,
};

use super::code::build_code_job;
use super::inline::build_inlines_job;
use super::style::{ConversationMetrics, muted_text};
use super::{ConversationAction, ConversationView, ConversationViewOptions};
use crate::test_egui::{DiscardTextures as _, with_theme};
use crate::theme::{self, ResolvedTheme};

mod file_read_summary;

fn test_ctx() -> Context {
    super::tests::test_ctx()
}

fn plain(text: &str) -> Inline {
    Inline {
        text: text.to_owned(),
        style: InlineStyle::NONE,
        link: None,
    }
}

fn collect_shapes<'a>(shapes: &'a [egui::epaint::ClippedShape], out: &mut Vec<&'a Shape>) {
    fn visit<'a>(shape: &'a Shape, out: &mut Vec<&'a Shape>) {
        match shape {
            Shape::Vec(children) => {
                for child in children {
                    visit(child, out);
                }
            }
            other => out.push(other),
        }
    }
    for clipped in shapes {
        visit(&clipped.shape, out);
    }
}

fn click_point(
    ctx: &Context,
    size: Vec2,
    pos: Pos2,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    options: ConversationViewOptions,
) -> Vec<ConversationAction> {
    let (_, press) = run_view_frame(
        ctx,
        size,
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ],
        view,
        doc,
        options,
    );
    let (_, release) = run_view_frame(
        ctx,
        size,
        vec![egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
        view,
        doc,
        options,
    );
    let mut actions = press.actions;
    actions.extend(release.actions);
    actions
}

fn drag_select_and_copy(
    ctx: &Context,
    size: Vec2,
    [start, end]: [Pos2; 2],
    view: &mut ConversationView,
    doc: &ConversationDocument,
    options: ConversationViewOptions,
) -> Vec<String> {
    let mut frame = |events| {
        let (full, output) = run_view_frame(ctx, size, events, view, doc, options);
        assert!(output.actions.is_empty(), "selection must not trigger an action");
        full
    };
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(vec![egui::Event::PointerMoved(start), button(start, true)]);
    frame(vec![egui::Event::PointerMoved(end)]);
    frame(vec![button(end, false)]);
    frame(vec![egui::Event::Copy])
        .platform_output
        .commands
        .into_iter()
        .filter_map(|cmd| match cmd {
            egui::OutputCommand::CopyText(text) => Some(text),
            _ => None,
        })
        .collect()
}

fn painted_text_rect(shapes: &[&Shape], needle: &str) -> Rect {
    shapes
        .iter()
        .find_map(|s| match s {
            Shape::Text(t) if t.galley.job.text.contains(needle) => Some(Rect::from_min_size(t.pos, t.galley.size())),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing painted text '{needle}'"))
}

fn run_view_frame(
    ctx: &Context,
    size: Vec2,
    events: Vec<egui::Event>,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    options: ConversationViewOptions,
) -> (egui::FullOutput, super::ConversationViewOutput) {
    let mut view_out = super::ConversationViewOutput::default();
    let full = ctx
        .run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                events,
                ..RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    view_out = view.show(ui, doc, options);
                });
            },
        )
        .discard_textures();
    (full, view_out)
}

#[test]
fn inline_code_uses_base_color_on_soft_tint_and_links_stay_accent_underlined() {
    for resolved in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(resolved);
        let metrics = super::metrics_for_test(1.0, resolved);
        let base_color = theme::FG();
        let inlines = vec![
            plain("Run "),
            Inline {
                text: "reflow()".to_owned(),
                style: InlineStyle::CODE,
                link: None,
            },
            plain(" and read "),
            Inline {
                text: "the report".to_owned(),
                style: InlineStyle::NONE,
                link: Some("https://example.com/report".to_owned()),
            },
            plain("."),
        ];
        let (job, links) = build_inlines_job(
            &inlines,
            &metrics.body_font(),
            base_color,
            crate::typeface::Weight::Regular,
            metrics.body_line_height,
            600.0,
            &metrics,
        );
        assert_eq!(links.len(), 1);
        let code_sec = job
            .sections
            .iter()
            .find(|s| &job.text[usize::from(s.byte_range.start)..usize::from(s.byte_range.end)] == "reflow()")
            .expect("inline code section");
        assert_eq!(code_sec.format.color, base_color);
        assert_ne!(code_sec.format.color, theme::ACCENT());
        assert_eq!(code_sec.format.background, theme::alpha(theme::FG_SOFT(), 28));
        assert_eq!(code_sec.format.underline, Stroke::NONE);

        let link_sec = job
            .sections
            .iter()
            .find(|s| &job.text[usize::from(s.byte_range.start)..usize::from(s.byte_range.end)] == "the report")
            .expect("link section");
        assert_eq!(link_sec.format.color, theme::ACCENT());
        assert_eq!(link_sec.format.underline, Stroke::new(1.0, theme::ACCENT()));
        assert_eq!(link_sec.format.background, Color32::TRANSPARENT);
    }
}

#[test]
fn person_bubble_shrinks_for_short_text_caps_at_85_percent_and_has_no_border() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(501);
    let options = ConversationViewOptions::default();
    let long_msg = "Why does the tide-pool parser drop wrapped lines when I resize the panel? Fix it and show me the exact numbers for 200, 120, and 60 columns so we can compare every case carefully.";
    let doc = ConversationDocument::from_parts(
        true,
        vec![
            Block {
                id: BlockId::new(1),
                body: BlockBody::Person(vec![Node::Paragraph(vec![plain("Fix it now")])]),
            },
            Block {
                id: BlockId::new(2),
                body: BlockBody::Person(vec![Node::Paragraph(vec![plain(long_msg)])]),
            },
        ],
        None,
        1,
        Vec::new(),
    );

    let size = Vec2::new(936.0, 700.0);
    let (full, _) = run_view_frame(&ctx, size, Vec::new(), &mut view, &doc, options);
    let col = view.last_layout().column_rect.expect("column rect");
    let bubble_fill = ConversationMetrics::person_bubble_fill();

    let mut shapes = Vec::new();
    collect_shapes(&full.shapes, &mut shapes);
    let bubble_rects: Vec<_> = shapes
        .iter()
        .filter_map(|s| match s {
            Shape::Rect(r) if r.fill == bubble_fill => Some(r),
            _ => None,
        })
        .collect();
    assert_eq!(bubble_rects.len(), 2, "expected two person bubbles");

    let short_r = bubble_rects[0];
    let long_r = bubble_rects[1];
    assert_eq!(short_r.stroke, Stroke::NONE, "short bubble must have no border");
    assert_eq!(long_r.stroke, Stroke::NONE, "long bubble must have no border");
    assert!(
        (short_r.rect.max.x - col.max.x).abs() <= 1.0,
        "short bubble right {} must sit on column right {}",
        short_r.rect.max.x,
        col.max.x
    );
    assert!(
        (long_r.rect.max.x - col.max.x).abs() <= 1.0,
        "long bubble right {} must sit on column right {}",
        long_r.rect.max.x,
        col.max.x
    );
    assert!(
        short_r.rect.width() < col.width() * 0.5,
        "short bubble width {} must be under half of column {}",
        short_r.rect.width(),
        col.width()
    );
    assert!(
        long_r.rect.width() <= col.width() * 0.85 + 0.5 && long_r.rect.width() >= col.width() * 0.75,
        "long bubble width {} must be near 85% of column {}",
        long_r.rect.width(),
        col.width()
    );

    // Warm settle frame, then verify idle frame shapes zero galleys.
    let _ = run_view_frame(&ctx, size, Vec::new(), &mut view, &doc, options);
    view.reset_layout_stats();
    let _ = run_view_frame(&ctx, size, Vec::new(), &mut view, &doc, options);
    assert_eq!(view.last_frame_shaped_galleys(), 0);
    assert_eq!(view.layout_stats().misses, 0);
}

#[test]
fn narrow_person_bubble_keeps_ordinary_words_whole_at_double_text_size() {
    let text = "Check the warehouse inventory.";
    let doc = ConversationDocument::from_parts(
        true,
        vec![Block {
            id: BlockId::new(1),
            body: BlockBody::Person(vec![Node::Paragraph(vec![plain(text)])]),
        }],
        None,
        1,
        Vec::new(),
    );
    let size = Vec2::new(320.0, 620.0);
    let options = ConversationViewOptions {
        zoom: 2.0,
        ..ConversationViewOptions::default()
    };
    for theme in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(theme);
        let ctx = test_ctx();
        let mut view = ConversationView::new(502);
        let (full, _) = run_view_frame(&ctx, size, Vec::new(), &mut view, &doc, options);
        let column = view.last_layout().column_rect.expect("column");
        let mut shapes = Vec::new();
        collect_shapes(&full.shapes, &mut shapes);
        let bubble = shapes
            .iter()
            .find_map(|s| match s {
                Shape::Rect(r) if r.fill == ConversationMetrics::person_bubble_fill() => Some(r.rect),
                _ => None,
            })
            .expect("person bubble");
        let galley = shapes
            .iter()
            .find_map(|s| match s {
                Shape::Text(t) if t.galley.text() == text => Some(&t.galley),
                _ => None,
            })
            .expect("message");
        assert!((bubble.right() - column.right()).abs() <= 1.0);
        assert!(bubble.width() <= column.width() * 0.85 + 0.5);
        assert!((galley.job.sections[0].format.font_id.size - 30.0).abs() < f32::EPSILON);
        let lines: Vec<_> = galley.rows.iter().map(|row| row.text()).collect();
        assert_eq!(lines.concat(), text);
        assert!(lines.len() <= 4, "{lines:?} at {} pt", galley.job.wrap.max_width);
        let words = lines.iter().flat_map(|line| line.split_whitespace());
        assert!(words.eq(text.split_whitespace()), "{lines:?}");
        let _ = run_view_frame(&ctx, size, Vec::new(), &mut view, &doc, options);
        view.reset_layout_stats();
        let _ = run_view_frame(
            &ctx,
            size,
            vec![egui::Event::PointerMoved(bubble.center())],
            &mut view,
            &doc,
            options,
        );
        assert_eq!(view.last_frame_shaped_galleys(), 0);
        assert_eq!(view.layout_stats().misses, 0);
    }
}

fn tool_run_test_doc(block_id: BlockId) -> ConversationDocument {
    ConversationDocument::from_parts(
        true,
        vec![Block {
            id: block_id,
            body: BlockBody::ToolRun(vec![
                ToolCall {
                    name: "Read".to_owned(),
                    argument: "src/lib.rs".to_owned(),
                    preview: vec!["Read 40 lines".to_owned()],
                },
                ToolCall {
                    name: "Edit".to_owned(),
                    argument: "src/lib.rs".to_owned(),
                    preview: vec!["Updated 3 lines".to_owned()],
                },
            ]),
        }],
        None,
        1,
        Vec::new(),
    )
}

#[test]
fn tool_run_row_has_no_box_hovers_without_relayout_and_ignores_rule_click() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(502);
    let options = ConversationViewOptions::default();
    let block_id = BlockId::new(10);
    let doc = tool_run_test_doc(block_id);

    let size = Vec2::new(936.0, 500.0);
    let (frame1, _) = run_view_frame(&ctx, size, Vec::new(), &mut view, &doc, options);
    let col = view.last_layout().column_rect.expect("column rect");

    let mut shapes = Vec::new();
    collect_shapes(&frame1.shapes, &mut shapes);

    // No pill box fill around the summary row.
    let pill_boxes = shapes
        .iter()
        .filter(|s| matches!(s, Shape::Rect(r) if r.fill == theme::PANEL_BG_ALT()))
        .count();
    assert_eq!(pill_boxes, 0, "tool run row must have no filled box");

    // Horizontal rule extends to the right edge of the column.
    let rule_line = shapes
        .iter()
        .find_map(|s| match s {
            Shape::LineSegment { points, stroke }
                if (points[0].y - points[1].y).abs() < 0.5
                    && points[1].x - points[0].x > 40.0
                    && stroke.color == theme::BORDER_SUBTLE() =>
            {
                Some(*points)
            }
            _ => None,
        })
        .expect("horizontal rule to the right of tool run row");
    assert!(
        (rule_line[1].x - col.max.x).abs() <= 1.0,
        "rule right end {} must match column right {}",
        rule_line[1].x,
        col.max.x
    );

    // Find count label text rect.
    let count_rect = shapes
        .iter()
        .find_map(|s| match s {
            Shape::Text(t) if t.galley.job.text == "2 tool calls" => Some(Rect::from_min_size(t.pos, t.galley.size())),
            _ => None,
        })
        .expect("count label rect");

    // Hover over count label: zero relayout, pointing hand cursor, override text color = FG.
    let _ = run_view_frame(&ctx, size, Vec::new(), &mut view, &doc, options);
    view.reset_layout_stats();
    let (hover_out, _) = run_view_frame(
        &ctx,
        size,
        vec![egui::Event::PointerMoved(count_rect.center())],
        &mut view,
        &doc,
        options,
    );
    assert_eq!(
        view.last_frame_shaped_galleys(),
        0,
        "hover on tool run row must not shape a second galley"
    );
    assert_eq!(view.layout_stats().misses, 0);
    assert_eq!(hover_out.platform_output.cursor_icon, CursorIcon::PointingHand);

    let mut hover_shapes = Vec::new();
    collect_shapes(&hover_out.shapes, &mut hover_shapes);
    let hovered_count = hover_shapes
        .iter()
        .find_map(|s| match s {
            Shape::Text(t) if t.galley.job.text == "2 tool calls" => Some(t),
            _ => None,
        })
        .expect("hovered count text");
    assert_eq!(hovered_count.override_text_color, Some(theme::FG()));

    // Clicking on the horizontal rule does nothing.
    let rule_mid = pos2(f32::midpoint(rule_line[0].x, rule_line[1].x), rule_line[0].y);
    assert!(click_point(&ctx, size, rule_mid, &mut view, &doc, options).is_empty());

    // Clicking on the count label opens the list, second click closes it.
    let click_pt = count_rect.center();
    let open_actions = click_point(&ctx, size, click_pt, &mut view, &doc, options);
    assert_eq!(
        open_actions,
        vec![ConversationAction::ToolRunToggled {
            block_id,
            expanded: true,
        }]
    );

    // Expanded tool call argument and preview use muted_text.
    assert_expanded_tool_rows_use_muted_text(&ctx, size, &mut view, &doc, options);

    // Second click closes it.
    let close_actions = click_point(&ctx, size, click_pt, &mut view, &doc, options);
    assert_eq!(
        close_actions,
        vec![ConversationAction::ToolRunToggled {
            block_id,
            expanded: false,
        }]
    );
}

fn assert_expanded_tool_rows_use_muted_text(
    ctx: &Context,
    size: Vec2,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    options: ConversationViewOptions,
) {
    let (open_frame, _) = run_view_frame(ctx, size, Vec::new(), view, doc, options);
    let mut open_shapes = Vec::new();
    collect_shapes(&open_frame.shapes, &mut open_shapes);
    let expected_muted = muted_text(ResolvedTheme::Dark);
    for needle in ["src/lib.rs", "Read 40 lines"] {
        let text = open_shapes
            .iter()
            .find_map(|s| match s {
                Shape::Text(t) if t.galley.job.text == needle => Some(t),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing expanded tool text '{needle}'"));
        assert_eq!(text.galley.job.sections[0].format.color, expected_muted);
    }
}

#[test]
fn table_is_frameless_with_strong_header_rule_and_left_aligned_first_column() {
    for resolved in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(resolved);
        let ctx = test_ctx();
        let mut view = ConversationView::new(503);
        let options = ConversationViewOptions::default();
        let doc = ConversationDocument::from_parts(
            true,
            vec![Block {
                id: BlockId::new(1),
                body: BlockBody::Agent(vec![Node::Table {
                    head: vec![vec![plain("Width")], vec![plain("Blocks kept")], vec![plain("Reflow")]],
                    rows: vec![
                        vec![
                            vec![plain("200 columns")],
                            vec![plain("1,204 of 1,204")],
                            vec![plain("3.1 ms")],
                        ],
                        vec![
                            vec![plain("120 columns")],
                            vec![plain("1,204 of 1,204")],
                            vec![plain("3.4 ms")],
                        ],
                    ],
                }]),
            }],
            None,
            1,
            Vec::new(),
        );

        let size = Vec2::new(936.0, 500.0);
        let (full, _) = run_view_frame(&ctx, size, Vec::new(), &mut view, &doc, options);
        let col = view.last_layout().column_rect.expect("column rect");

        let mut shapes = Vec::new();
        collect_shapes(&full.shapes, &mut shapes);

        // No table header fill rect.
        assert!(
            !shapes
                .iter()
                .any(|s| matches!(s, Shape::Rect(r) if r.fill == theme::PANEL_BG_ALT())),
            "table header must have no fill"
        );

        let mut rules: Vec<([Pos2; 2], Color32)> = shapes
            .iter()
            .filter_map(|s| match s {
                Shape::LineSegment { points, stroke }
                    if (points[0].y - points[1].y).abs() < 0.5 && points[1].x - points[0].x > 100.0 =>
                {
                    Some((*points, stroke.color))
                }
                _ => None,
            })
            .collect();
        rules.sort_by(|a, b| a.0[0].y.total_cmp(&b.0[0].y));
        assert_eq!(
            rules.len(),
            2,
            "expected 1 header rule + 1 row divider (none under last row)"
        );
        assert_eq!(rules[0].1, theme::BORDER_STRONG());
        assert_eq!(rules[1].1, theme::BORDER_SUBTLE());
        for (pts, _) in &rules {
            assert!((pts[0].x - col.min.x).abs() <= 1.0);
            assert!((pts[1].x - col.max.x).abs() <= 1.0);
        }

        let head_cell = shapes
            .iter()
            .find_map(|s| match s {
                Shape::Text(t) if t.galley.job.text == "Width" => Some(t),
                _ => None,
            })
            .expect("header cell");
        assert!((head_cell.pos.x - col.min.x).abs() <= 1.0);
        assert_eq!(head_cell.galley.job.sections[0].format.color, muted_text(resolved));

        let col0_cell = shapes
            .iter()
            .find_map(|s| match s {
                Shape::Text(t) if t.galley.job.text == "200 columns" => Some(t),
                _ => None,
            })
            .expect("first body column cell");
        assert!((col0_cell.pos.x - col.min.x).abs() <= 1.0);
        assert_eq!(col0_cell.galley.job.sections[0].format.color, theme::FG());

        let col1_cell = shapes
            .iter()
            .find_map(|s| match s {
                Shape::Text(t) if t.galley.job.text == "1,204 of 1,204" => Some(t),
                _ => None,
            })
            .expect("second body column cell");
        assert_eq!(col1_cell.galley.job.sections[0].format.color, theme::FG_SOFT());
    }
}

#[test]
fn code_block_has_no_header_rule_upright_comments_and_muted_list_markers() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let metrics = super::metrics_for_test(1.0, ResolvedTheme::Dark);
    let code = "// upright comment\nlet x = 1;";
    let tokens = vec![
        CodeToken {
            range: 0..18,
            class: TokenClass::Comment,
        },
        CodeToken {
            range: 19..22,
            class: TokenClass::Keyword,
        },
    ];
    let job = build_code_job(code, &tokens, &metrics);
    let comment_sec = job
        .sections
        .iter()
        .find(|s| &job.text[usize::from(s.byte_range.start)..usize::from(s.byte_range.end)] == "// upright comment")
        .expect("comment section");
    assert!(!comment_sec.format.italics, "code comments must be upright");

    let ctx = test_ctx();
    let mut view = ConversationView::new(504);
    let options = ConversationViewOptions::default();
    let doc = ConversationDocument::from_parts(
        true,
        vec![Block {
            id: BlockId::new(1),
            body: BlockBody::Agent(vec![
                Node::List {
                    ordered: false,
                    start: 1,
                    items: vec![ListItem {
                        task: None,
                        nodes: vec![Node::Paragraph(vec![plain("First item")])],
                    }],
                },
                Node::Code {
                    language: Some("rust".to_owned()),
                    text: code.to_owned(),
                    tokens,
                },
            ]),
        }],
        None,
        1,
        Vec::new(),
    );

    let size = Vec2::new(936.0, 500.0);
    let (full, _) = run_view_frame(&ctx, size, Vec::new(), &mut view, &doc, options);
    let mut shapes = Vec::new();
    collect_shapes(&full.shapes, &mut shapes);

    // No horizontal divider line under code header.
    let header_lines = shapes
        .iter()
        .filter(|s| {
            matches!(
                s,
                Shape::LineSegment { points, stroke }
                    if (points[0].y - points[1].y).abs() < 0.5
                        && points[1].x - points[0].x > 100.0
                        && stroke.color == theme::BORDER_SUBTLE()
            )
        })
        .count();
    assert_eq!(header_lines, 0, "code block header must have no underline");

    let expected_muted = muted_text(ResolvedTheme::Dark);
    let lang_label = shapes
        .iter()
        .find_map(|s| match s {
            Shape::Text(t) if t.galley.job.text == "rust" => Some(t),
            _ => None,
        })
        .expect("language label");
    assert_eq!(lang_label.galley.job.sections[0].format.color, expected_muted);
    assert_eq!(
        lang_label.galley.job.sections[0].format.font_id.family,
        egui::FontFamily::Proportional
    );

    let bullet = shapes
        .iter()
        .find_map(|s| match s {
            Shape::Text(t) if t.galley.job.text == "•" => Some(t),
            _ => None,
        })
        .expect("list bullet");
    assert_eq!(bullet.galley.job.sections[0].format.color, expected_muted);

    // Verify idle and pointer-only frames do zero shaping.
    let _ = run_view_frame(&ctx, size, Vec::new(), &mut view, &doc, options);
    view.reset_layout_stats();
    let _ = run_view_frame(
        &ctx,
        size,
        vec![egui::Event::PointerMoved(pos2(300.0, 120.0))],
        &mut view,
        &doc,
        options,
    );
    assert_eq!(view.last_frame_shaped_galleys(), 0);
    assert_eq!(view.layout_stats().misses, 0);
}

#[test]
fn selection_and_copy_work_for_inline_code_table_cell_and_bubble() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(505);
    let options = ConversationViewOptions::default();
    let doc = ConversationDocument::from_parts(
        true,
        vec![
            Block {
                id: BlockId::new(1),
                body: BlockBody::Person(vec![Node::Paragraph(vec![plain("Short prompt")])]),
            },
            Block {
                id: BlockId::new(2),
                body: BlockBody::Agent(vec![
                    Node::Paragraph(vec![
                        plain("Call "),
                        Inline {
                            text: "join_soft_wraps".to_owned(),
                            style: InlineStyle::CODE,
                            link: None,
                        },
                        plain(" now."),
                    ]),
                    Node::Table {
                        head: vec![vec![plain("Metric")], vec![plain("Value")]],
                        rows: vec![vec![vec![plain("200 columns")], vec![plain("3.1 ms")]]],
                    },
                ]),
            },
        ],
        None,
        1,
        Vec::new(),
    );

    let size = Vec2::new(936.0, 600.0);
    let (frame, _) = run_view_frame(&ctx, size, Vec::new(), &mut view, &doc, options);
    let mut shapes = Vec::new();
    collect_shapes(&frame.shapes, &mut shapes);

    for (needle, expected) in [
        ("Short prompt", "Short"),
        ("join_soft_wraps", "join_soft"),
        ("200 columns", "200"),
    ] {
        let rect = painted_text_rect(&shapes, needle);
        let start = pos2(rect.left() + 1.0, rect.center().y);
        let end = pos2(rect.right() - 1.0, rect.center().y);
        let copied = drag_select_and_copy(&ctx, size, [start, end], &mut view, &doc, options);
        assert!(
            copied.iter().any(|text| text.contains(expected)),
            "expected selection across '{needle}' to copy '{expected}', got {copied:?}"
        );
    }
}

#[test]
fn reply_selection_includes_the_last_line_when_dragging_past_its_text_in_either_direction() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let options = ConversationViewOptions::default();
    let url = "https://example.org/tide";
    for reverse in [false, true] {
        for (width, first, last, expected) in [
            (
                430.0,
                Node::Heading {
                    level: 3,
                    text: vec![plain("High tide")],
                },
                Node::Paragraph(vec![plain("First stop.")]),
                "High tide\n\nFirst stop.",
            ),
            (
                1280.0,
                Node::Paragraph(vec![plain("High tide")]),
                Node::Paragraph(vec![super::tests::linked(url, url)]),
                "High tide\n\nhttps://example.org/tide",
            ),
        ] {
            let ctx = test_ctx();
            let size = Vec2::new(width, 420.0);
            let mut view = ConversationView::new(507);
            let doc = ConversationDocument::from_parts(
                true,
                vec![Block {
                    id: BlockId::new(1),
                    body: BlockBody::Agent(vec![first, last, Node::Paragraph(vec![plain("Next stop.")])]),
                }],
                None,
                1,
                Vec::new(),
            );
            let (frame, _) = run_view_frame(&ctx, size, Vec::new(), &mut view, &doc, options);
            let mut shapes = Vec::new();
            collect_shapes(&frame.shapes, &mut shapes);
            let first = painted_text_rect(&shapes, "High tide");
            let last = painted_text_rect(&shapes, expected.lines().next_back().expect("last line"));
            let start = pos2(first.left() + 1.0, first.center().y);
            let past = pos2(last.right() + 40.0, last.center().y);
            assert!(view.last_layout().column_rect.expect("column").contains(past));
            let points = if reverse { [past, start] } else { [start, past] };
            let copied = drag_select_and_copy(&ctx, size, points, &mut view, &doc, options);
            assert_eq!(copied, [expected], "width {width}, reverse {reverse}");
            assert!(
                click_point(&ctx, size, past, &mut view, &doc, options).is_empty(),
                "a click in the space after the text must not open a link"
            );
            let (after, _) = run_view_frame(&ctx, size, vec![egui::Event::Copy], &mut view, &doc, options);
            assert!(
                !after
                    .platform_output
                    .commands
                    .iter()
                    .any(|cmd| matches!(cmd, egui::OutputCommand::CopyText(_))),
                "a click after the text clears the selection"
            );
        }
    }
}

#[test]
fn background_notice_renders_quiet_one_line_row_with_failure_color_and_zero_idle_repaints() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(506);
    let options = ConversationViewOptions::default();
    let doc = ConversationDocument::from_parts(
        true,
        vec![
            Block {
                id: BlockId::new(1),
                body: BlockBody::ToolRun(vec![ToolCall {
                    name: horizon_conversation::BACKGROUND_NOTICE_TOOL_NAME.to_owned(),
                    argument: "Check tide pool sensor readings".to_owned(),
                    preview: vec!["completed (exit code 0)".to_owned()],
                }]),
            },
            Block {
                id: BlockId::new(2),
                body: BlockBody::ToolRun(vec![ToolCall {
                    name: horizon_conversation::BACKGROUND_NOTICE_TOOL_NAME.to_owned(),
                    argument: "Deploy tide-pool staging pipeline".to_owned(),
                    preview: vec!["failed with exit code 1".to_owned()],
                }]),
            },
        ],
        None,
        1,
        Vec::new(),
    );

    let size = Vec2::new(936.0, 400.0);
    let (frame, _) = run_view_frame(&ctx, size, Vec::new(), &mut view, &doc, options);
    let mut shapes = Vec::new();
    collect_shapes(&frame.shapes, &mut shapes);

    // Must NOT show "1 tool call" for standalone background notices; must show
    // each label and its result, with failure in `theme::PALETTE_RED()`.
    assert!(
        !shapes
            .iter()
            .any(|s| matches!(s, Shape::Text(t) if t.galley.job.text.contains("1 tool call"))),
        "standalone background notice must not render as '1 tool call'"
    );

    let ok_result = shapes
        .iter()
        .find_map(|s| match s {
            Shape::Text(t) if t.galley.job.text == "completed (exit code 0)" => Some(t),
            _ => None,
        })
        .expect("success background notice result text");
    assert_eq!(
        ok_result.galley.job.sections[0].format.color,
        super::style::muted_text(ResolvedTheme::Dark)
    );

    let fail_result = shapes
        .iter()
        .find_map(|s| match s {
            Shape::Text(t) if t.galley.job.text == "failed with exit code 1" => Some(t),
            _ => None,
        })
        .expect("failure background notice result text");
    assert_eq!(fail_result.galley.job.sections[0].format.color, theme::PALETTE_RED());

    // Steady frame must request zero repaints.
    let _ = run_view_frame(&ctx, size, Vec::new(), &mut view, &doc, options);
    let (steady, _) = run_view_frame(&ctx, size, Vec::new(), &mut view, &doc, options);
    let repaint_delay = steady
        .viewport_output
        .values()
        .map(|vo| vo.repaint_delay)
        .min()
        .unwrap_or(std::time::Duration::MAX);
    assert!(
        repaint_delay >= std::time::Duration::from_secs(3600),
        "steady frame with background notice rows requested repaint after {repaint_delay:?}"
    );
}
